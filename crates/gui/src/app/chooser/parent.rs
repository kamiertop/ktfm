//! 把选择器关联到调用方导出的原生窗口，跨显示协议时保留独立窗口。
use ashpd::WindowIdentifierType;
use gpui_kit::{Result, Window};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    backend::{Backend, ObjectId},
    delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_registry, wl_surface::WlSurface},
};
use wayland_protocols::xdg::foreign::{
    zv1::client::{zxdg_imported_v1::ZxdgImportedV1, zxdg_importer_v1::ZxdgImporterV1},
    zv2::client::{zxdg_imported_v2::ZxdgImportedV2, zxdg_importer_v2::ZxdgImporterV2},
};
use x11rb::{
    protocol::xproto::{AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, PropMode},
    wrapper::ConnectionExt as _,
};

struct Imports;
impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Imports {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
delegate_noop!(Imports: ignore ZxdgImporterV1);
delegate_noop!(Imports: ignore ZxdgImporterV2);
delegate_noop!(Imports: ignore ZxdgImportedV1);
delegate_noop!(Imports: ignore ZxdgImportedV2);

enum Imported {
    V1(ZxdgImportedV1),
    V2(ZxdgImportedV2),
}
pub(super) struct Parent {
    imported: Imported,
    connection: Connection,
}

impl Drop for Parent {
    fn drop(&mut self) {
        match &self.imported {
            Imported::V1(p) => p.destroy(),
            Imported::V2(p) => p.destroy(),
        }
        let _ = self.connection.flush();
    }
}

fn x11(child: u32, parent: u32, modal: bool) -> Result<()> {
    if parent != 0 && parent != child {
        let (conn, _) = x11rb::connect(None)?;
        conn.change_property32(
            PropMode::REPLACE,
            child,
            AtomEnum::WM_TRANSIENT_FOR,
            AtomEnum::WINDOW,
            &[parent],
        )?
        .check()?;
        // 并发时选择器使用独立的普通窗口，映射后须通知窗口管理器添加模态状态。
        if modal {
            let state = conn.intern_atom(false, b"_NET_WM_STATE")?;
            let flag = conn.intern_atom(false, b"_NET_WM_STATE_MODAL")?;
            let root = conn.query_tree(child)?.reply()?.root;
            let message = ClientMessageEvent::new(
                32,
                child,
                state.reply()?.atom,
                [1, flag.reply()?.atom, 0, 1, 0],
            );
            conn.send_event(
                false,
                root,
                EventMask::SUBSTRUCTURE_NOTIFY | EventMask::SUBSTRUCTURE_REDIRECT,
                message,
            )?
            .check()?;
        }
    }
    Ok(())
}

pub(super) fn attach(
    window: &Window,
    parent: &WindowIdentifierType,
    modal: bool,
) -> Result<Option<Parent>> {
    let child = HasWindowHandle::window_handle(window)?.as_raw();
    match (parent, child) {
        (WindowIdentifierType::X11(id), RawWindowHandle::Xcb(w)) => {
            x11(w.window.get(), u32::try_from(*id)?, modal)?
        }
        (WindowIdentifierType::X11(id), RawWindowHandle::Xlib(w)) => {
            x11(u32::try_from(w.window)?, u32::try_from(*id)?, modal)?
        }
        (WindowIdentifierType::Wayland(handle), RawWindowHandle::Wayland(w)) => {
            let RawDisplayHandle::Wayland(display) = window.display_handle()?.as_raw() else {
                return Ok(None);
            };
            // SAFETY: 两个句柄都借自当前 GPUI 窗口，同步导入期间窗口存活；连接由 GPUI 持有，导入对象只保留到本窗口关闭。
            #[allow(unsafe_code)]
            let (backend, id) = unsafe {
                (
                    Backend::from_foreign_display(display.display.as_ptr().cast()),
                    ObjectId::from_ptr(WlSurface::interface(), w.surface.as_ptr().cast())?,
                )
            };
            let connection = Connection::from_backend(backend);
            let surface = WlSurface::from_id(&connection, id)?;
            let (globals, queue) = registry_queue_init::<Imports>(&connection)?;
            let qh = queue.handle();
            let imported =
                if let Ok(importer) = globals.bind::<ZxdgImporterV2, _, _>(&qh, 1..=1, ()) {
                    let p = importer.import_toplevel(handle.clone(), &qh, ());
                    p.set_parent_of(&surface);
                    importer.destroy();
                    Imported::V2(p)
                } else {
                    let importer = globals.bind::<ZxdgImporterV1, _, _>(&qh, 1..=1, ())?;
                    let p = importer.import(handle.clone(), &qh, ());
                    p.set_parent_of(&surface);
                    importer.destroy();
                    Imported::V1(p)
                };
            globals.destroy();
            connection.flush()?;
            return Ok(Some(Parent {
                imported,
                connection,
            }));
        }
        _ => tracing::debug!("调用方与选择器的窗口协议不同"),
    }
    Ok(None)
}
