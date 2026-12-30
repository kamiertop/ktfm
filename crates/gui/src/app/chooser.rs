//! 文件选择器使用独立的应用进程，不加载普通窗口的会话、快捷键或文件操作。
mod dialog;
mod model;
mod parent;

use crate::style;
use ashpd::{
    MaybeAppID, PortalError, WindowIdentifierType,
    async_trait::async_trait,
    backend::{Builder, Result, file_chooser::FileChooserImpl, request::RequestImpl},
    desktop::{
        HandleToken,
        file_chooser::{
            Choice, FileFilter, OpenFileOptions, SaveFileOptions, SaveFilesOptions, SelectedFiles,
        },
    },
};
use async_channel::Sender;
use futures_task::{FutureObj, Spawn, SpawnError};
use gpui_kit::{
    App, AppContext, BackgroundExecutor, Bounds, Global, WindowBounds, WindowKind, WindowOptions,
    px, size,
};
use settings::config::{AppConfig, general::ThemePreference};
use std::path::PathBuf;

const NAME: &str = "org.freedesktop.impl.portal.desktop.ktfm";

struct Executor(BackgroundExecutor);
impl Spawn for Executor {
    fn spawn_obj(&self, task: FutureObj<'static, ()>) -> std::result::Result<(), SpawnError> {
        self.0.spawn(task).detach();
        Ok(())
    }
}

struct Request {
    parent: Option<WindowIdentifierType>,
    modal: bool,
    title: String,
    accept: Option<String>,
    folder: Option<PathBuf>,
    mode: model::Mode,
    filters: Vec<FileFilter>,
    choices: Vec<Choice>,
    filter: usize,
}

impl Request {
    fn new(
        parent: Option<WindowIdentifierType>,
        modal: Option<bool>,
        title: &str,
        label: Option<&str>,
        folder: Option<&ashpd::FilePath>,
        mode: model::Mode,
        choices: &[Choice],
    ) -> Self {
        Self {
            parent,
            modal: modal.unwrap_or(true),
            title: title.to_owned(),
            accept: label.map(|s| s.replace('_', "")).filter(|s| !s.is_empty()),
            folder: folder.map(|p| p.as_ref().to_owned()),
            mode,
            filters: Vec::new(),
            filter: 0,
            choices: choices.to_vec(),
        }
    }
    fn filters(mut self, filters: &[FileFilter], current: Option<&FileFilter>) -> Self {
        self.filters = filters.to_vec();
        if let Some(filter) = current {
            self.filter = filters.iter().position(|f| f == filter).unwrap_or_else(|| {
                self.filters.push(filter.clone());
                filters.len()
            });
        }
        self
    }
}

type Reply = Sender<SelectedFiles>;
struct Service(Sender<(Request, Reply)>);

impl Service {
    async fn choose(&self, req: Request) -> Result<SelectedFiles> {
        let (send, recv) = async_channel::bounded(1);
        self.0
            .try_send((req, send))
            .map_err(|_| PortalError::Failed("文件选择器忙".into()))?;
        recv.recv()
            .await
            .map_err(|_| PortalError::Cancelled("用户取消选择".into()))
    }
}

#[async_trait]
impl RequestImpl for Service {
    async fn close(&self, _: HandleToken) {
        // ashpd 终止对应请求后接收端释放，窗口通过各自的 closed() 监听取消。
    }
}

#[async_trait]
impl FileChooserImpl for Service {
    async fn open_file(
        &self,
        _: HandleToken,
        _: Option<MaybeAppID>,
        parent: Option<WindowIdentifierType>,
        title: &str,
        o: OpenFileOptions,
    ) -> Result<SelectedFiles> {
        self.choose(
            Request::new(
                parent,
                o.modal(),
                title,
                o.accept_label(),
                o.current_folder(),
                model::Mode::Open {
                    directory: o.directory().unwrap_or(false),
                    multiple: o.multiple().unwrap_or(false),
                },
                o.choices(),
            )
            .filters(o.filters(), o.current_filter()),
        )
        .await
    }
    async fn save_file(
        &self,
        _: HandleToken,
        _: Option<MaybeAppID>,
        parent: Option<WindowIdentifierType>,
        title: &str,
        o: SaveFileOptions,
    ) -> Result<SelectedFiles> {
        let file = o.current_file().map(AsRef::as_ref);
        let name = o
            .current_name()
            .map(PathBuf::from)
            .or_else(|| Some(PathBuf::from(file?.file_name()?)))
            .unwrap_or_default();
        let mut req = Request::new(
            parent,
            o.modal(),
            title,
            o.accept_label(),
            o.current_folder(),
            model::Mode::Save(name),
            o.choices(),
        )
        .filters(o.filters(), o.current_filter());
        if let Some(parent) = file.and_then(|f| f.parent()) {
            req.folder = Some(parent.to_owned());
        }
        self.choose(req).await
    }
    async fn save_files(
        &self,
        _: HandleToken,
        _: Option<MaybeAppID>,
        parent: Option<WindowIdentifierType>,
        title: &str,
        o: SaveFilesOptions,
    ) -> Result<SelectedFiles> {
        let names = o.files().iter().map(|p| p.as_ref().to_owned()).collect();
        self.choose(Request::new(
            parent,
            o.modal(),
            title,
            o.accept_label(),
            o.current_folder(),
            model::Mode::Batch(names),
            o.choices(),
        ))
        .await
    }
}

// 服务进程常驻，窗口外观变化时需要知道最近一次读到的主题偏好。
pub(super) struct ThemeSetting(pub ThemePreference);
impl Global for ThemeSetting {}

// 每次打开窗口前重新读取配置，使主程序里的修改无需重新登录即可生效。
fn apply_config(cx: &mut App) -> bool {
    let config = AppConfig::load_from_file().unwrap_or_else(|error| {
        tracing::warn!(%error, "无法读取配置，文件选择器使用默认设置");
        AppConfig::default()
    });
    crate::i18n::apply(config.general.language, cx);
    style::apply_theme(config.general.theme, cx.window_appearance(), cx);
    style::apply_fonts(&config.fonts, cx);
    cx.set_global(ThemeSetting(config.general.theme));
    config.view.use_gnome_thumbnail_factory
}

pub fn start(cx: &mut App) {
    apply_config(cx);
    dialog::bind(cx);
    let (send, recv) = async_channel::bounded(16);
    let exec = Executor(cx.background_executor().clone());
    let service = cx.background_spawn(async move {
        Builder::new(NAME)?
            .with_spawn(exec)
            .file_chooser(Service(send))
            .build()
            .await
    });
    cx.spawn(async move |cx| {
        if let Err(error) = service.await {
            tracing::error!(%error,"文件选择器服务退出");
        }
        cx.update(|cx| cx.quit());
    })
    .detach();
    cx.spawn(async move |cx| {
        while let Ok((request, reply)) = recv.recv().await {
            if reply.is_closed() {
                continue;
            }
            let cancel = reply.clone();
            let open = cx.update(|cx| {
                let desktop = apply_config(cx);
                let bounds = Bounds::centered(None, size(px(820.), px(560.)), cx);
                let options = WindowOptions {
                    // GPUI 会把焦点窗口当成 Dialog 的父级。并发请求必须独立关闭，
                    // 此时只通过调用方提供的原生句柄建立从属关系。
                    kind: if request.modal && cx.windows().is_empty() {
                        WindowKind::Dialog
                    } else {
                        WindowKind::Normal
                    },
                    app_id: Some(style::APP_ID.into()),
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    window_min_size: Some(size(px(560.), px(360.))),
                    ..WindowOptions::default()
                };
                cx.open_window(options, move |window, cx| {
                    cx.new(|cx| dialog::Dialog::new(request, reply, desktop, window, cx))
                })
            });
            match open.await {
                Ok(handle) => {
                    cx.spawn(async move |cx| {
                        cancel.closed().await;
                        let _ = handle.update(cx, |_, window, _| window.remove_window());
                    })
                    .detach();
                }
                Err(error) => tracing::error!(%error,"无法打开文件选择器"),
            }
        }
    })
    .detach();
}
