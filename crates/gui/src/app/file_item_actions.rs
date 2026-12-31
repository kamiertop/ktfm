use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
#[cfg(target_os = "linux")]
use gpui_kit::{AppContext as _, IntoElement, Render};
use gpui_kit::{Context, SharedString, WeakEntity, Window, px};
use settings::command::AppCommand;
use settings::config::bookmark::BookmarkKind;
use settings::config::tab::Location;
use vfs::EntryKind;

use super::App;
use super::browser::DirectoryState;
use super::context_menus::{MenuEntries, MenuItem, MenuScope};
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
            || SharedString::from(tr!("file.open")),
            |application| tr!("file.open_with_dialog", value = application.name).into(),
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
                self.open_new_window(path, cx);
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
            if app.pane_mut().browser.select_for_context_menu(index) {
                cx.notify();
            }
        });
        let app = entity.read(cx);
        let missing = kind == EntryKind::Missing;
        let unavailable = app.has_regular_file_job() || missing;
        let multiple = app.pane().browser.selection_len() > 1;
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
            file_menu_item(label, action, target.clone(), disabled, owner).action(Box::new(action))
        };
        let properties = || {
            file_menu_item(
                tr!("file.properties"),
                FileAction::Properties,
                target.clone(),
                false,
                owner,
            )
            .action(Box::new(FileAction::Properties))
        };
        let menu = menu.min_w(px(224.));
        let mut entries = MenuEntries::default();
        if can_open_single {
            entries = entries.item(
                MenuItem::Open,
                default_open_menu_item(owner, &target, kind, cx),
            );
        }
        if entity.read(cx).in_trash() {
            return build_trash_item_menu(
                menu,
                entries,
                entity.read(cx),
                owner,
                &target,
                can_open_single && kind != EntryKind::Directory,
                cx,
            );
        }
        if kind == EntryKind::Directory {
            entries = entries
                .item(
                    MenuItem::NewTab,
                    open_menu_item(
                        owner,
                        &target,
                        tr!("file.open_in_new_tab"),
                        |app, path, window, cx| {
                            app.new_tab(Some(Location::directory(path)), window, cx);
                        },
                    ),
                )
                .item(
                    MenuItem::NewWindow,
                    open_menu_item(
                        owner,
                        &target,
                        tr!("file.open_in_new_window"),
                        |app, path, _, cx| {
                            app.open_new_window(path, cx);
                        },
                    ),
                )
                .item(
                    MenuItem::NewSplit,
                    open_menu_item(
                        owner,
                        &target,
                        tr!("file.open_in_split_pane"),
                        Self::open_in_split,
                    )
                    .disabled(!entity.read(cx).can_open_in_split()),
                )
                .item(
                    MenuItem::Terminal,
                    open_menu_item(
                        owner,
                        &target,
                        tr!("file.open_external_terminal"),
                        |app, path, _, cx| app.open_external_terminal(path, cx),
                    ),
                );
        }
        #[cfg(target_os = "linux")]
        if can_open_single {
            entries = entries.item(
                MenuItem::OpenWith,
                choose_application_menu_item(owner, &target, kind == EntryKind::Directory),
            );
        }
        // 搜索、最近和标签结果来自不同目录，提供跳转到文件所在目录并选中它的入口。
        if !multiple
            && matches!(kind, EntryKind::File | EntryKind::Symlink)
            && entity.read(cx).show_entry_location()
        {
            entries = entries.item(
                MenuItem::ShowInFolder,
                open_menu_item(
                    owner,
                    &target,
                    tr!("file.show_in_folder"),
                    Self::show_in_folder,
                ),
            );
        }

        let app = entity.read(cx);
        let relative = app.location().is_some();
        let paste_target = (kind == EntryKind::Directory).then_some(index);
        let paste_label = if paste_target.is_some() {
            tr!("file.paste_into_this_folder")
        } else {
            tr!("file.paste")
        };
        entries = entries
            .item(
                MenuItem::Cut,
                item(tr!("file.cut"), FileAction::Cut, missing),
            )
            .item(
                MenuItem::Copy,
                item(tr!("file.copy"), FileAction::Copy, missing),
            )
            .submenu(MenuItem::CopyPath)
            .item(
                MenuItem::Duplicate,
                item(
                    tr!("file.duplicate"),
                    FileAction::Duplicate,
                    unavailable || app.location().is_none() || app.recursive_search(),
                ),
            )
            .item(
                MenuItem::Paste,
                item(
                    paste_label,
                    FileAction::Paste,
                    !app.can_paste_into(paste_target, cx),
                ),
            )
            .item(
                MenuItem::Rename,
                item(
                    if multiple {
                        tr!("file.batch_rename")
                    } else {
                        tr!("file.rename")
                    },
                    FileAction::Rename,
                    unavailable,
                ),
            );

        if cfg!(target_os = "linux") {
            entries = entries.item(
                MenuItem::Compress,
                item(
                    tr!("file.compress"),
                    FileAction::Compress,
                    missing || app.compression_sources().is_none(),
                ),
            );
        }

        if let Some(archive_path) = app.extraction_source() {
            let archive_path = archive_path.to_path_buf();
            entries = entries
                .item(
                    MenuItem::Extract,
                    item(tr!("file.extract"), FileAction::Extract, false),
                )
                .item(
                    MenuItem::PreviewArchive,
                    app_menu_item(
                        owner,
                        tr!("archive_preview.title"),
                        move |this, window, cx| {
                            this.open_archive_preview(archive_path.clone(), window, cx);
                        },
                    ),
                );
        }

        let bookmark_kind = match kind {
            EntryKind::Directory => Some(BookmarkKind::Directory),
            EntryKind::File | EntryKind::Symlink => Some(BookmarkKind::File),
            _ => None,
        };
        if let Some(bookmark_kind) = bookmark_kind {
            let bookmarked = app.bookmarks.read(cx).find(&path).is_some();
            let label = if bookmarked {
                tr!("file.remove_from_sidebar_bookmarks")
            } else {
                tr!("file.add_to_sidebar_bookmarks")
            };
            let target = path.clone();
            entries = entries.item(
                MenuItem::Bookmark,
                app_menu_item(owner, label, move |app, _, cx| {
                    app.set_bookmark(target.clone(), bookmark_kind, !bookmarked, cx);
                }),
            );
        }

        let scope = if kind == EntryKind::Directory {
            MenuScope::Folder
        } else {
            MenuScope::File
        };
        let scripts: Vec<_> = cx
            .global::<ActivePreferences>()
            .0
            .custom_actions
            .iter()
            .filter(|script| !multiple && super::scripts::matches_target(script, &path, kind))
            .map(|item| (item.id, SharedString::from(item.name.clone())))
            .collect();
        if !scripts.is_empty() {
            entries = entries.submenu(MenuItem::Scripts);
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
        let config = cx.global::<ActivePreferences>().0.context_menus.clone();
        entries
            .submenu(MenuItem::Tags)
            .item(
                MenuItem::Trash,
                if app.current_location() == Some(&Location::Recent) {
                    item(
                        tr!("file.remove_from_recent"),
                        FileAction::Trash,
                        app.has_regular_file_job(),
                    )
                } else {
                    item(tr!("file.move_to_trash"), FileAction::Trash, unavailable)
                },
            )
            .item(MenuItem::Properties, properties())
            .finish_with_submenu(menu, scope, &config, |menu, id| {
                let path = path.clone();
                if id == MenuItem::CopyPath {
                    let owner = owner.clone();
                    let target = target.clone();
                    return menu.submenu_with_icon(
                        Some(id.icon()),
                        tr!("file.copy_path"),
                        window,
                        cx,
                        move |mut menu, _, _| {
                            for (label, action) in [
                                (tr!("file.absolute_path"), FileAction::CopyPath),
                                (tr!("file.relative_path"), FileAction::CopyRelative),
                                (tr!("file.file_uri"), FileAction::CopyUri),
                            ] {
                                menu = menu.item(file_menu_item(
                                    label,
                                    action,
                                    target.clone(),
                                    action == FileAction::CopyRelative && !relative,
                                    &owner,
                                ));
                            }
                            menu
                        },
                    );
                }
                if id == MenuItem::Scripts {
                    let owner = owner.clone();
                    let scripts = scripts.clone();
                    let revision = target.navigation_revision;
                    return menu.submenu_with_icon(
                        Some(id.icon()),
                        tr!("file.custom_scripts"),
                        window,
                        cx,
                        move |mut menu, _, _| {
                            for (id, label) in &scripts {
                                let script_id = *id;
                                let path = path.clone();
                                menu = menu.item(app_menu_item(
                                    &owner,
                                    label.clone(),
                                    move |app, _, cx| {
                                        if app.pane().id == pane_id
                                            && app.pane().navigation_revision == revision
                                        {
                                            app.run_script(script_id, &path, cx);
                                        }
                                    },
                                ));
                            }
                            menu
                        },
                    );
                }
                let tags = tags.clone();
                let tag_owner = owner.clone();
                menu.submenu_with_icon(
                    Some(MenuItem::Tags.icon()),
                    tr!("file.tags"),
                    window,
                    cx,
                    move |menu, _, cx| {
                        super::tag_menu::build_tag_menu(
                            menu,
                            tag_owner.clone(),
                            path.clone(),
                            current_tag,
                            &tags,
                            cx,
                        )
                    },
                )
            })
    }

    pub(super) fn build_file_background_menu(
        &self,
        menu: PopupMenu,
        owner: &WeakEntity<Self>,
        cx: &gpui_kit::App,
    ) -> PopupMenu {
        if !matches!(self.pane().browser.state, DirectoryState::Ready(_)) {
            return menu;
        }
        let target = FileMenuTarget {
            pane_id: self.pane().id,
            navigation_revision: self.pane().navigation_revision,
            path: None,
        };
        let directory = self.location();
        let mut entries = MenuEntries::default();
        if self.at_trash_root() {
            entries = entries.item(
                MenuItem::EmptyTrash,
                file_menu_item(
                    tr!("file.empty_trash"),
                    FileAction::EmptyTrash,
                    target.clone(),
                    !self.can_empty_trash(),
                    owner,
                ),
            );
        }
        if directory.is_some() {
            for (id, label, action) in [
                (
                    MenuItem::NewFolder,
                    tr!("file.new_folder"),
                    FileAction::NewFolder,
                ),
                (
                    MenuItem::NewDocument,
                    tr!("file.new_document"),
                    FileAction::NewDocument,
                ),
            ] {
                entries = entries.item(
                    id,
                    file_menu_item(
                        label,
                        action,
                        target.clone(),
                        self.has_regular_file_job(),
                        owner,
                    ),
                );
            }
        }
        if !self.pane().browser.visible.is_empty() {
            for (id, label, action) in [
                (
                    MenuItem::InvertSelection,
                    tr!("file.invert_selection"),
                    FileAction::InvertSelection,
                ),
                (
                    MenuItem::SelectPattern,
                    tr!("file.select_by_pattern_dialog"),
                    FileAction::SelectPattern,
                ),
            ] {
                entries = entries.item(
                    id,
                    file_menu_item(label, action, target.clone(), false, owner),
                );
            }
            entries = entries.item(
                MenuItem::SelectAll,
                file_menu_item(
                    tr!("file.select_all"),
                    FileAction::SelectAll,
                    target.clone(),
                    false,
                    owner,
                ),
            );
        }
        if self.can_undo_file_operation(cx) {
            entries = entries.item(
                MenuItem::Undo,
                file_menu_item(
                    tr!("file.undo_file_operation"),
                    FileAction::Undo,
                    target.clone(),
                    false,
                    owner,
                ),
            );
        }
        if self.can_paste(cx) {
            entries = entries.item(
                MenuItem::Paste,
                file_menu_item(
                    tr!("file.paste"),
                    FileAction::Paste,
                    target.clone(),
                    false,
                    owner,
                ),
            );
        }
        if let Some(directory) = directory {
            entries = entries
                .item(
                    MenuItem::Terminal,
                    external_terminal_item(directory.to_owned(), owner),
                )
                .item(
                    MenuItem::Properties,
                    file_menu_item(
                        tr!("file.properties"),
                        FileAction::Properties,
                        target,
                        false,
                        owner,
                    ),
                );
        }
        let scope = if self.in_trash() {
            MenuScope::TrashBackground
        } else {
            MenuScope::Background
        };
        entries.finish(
            menu,
            scope,
            &cx.global::<ActivePreferences>().0.context_menus,
        )
    }
}

fn build_trash_item_menu(
    menu: PopupMenu,
    mut entries: MenuEntries,
    app: &App,
    owner: &WeakEntity<App>,
    target: &FileMenuTarget,
    #[cfg_attr(not(target_os = "linux"), allow(unused_variables))] offers_open_with: bool,
    cx: &gpui_kit::App,
) -> PopupMenu {
    let at_trash_root = app.at_trash_root();
    let can_restore = app.can_restore_trash();
    let busy = app.has_regular_file_job();
    let item = |label, action, disabled| {
        file_menu_item(label, action, target.clone(), disabled, owner).action(Box::new(action))
    };
    #[cfg(target_os = "linux")]
    if offers_open_with {
        entries = entries.item(
            MenuItem::OpenWith,
            choose_application_menu_item(owner, target, false),
        );
    }
    entries = entries
        .item(MenuItem::Cut, item(tr!("file.cut"), FileAction::Cut, busy))
        .item(
            MenuItem::Copy,
            item(tr!("file.copy"), FileAction::Copy, busy),
        )
        .item(
            MenuItem::MoveTo,
            item(tr!("file.move_to"), FileAction::MoveTrashTo, busy),
        )
        .item(
            MenuItem::CopyTo,
            item(tr!("file.copy_to"), FileAction::CopyTrashTo, busy),
        );
    if at_trash_root {
        entries = entries
            .item(
                MenuItem::Restore,
                item(
                    tr!("file.restore_from_trash"),
                    FileAction::RestoreTrash,
                    !can_restore,
                ),
            )
            .item(
                MenuItem::Delete,
                item(
                    tr!("file.delete_from_trash"),
                    FileAction::DeleteFromTrash,
                    busy,
                ),
            );
    }
    entries
        .item(
            MenuItem::Properties,
            item(tr!("file.properties"), FileAction::Properties, false),
        )
        .finish(
            menu,
            MenuScope::TrashEntry,
            &cx.global::<ActivePreferences>().0.context_menus,
        )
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
        tr!("file.open_folder_with_another_app")
    } else {
        tr!("file.open_with")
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
        let item =
            PopupMenuItem::element(move |_, _| label.clone()).accessibility_label(tr!("file.open"));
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
    open_menu_item(
        owner,
        target,
        tr!("file.open"),
        move |app, path, window, cx| {
            if kind == EntryKind::Directory {
                app.open_directory_entry(path, window, cx);
            } else {
                app.open_file_target(path, kind, window, cx);
            }
        },
    )
}

fn external_terminal_item(path: std::path::PathBuf, owner: &WeakEntity<App>) -> PopupMenuItem {
    app_menu_item(
        owner,
        tr!("file.open_external_terminal"),
        move |app, _, cx| {
            app.open_external_terminal(path.clone(), cx);
        },
    )
}

fn file_menu_item(
    label: &'static str,
    action: FileAction,
    target: FileMenuTarget,
    disabled: bool,
    owner: &WeakEntity<App>,
) -> PopupMenuItem {
    app_menu_item(owner, label, move |app, window, cx| {
        app.file_action(action, Some(&target), window, cx);
    })
    .disabled(disabled)
}
