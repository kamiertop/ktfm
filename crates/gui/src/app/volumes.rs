use std::path::PathBuf;

use gpui_kit::component::menu::PopupMenu;
use gpui_kit::prelude::*;
use gpui_kit::{AppContext, WeakEntity, Window};
use settings::config::tab::Location;
use sys::mount::{self, UnlockMountError, VolumeSource};
use zeroize::Zeroizing;

use super::App;
use super::context_menus::{MenuEntries, MenuItem, MenuScope};
use super::menu::app_menu_item;
use super::preferences::ActivePreferences;

mod dialog;
mod storage;

pub(super) use dialog::{VolumeUnlock, volume_details};
pub(super) use storage::{SharedStorage, StorageDevices, VolumeOperation, VolumeUnmounted};

use storage::MountChange;

#[derive(Clone, Copy)]
enum OpenVolumeTarget {
    CurrentTab,
    NewTab,
    NewWindow,
    NewSplit,
}

impl App {
    pub(super) fn open_volume(
        &mut self,
        source: &VolumeSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_volume_at(source, OpenVolumeTarget::CurrentTab, window, cx);
    }

    pub(super) fn build_volume_menu(
        &self,
        menu: PopupMenu,
        source: &VolumeSource,
        owner: &WeakEntity<Self>,
        cx: &gpui_kit::App,
    ) -> PopupMenu {
        let storage = self.storage.read(cx);
        let Some(volume) = storage.volume(source) else {
            return menu;
        };
        let busy = storage.operation.is_some();
        let operating_on_volume = storage
            .operation
            .as_ref()
            .is_some_and(|operation| &operation.source == source);
        let mut entries = MenuEntries::default();
        for (item, label, target) in [
            (
                MenuItem::NewTab,
                tr!("device.open_in_new_tab"),
                OpenVolumeTarget::NewTab,
            ),
            (
                MenuItem::NewWindow,
                tr!("device.open_in_new_window"),
                OpenVolumeTarget::NewWindow,
            ),
            (
                MenuItem::NewSplit,
                tr!("file.open_in_split_pane"),
                OpenVolumeTarget::NewSplit,
            ),
        ] {
            let source = source.clone();
            entries = entries.item(
                item,
                app_menu_item(owner, label, move |app, window, cx| {
                    app.open_volume_at(&source, target, window, cx);
                })
                .disabled(
                    operating_on_volume
                        || (busy && volume.mountpoint.is_none())
                        || (matches!(target, OpenVolumeTarget::NewSplit)
                            && !self.can_open_in_split()),
                ),
            );
        }
        let unmount = source.clone();
        let properties = source.clone();
        entries
            .item(
                MenuItem::Unmount,
                app_menu_item(owner, tr!("file.unmount"), move |app, _, cx| {
                    app.unmount_volume(&unmount, cx);
                })
                .disabled(busy || !volume.mounted),
            )
            .item(
                MenuItem::Properties,
                app_menu_item(owner, tr!("file.properties"), move |app, window, cx| {
                    if let Some(volume) = app.storage.read(cx).volume(&properties).cloned() {
                        app.open_volume_properties(volume, window, cx);
                    }
                }),
            )
            .finish(
                menu,
                MenuScope::SidebarDevice,
                &cx.global::<ActivePreferences>().0.context_menus,
            )
    }

    fn open_volume_at(
        &mut self,
        source: &VolumeSource,
        target: OpenVolumeTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let storage = self.storage.read(cx);
        if !self.pane_changes_allowed()
            || storage
                .operation
                .as_ref()
                .is_some_and(|operation| &operation.source == source)
        {
            return;
        }
        let Some(volume) = storage.volume(source) else {
            return;
        };
        if let Some(path) = &volume.mountpoint {
            self.open_volume_path(path.clone(), target, window, cx);
            return;
        }
        if storage.operation.is_some() {
            return;
        }
        if volume.mounted {
            self.storage.update(cx, |state, cx| {
                state.error = Some(tr!("device.phone_mounted_without_a_local_path").into());
                cx.notify();
            });
            return;
        }
        if !volume.locked {
            self.mount_volume(source.clone(), target, None, window, cx);
            return;
        }

        self.show_volume_unlock(volume.clone(), target, window, cx);
    }

    fn mount_volume(
        &mut self,
        source: VolumeSource,
        target: OpenVolumeTarget,
        password: Option<Zeroizing<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let storage = self.storage.clone();
        storage.update(cx, |state, cx| {
            state.begin_operation(source.clone(), false, cx)
        });
        let pane_id = self.pane().id;
        let revision = self.pane().navigation_revision;
        let handle = window.window_handle().downcast::<Self>();
        let unlocking = password.is_some();
        let work = cx.background_spawn(async move {
            match password {
                Some(password) => mount::unlock_and_mount(&source, password.as_str()),
                None => mount::mount(&source).map_err(UnlockMountError::Mount),
            }
        });
        cx.spawn(async move |_, cx| {
            let result = work.await;
            cx.update(|cx| {
                storage.update(cx, |state, cx| {
                    let change = match &result {
                        Ok(path) => MountChange::Mounted(path.clone()),
                        Err(_) => MountChange::Unchanged,
                    };
                    let error = match &result {
                        Err(UnlockMountError::Mount(error))
                            if !mount::is_authentication_dismissed(error) =>
                        {
                            Some(tr!("device.could_not_mount", error = error))
                        }
                        _ => None,
                    };
                    state.finish_operation(change, error, cx);
                });
                if let Some(handle) = handle {
                    let _ = handle.update(cx, |this, window, cx| {
                        if unlocking {
                            if let Err(UnlockMountError::Unlock(error)) = &result
                                && !mount::is_authentication_dismissed(error)
                            {
                                this.show_volume_unlock_error(error, window, cx);
                                return;
                            }
                            this.close_volume_unlock(window, cx);
                        }
                        if let Ok(path) = result {
                            this.with_pane(pane_id, |this| {
                                if this.pane().navigation_revision == revision {
                                    this.open_volume_path(path, target, window, cx);
                                }
                            });
                        }
                    });
                }
            });
        })
        .detach();
    }
    fn open_volume_path(
        &mut self,
        path: PathBuf,
        target: OpenVolumeTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match target {
            OpenVolumeTarget::CurrentTab => self.navigate(path, window, cx),
            OpenVolumeTarget::NewTab => self.new_tab(Some(Location::directory(path)), window, cx),
            OpenVolumeTarget::NewSplit => self.open_in_split(path, window, cx),
            OpenVolumeTarget::NewWindow => self.open_new_window(path, cx),
        }
    }

    fn unmount_volume(&self, source: &VolumeSource, cx: &mut Context<Self>) {
        let storage = self.storage.clone();
        let state = storage.read(cx);
        if state.operation.is_some() {
            return;
        }
        if !state.volume(source).is_some_and(|volume| volume.mounted) {
            return;
        }
        let source = source.clone();
        storage.update(cx, |state, cx| {
            state.begin_operation(source.clone(), true, cx)
        });
        let work = cx.background_spawn(async move { mount::unmount(&source) });
        cx.spawn(async move |_, cx| {
            let result = work.await;
            cx.update(|cx| {
                storage.update(cx, |state, cx| {
                    let (change, error) = match result {
                        Ok(()) => (MountChange::Unmounted, None),
                        Err(error) if mount::is_authentication_dismissed(&error) => {
                            (MountChange::Unchanged, None)
                        }
                        Err(error) => (
                            MountChange::Unchanged,
                            Some(tr!("device.could_not_unmount", error = error)),
                        ),
                    };
                    state.finish_operation(change, error, cx);
                });
            });
        })
        .detach();
    }
}
