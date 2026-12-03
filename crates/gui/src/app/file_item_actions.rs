use gpui_kit::assets::IconName;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
#[cfg(target_os = "linux")]
use gpui_kit::{AppContext as _, IntoElement, Render, SharedString};
use gpui_kit::{Context, WeakEntity, Window, px};
use settings::command::AppCommand;
use settings::config::bookmark::BookmarkKind;
use settings::config::tab::Location;
use vfs::EntryKind;

use super::App;
use super::browser::DirectoryState;
use super::file_operations::{FileAction, FileMenuTarget};
use super::preferences::ActivePreferences;

use super::menu::{app_menu_item, with_app_menu_action};

#[cfg(target_os = "linux")]
struct DefaultOpenLabel {
    application: Option<sys::opener::DefaultApplication>,
}

#[cfg(target_os = "linux")]
impl Render for DefaultOpenLabel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.application.as_ref().map_or_else(
            || SharedString::from("打开"),
            |application| format!("用 {} 打开", application.name).into(),
        )
    }
}

impl App {
    pub(super) fn middle_click_folder(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.in_trash() {
            return;
        }
        let Some((path, EntryKind::Directory)) = self.entry_target(index) else {
            return;
        };
        match cx
            .global::<ActivePreferences>()
            .0
            .actions
            .middle_click_folder
            .to_command(&path)
        {
            Some(AppCommand::CreateNewTab(path)) => {
                self.new_tab(Some(Location::directory(path)), window, cx);
            }
            Some(AppCommand::OpenNewWindow(path)) => {
                if let Err(error) = Self::open_window_at(cx, Some((path, self.bookmarks.clone()))) {
                    self.workspace_error = Some(format!("无法打开新窗口：{error}"));
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    pub(super) fn build_file_item_menu(
        pane_id: uuid::Uuid,
        snapshot_revision: u64,
        index: usize,
        menu: PopupMenu,
        owner: &WeakEntity<Self>,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let Some(entity) = owner.upgrade() else {
            return menu;
        };
        let app = entity.read(cx);
        // 切换目录后虚拟列表会复用索引，过期的卡片事件不能作用到新目录。
        if app.pane().id != pane_id || app.pane().browser.snapshot_revision != snapshot_revision {
            return menu;
        }
        let Some((path, kind)) = app.entry_target(index) else {
            return menu;
        };

        entity.update(cx, |app, cx| {
            if app.panes[app.pane_target]
                .browser
                .select_for_context_menu(index)
            {
                cx.notify();
            }
        });
        let app = entity.read(cx);
        let unavailable = app.file_job.is_some() || kind == EntryKind::Missing;
        let multiple = app.pane().browser.selection_len() > 1;
        let trash = app.in_trash().then(|| {
            (
                app.at_trash_root(),
                app.can_restore_trash(),
                app.file_job.is_some(),
            )
        });
        let can_open_single = !multiple
            && matches!(
                kind,
                EntryKind::File | EntryKind::Directory | EntryKind::Symlink
            );
        let target = FileMenuTarget {
            pane_id,
            navigation_revision: app.pane().navigation_revision,
            path: Some(path.clone()),
        };
        let item = |label, action, disabled| {
            file_menu_item(label, None, action, target.clone(), disabled, owner)
                .action(Box::new(action))
        };
        let properties = || {
            file_menu_item(
                "属性",
                Some(IconName::Info),
                FileAction::Properties,
                target.clone(),
                false,
                owner,
            )
            .action(Box::new(FileAction::Properties))
        };
        let mut menu = menu.min_w(px(224.));
        if can_open_single {
            menu = menu.item(default_open_menu_item(owner, &target, kind, cx));
        }
        if let Some((at_trash_root, can_restore, busy)) = trash {
            #[cfg(target_os = "linux")]
            if can_open_single && kind != EntryKind::Directory {
                menu = menu.item(choose_application_menu_item(owner, &target, false));
            }
            if can_open_single {
                menu = menu.separator();
            }
            menu = menu
                .item(item("剪切", FileAction::Cut, busy))
                .item(item("复制", FileAction::Copy, busy))
                .item(item("移动到…", FileAction::MoveTrashTo, busy))
                .item(item("复制到…", FileAction::CopyTrashTo, busy));
            if at_trash_root {
                menu = menu
                    .separator()
                    .item(item("从回收站恢复", FileAction::RestoreTrash, !can_restore))
                    .item(item("从回收站删除", FileAction::DeleteFromTrash, busy));
            }
            return menu.separator().item(properties());
        }
        if kind == EntryKind::Directory {
            menu = menu
                .item(open_menu_item(
                    owner,
                    &target,
                    "在新标签页打开",
                    |app, path, window, cx| {
                        app.new_tab(Some(Location::directory(path)), window, cx);
                    },
                ))
                .item(open_menu_item(
                    owner,
                    &target,
                    "在新窗口打开",
                    |app, path, _, cx| {
                        if let Err(error) =
                            App::open_window_at(cx, Some((path, app.bookmarks.clone())))
                        {
                            app.workspace_error = Some(format!("无法打开新窗口：{error}"));
                            cx.notify();
                        }
                    },
                ))
                .item(open_menu_item(
                    owner,
                    &target,
                    "打开外部终端",
                    |app, path, _, cx| app.open_external_terminal(path, cx),
                ));
        }
        #[cfg(target_os = "linux")]
        if can_open_single {
            menu = menu.item(choose_application_menu_item(
                owner,
                &target,
                kind == EntryKind::Directory,
            ));
        }

        let app = entity.read(cx);
        let paste_target = (kind == EntryKind::Directory).then_some(index);
        let paste_label = if paste_target.is_some() {
            "粘贴到此文件夹"
        } else {
            "粘贴"
        };
        menu = menu
            .separator()
            .item(item("剪切", FileAction::Cut, unavailable))
            .item(item("复制", FileAction::Copy, unavailable))
            .item(item(
                paste_label,
                FileAction::Paste,
                !app.can_paste_into(paste_target, cx),
            ))
            .separator()
            .item(item("重命名", FileAction::Rename, unavailable || multiple));

        let bookmark_kind = match kind {
            EntryKind::Directory => Some(BookmarkKind::Directory),
            EntryKind::File | EntryKind::Symlink => Some(BookmarkKind::File),
            _ => None,
        };
        if let Some(bookmark_kind) = bookmark_kind {
            let bookmarked = app.bookmarks.read(cx).find(&path).is_some();
            let label = if bookmarked {
                "从侧栏书签移除"
            } else {
                "添加到侧栏书签"
            };
            let target = path.clone();
            menu = menu.item(app_menu_item(owner, label, None, move |app, _, cx| {
                app.set_bookmark(target.clone(), bookmark_kind, !bookmarked, cx);
            }));
        }

        let current_tag = match app.current_location() {
            Some(Location::Tag { id }) => Some(*id),
            _ => None,
        };
        let tags: Vec<_> = app
            .tags(cx)
            .items()
            .iter()
            .map(|tag| (tag.id, tag.name.clone(), tag.contains(&path)))
            .collect();
        let tag_owner = owner.clone();
        menu.submenu("标签", window, cx, move |menu, _, cx| {
            super::tag_menu::build_tag_menu(
                menu,
                tag_owner.clone(),
                path.clone(),
                current_tag,
                &tags,
                cx,
            )
        })
        .separator()
        .item(item("移到回收站", FileAction::Trash, unavailable))
        .separator()
        .item(properties())
    }

    pub(super) fn build_file_background_menu(
        &self,
        menu: PopupMenu,
        owner: &WeakEntity<Self>,
        cx: &gpui_kit::App,
    ) -> PopupMenu {
        if !matches!(
            self.panes[self.pane_target].browser.state,
            DirectoryState::Ready(_)
        ) {
            return menu;
        }
        let target = FileMenuTarget {
            pane_id: self.panes[self.pane_target].id,
            navigation_revision: self.panes[self.pane_target].navigation_revision,
            path: None,
        };
        let directory = self.location();
        let mut menu = menu;
        if self.at_trash_root() {
            menu = menu.item(file_menu_item(
                "清空回收站",
                Some(IconName::Trash),
                FileAction::EmptyTrash,
                target.clone(),
                !self.can_empty_trash(),
                owner,
            ));
        }
        if directory.is_some() {
            for (label, icon, action) in [
                ("新建文件夹", IconName::FolderPlus, FileAction::NewFolder),
                ("新建文档", IconName::FilePlus, FileAction::NewDocument),
            ] {
                menu = menu.item(file_menu_item(
                    label,
                    Some(icon),
                    action,
                    target.clone(),
                    self.file_job.is_some(),
                    owner,
                ));
            }
        }
        if !self.panes[self.pane_target].browser.visible.is_empty() {
            menu = menu.item(file_menu_item(
                "全选",
                Some(IconName::ListChecks),
                FileAction::SelectAll,
                target.clone(),
                false,
                owner,
            ));
        }
        if self.can_paste(cx) {
            menu = menu.item(file_menu_item(
                "粘贴",
                Some(IconName::ClipboardPaste),
                FileAction::Paste,
                target.clone(),
                false,
                owner,
            ));
        }
        if let Some(directory) = directory {
            menu = menu.separator().item(external_terminal_item(
                directory.to_owned(),
                Some(IconName::SquareTerminal),
                owner,
            ));
            menu = menu.separator().item(file_menu_item(
                "属性",
                Some(IconName::Info),
                FileAction::Properties,
                target,
                false,
                owner,
            ));
        }
        menu
    }
}

fn open_menu_item(
    owner: &WeakEntity<App>,
    target: &FileMenuTarget,
    label: &'static str,
    action: impl Fn(&mut App, std::path::PathBuf, &mut Window, &mut Context<App>) + 'static,
) -> PopupMenuItem {
    with_open_menu_action(owner, target, PopupMenuItem::new(label), action)
}

#[cfg(target_os = "linux")]
fn choose_application_menu_item(
    owner: &WeakEntity<App>,
    target: &FileMenuTarget,
    directory: bool,
) -> PopupMenuItem {
    let label = if directory {
        "用其他应用打开文件夹…"
    } else {
        "打开方式…"
    };
    open_menu_item(owner, target, label, move |app, path, window, cx| {
        app.choose_open_with(path, directory, window, cx);
    })
    .action(Box::new(super::keymap::OpenFileWith))
}

fn with_open_menu_action(
    owner: &WeakEntity<App>,
    target: &FileMenuTarget,
    item: PopupMenuItem,
    action: impl Fn(&mut App, std::path::PathBuf, &mut Window, &mut Context<App>) + 'static,
) -> PopupMenuItem {
    let target = target.clone();
    with_app_menu_action(owner, item, move |app, window, cx| {
        let pane = app.pane();
        if pane.id == target.pane_id
            && pane.navigation_revision == target.navigation_revision
            && app.pane_changes_allowed()
            && let Some(path) = &target.path
            && pane.browser.visible_entry_index(path).is_some()
        {
            action(app, path.clone(), window, cx);
        }
    })
}

fn default_open_menu_item(
    owner: &WeakEntity<App>,
    target: &FileMenuTarget,
    kind: EntryKind,
    #[cfg_attr(not(target_os = "linux"), allow(unused_variables))] cx: &mut Context<PopupMenu>,
) -> PopupMenuItem {
    #[cfg(target_os = "linux")]
    if kind != EntryKind::Directory
        && let Some(path) = target.path.clone()
    {
        let state = cx.new(|_| DefaultOpenLabel { application: None });
        let query =
            cx.background_spawn(async move { sys::opener::default_file_application(&path) });
        let label = state.clone();
        state.update(cx, |_, cx| {
            cx.spawn(async move |label, cx| {
                if let Ok(Some(application)) = query.await {
                    let _ = label.update(cx, |label, cx| {
                        label.application = Some(application);
                        cx.notify();
                    });
                }
            })
            .detach();
        });
        let item = PopupMenuItem::element(move |_, _| label.clone());
        return with_open_menu_action(owner, target, item, move |app, path, window, cx| {
            if let Some(application) = &state.read(cx).application {
                let id = application.id.clone();
                app.open_file_target_with(
                    path,
                    kind,
                    move |path| sys::opener::open_with(path, &id),
                    window,
                    cx,
                );
            } else {
                app.open_file_target(path, kind, window, cx);
            }
        });
    }
    open_menu_item(owner, target, "打开", move |app, path, window, cx| {
        if kind == EntryKind::Directory {
            app.open_directory_entry(path, window, cx);
        } else {
            app.open_file_target(path, kind, window, cx);
        }
    })
}

fn external_terminal_item(
    path: std::path::PathBuf,
    icon: Option<IconName>,
    owner: &WeakEntity<App>,
) -> PopupMenuItem {
    app_menu_item(owner, "打开外部终端", icon, move |app, _, cx| {
        app.open_external_terminal(path.clone(), cx);
    })
}

fn file_menu_item(
    label: &'static str,
    icon: Option<IconName>,
    action: FileAction,
    target: FileMenuTarget,
    disabled: bool,
    owner: &WeakEntity<App>,
) -> PopupMenuItem {
    app_menu_item(owner, label, icon, move |app, window, cx| {
        app.file_action(action, Some(&target), window, cx);
    })
    .disabled(disabled)
}
