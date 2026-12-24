use gpui_kit::component::menu::PopupMenu;
use gpui_kit::{Context, Pixels, WeakEntity, Window, px};
use settings::config::bookmark::BookmarkKind;
use settings::config::tab::Location;
use uuid::Uuid;

use super::App;
use super::context_menus::{MenuEntries, MenuItem, MenuScope};
use super::menu::app_menu_item;
use super::preferences::ActivePreferences;

// 保持书签菜单紧凑，较长的菜单项可以撑宽。
const BOOKMARK_MENU_MIN_WIDTH: Pixels = px(140.);

#[derive(Clone, Copy)]
enum Command {
    Open,
    NewTab,
    NewWindow,
    NewSplit,
    Remove,
    Rename,
    Properties,
}

const COMMANDS: [Command; 7] = [
    Command::Open,
    Command::NewTab,
    Command::NewWindow,
    Command::NewSplit,
    Command::Remove,
    Command::Rename,
    Command::Properties,
];

impl Command {
    fn appearance(self, kind: BookmarkKind) -> (&'static str, MenuItem) {
        match self {
            Self::Open => (tr!("file.open"), MenuItem::Open),
            Self::NewTab if kind == BookmarkKind::File => (
                tr!("file.open_containing_folder_in_new_tab"),
                MenuItem::NewTab,
            ),
            Self::NewWindow if kind == BookmarkKind::File => (
                tr!("file.open_containing_folder_in_new_window"),
                MenuItem::NewWindow,
            ),
            Self::NewSplit if kind == BookmarkKind::File => (
                tr!("file.open_containing_folder_in_split_pane"),
                MenuItem::NewSplit,
            ),
            Self::NewSplit => (tr!("file.open_in_split_pane"), MenuItem::NewSplit),
            Self::NewTab => (tr!("file.open_in_new_tab"), MenuItem::NewTab),
            Self::NewWindow => (tr!("file.open_in_new_window"), MenuItem::NewWindow),
            Self::Remove => (tr!("file.remove_bookmark"), MenuItem::RemoveBookmark),
            Self::Rename => (tr!("file.rename"), MenuItem::Rename),
            Self::Properties => (tr!("file.properties"), MenuItem::Properties),
        }
    }
}

impl App {
    pub(super) fn build_bookmark_menu(
        &self,
        id: Uuid,
        anchor_y: Pixels,
        menu: PopupMenu,
        owner: &WeakEntity<Self>,
        cx: &gpui_kit::App,
    ) -> PopupMenu {
        let Some(bookmark) = self.bookmarks.read(cx).get(id) else {
            return menu;
        };
        let has_directory =
            bookmark.kind == BookmarkKind::Directory || bookmark.path.0.parent().is_some();
        let mut entries = MenuEntries::default();
        for command in COMMANDS {
            let (label, item) = command.appearance(bookmark.kind);
            let disabled = (!has_directory
                && matches!(
                    command,
                    Command::NewTab | Command::NewWindow | Command::NewSplit
                ))
                || (matches!(command, Command::NewSplit) && !self.can_open_in_split());
            entries = entries.item(
                item,
                app_menu_item(owner, label, move |app, window, cx| {
                    app.apply_bookmark_command(id, command, anchor_y, window, cx);
                })
                .disabled(disabled),
            );
        }
        entries.finish(
            menu.min_w(BOOKMARK_MENU_MIN_WIDTH),
            MenuScope::SidebarBookmark,
            &cx.global::<ActivePreferences>().0.context_menus,
        )
    }

    fn apply_bookmark_command(
        &mut self,
        id: Uuid,
        command: Command,
        anchor_y: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match command {
            Command::Open => self.open_bookmark(id, window, cx),
            Command::NewTab | Command::NewWindow | Command::NewSplit => {
                let Some(bookmark) = self.bookmarks.read(cx).get(id) else {
                    return;
                };
                let path = if bookmark.kind == BookmarkKind::File {
                    bookmark.path.0.parent()
                } else {
                    Some(bookmark.path.0.as_path())
                };
                let Some(path) = path.map(ToOwned::to_owned) else {
                    return;
                };
                if matches!(command, Command::NewTab) {
                    self.new_tab(Some(Location::directory(path)), window, cx);
                } else if matches!(command, Command::NewSplit) {
                    self.open_in_split(path, window, cx);
                } else {
                    self.open_new_window(path, cx);
                }
            }
            Command::Remove => {
                self.change_bookmarks(move |bookmarks| bookmarks.remove(id), cx);
            }
            Command::Rename => {
                self.rename_bookmark(id, anchor_y, window, cx);
            }
            Command::Properties => {
                self.open_bookmark_properties(id, window, cx);
            }
        }
    }
}
