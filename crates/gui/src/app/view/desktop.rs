//! 会话总线和版本检查在同一进程的所有窗口间共享。
use super::{
    App, WindowTarget,
    updates::{self, ReleaseInfo},
};
use crate::app::{preferences::ActivePreferences, tabs::TabSeed};
use gpui_kit::{App as Gui, Entity, Global, Task, prelude::*};
use settings::config::bookmark::Bookmarks;
use std::path::PathBuf;
use sys::file_manager::{self, Action, Request};

pub(in crate::app) struct Desktop {
    bookmarks: Option<Entity<Bookmarks>>,
    listener: Option<Task<()>>,
    service: Service,
    pub(super) update: Option<Result<Option<ReleaseInfo>, String>>,
    pub(in crate::app) checking: bool,
    pub(super) available: Option<ReleaseInfo>,
}

fn initialize(bookmarks: Option<Entity<Bookmarks>>, cx: &mut Gui) {
    cx.set_global(Desktop {
        bookmarks,
        listener: None,
        service: Service::Disabled,
        update: None,
        checking: false,
        available: None,
    });
}

pub(super) fn start_on_demand(cx: &mut Gui) {
    initialize(None, cx);
    listen(true, cx);
    // 若客户端取消请求或服务已被另一个实例接管，不留下无窗口的进程。
    let timeout = cx
        .background_executor()
        .timer(std::time::Duration::from_secs(15));
    cx.spawn(async move |cx| {
        timeout.await;
        cx.update(|cx| {
            if cx.global::<Desktop>().bookmarks.is_none() {
                cx.quit();
            }
        });
    })
    .detach();
}

pub(super) fn attach_first_window(bookmarks: Entity<Bookmarks>, cx: &mut Gui) {
    cx.global_mut::<Desktop>().bookmarks = Some(bookmarks);
}

pub(super) fn install(bookmarks: Entity<Bookmarks>, normal: bool, cx: &mut Gui) {
    initialize(Some(bookmarks), cx);
    let general = &cx.global::<ActivePreferences>().0.general;
    let check = normal && general.check_updates;
    if general.file_manager_mode.listens() {
        listen(true, cx);
    }
    if check {
        updates::check_updates(cx);
    }
}
impl Global for Desktop {}

enum Service {
    Disabled,
    Connecting,
    Waiting,
    Connected,
    Failed(String),
}

impl Desktop {
    pub(in crate::app) fn update_label(&self) -> Option<String> {
        if self.checking {
            return Some(tr!("updates.checking").into());
        }
        self.update.as_ref().map(|result| match result {
            Ok(Some(info)) => tr!("updates.new_version_available", version = info.version),
            Ok(None) => tr!("updates.up_to_date").into(),
            Err(error) => error.clone(),
        })
    }

    pub(in crate::app) fn service_label(&self) -> String {
        match &self.service {
            Service::Disabled => tr!("preferences.file_manager_disabled").into(),
            Service::Connecting => tr!("desktop.connecting_to_session_bus").into(),
            Service::Waiting => tr!("desktop.waiting_for_file_manager").into(),
            Service::Connected => tr!("desktop.file_manager_connected").into(),
            Service::Failed(error) => tr!(
                "desktop.disconnected_another_file_manager_may_own",
                error = error
            ),
        }
    }
}

pub(in crate::app) fn listen(enabled: bool, cx: &mut Gui) {
    let desktop = cx.global_mut::<Desktop>();
    desktop.listener = None;
    desktop.service = Service::Disabled;
    if !enabled {
        return;
    }
    desktop.service = Service::Connecting;
    let (tx, rx) = async_channel::bounded(16);
    let connect = cx.background_spawn(async move {
        file_manager::register(move |request| tx.try_send(request).is_ok()).await
    });
    let task = cx.spawn(async move |cx| {
        let result = match connect.await {
            Ok(registration) => {
                if registration.is_queued() {
                    cx.update(|cx| cx.global_mut::<Desktop>().service = Service::Waiting);
                }
                registration.wait_for_ownership().await
            }
            Err(error) => Err(error),
        };
        let _connection = match result {
            Ok(connection) => {
                cx.update(|cx| cx.global_mut::<Desktop>().service = Service::Connected);
                connection
            }
            Err(error) => {
                cx.update(|cx| {
                    cx.global_mut::<Desktop>().service = Service::Failed(error.to_string())
                });
                return;
            }
        };
        while let Ok(request) = rx.recv().await {
            let properties = request.action == Action::Properties;
            for (directory, paths) in group(request) {
                let item = properties.then(|| paths.first().unwrap_or(&directory).clone());
                let open = cx.update(|cx| {
                    let target = WindowTarget {
                        tab: TabSeed::revealing(directory, paths),
                        bookmarks: cx.global::<Desktop>().bookmarks.clone(),
                    };
                    App::open_window_at(cx, Some(target))
                });
                let Ok(handle) = open.await else {
                    continue;
                };
                let _ = handle.update(cx, |_, window, cx| {
                    window.activate_window();
                    if let Some(path) = item {
                        let read = cx.background_spawn(async move {
                            vfs::PathEntryReader::default().try_read(path)
                        });
                        cx.spawn_in(window, async move |app, cx| {
                            let entry = read.await;
                            let _ = app.update_in(cx, |app, window, cx| match entry {
                                Ok(entry) => app.open_entry_properties(&entry, window, cx),
                                Err(error) => {
                                    app.workspace_error = Some(error.to_string());
                                    cx.notify();
                                }
                            });
                        })
                        .detach();
                    }
                    cx.notify();
                });
            }
        }
    });
    cx.global_mut::<Desktop>().listener = Some(task);
}

fn group(request: Request) -> Vec<(PathBuf, Vec<PathBuf>)> {
    let mut groups: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
    for path in request.paths {
        if request.action == Action::Folders || path.parent().is_none() {
            groups.push((path, vec![]));
        } else if let Some(parent) = path.parent() {
            if request.action == Action::Items
                && let Some((_, paths)) = groups.iter_mut().find(|(dir, _)| dir == parent)
            {
                paths.push(path);
            } else {
                groups.push((parent.to_owned(), vec![path]));
            }
        }
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reveal_groups_siblings_but_properties_keep_each_target() {
        let paths: Vec<PathBuf> = ["/a/1", "/b/2", "/a/3"].map(PathBuf::from).into();
        let groups = group(Request {
            action: Action::Items,
            paths: paths.clone(),
        });
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].1, [paths[0].clone(), paths[2].clone()]);
        assert_eq!(
            group(Request {
                action: Action::Properties,
                paths: paths.clone(),
            })
            .len(),
            3
        );
    }
}
