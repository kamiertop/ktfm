//! 右键菜单与设置预览共用的动作目录。

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::prelude::*;
use settings::config::context_menu::{ContextMenuConfig, ContextMenuLayout};

use super::menu::MENU_ICON_EXTRA_GAP;

macro_rules! menu_items {
    ($($name:ident => ($key:literal, $label:expr, $icon:ident)),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(super) enum MenuItem { $($name),+ }

        impl MenuItem {
            pub(super) fn appearance(self) -> (&'static str, &'static str, IconName) {
                match self {
                    $(Self::$name => ($key, $label, IconName::$icon)),+
                }
            }
        }
    }
}

menu_items! {
    Open => ("open", tr!("file.open"), FolderOpen),
    ShowInFolder => ("show_in_folder", tr!("file.show_in_folder"), FolderSearch),
    NewTab => ("new_tab", tr!("file.open_in_new_tab"), PanelsTopLeft),
    NewSplit => ("new_split", tr!("file.open_in_split_pane"), Columns2),
    NewWindow => ("new_window", tr!("file.open_in_new_window"), AppWindow),
    Terminal => ("terminal", tr!("file.open_external_terminal"), SquareTerminal),
    OpenWith => ("open_with", tr!("file.open_with"), AppWindowMac),
    Cut => ("cut", tr!("file.cut"), Scissors),
    Duplicate => ("duplicate", tr!("file.duplicate"), Copy),
    CopyPath => ("copy_path",tr!("file.copy_path"),Copy),
    InvertSelection => ("invert_selection",tr!("file.invert_selection"),RefreshCw),
    SelectPattern => ("select_pattern",tr!("file.select_by_pattern"),Search),
    Copy => ("copy", tr!("file.copy"), Copy),
    Paste => ("paste", tr!("file.paste"), ClipboardPaste),
    Undo => ("undo", tr!("file.undo_file_operation"), Undo2),
    Rename => ("rename", tr!("file.rename"), PenLine),
    Compress => ("compress_zip", tr!("file.compress"), Archive),
    Extract => ("extract", tr!("file.extract"), FolderOutput),
    PreviewArchive => ("preview_archive", tr!("archive_preview.title"), Eye),
    Bookmark => ("bookmark", tr!("file.toggle_sidebar_bookmark"), Bookmark),
    Scripts => ("scripts", tr!("file.custom_scripts"), SquareTerminal),
    Tags => ("tags", tr!("file.tags"), Tags),
    Trash => ("trash", tr!("file.move_to_trash"), Trash),
    Properties => ("properties", tr!("file.properties"), Info),
    MoveTo => ("move_to", tr!("file.move_to"), FolderInput),
    CopyTo => ("copy_to", tr!("file.copy_to"), FolderOutput),
    Restore => ("restore", tr!("file.restore_from_trash"), Undo2),
    Delete => ("delete", tr!("file.delete_from_trash"), Trash),
    EmptyTrash => ("empty_trash", tr!("file.empty_trash"), Trash),
    NewFolder => ("new_folder", tr!("file.new_folder"), FolderPlus),
    NewDocument => ("new_document", tr!("file.new_document"), FilePlus),
    SelectAll => ("select_all", tr!("file.select_all"), ListChecks),
    RemoveBookmark => ("remove_bookmark", tr!("file.remove_bookmark"), BookmarkMinus),
    EditTag => ("edit_tag", tr!("file.edit_tag"), PenLine),
    DeleteTag => ("delete_tag", tr!("file.delete_tag"), Trash),
    Unmount => ("unmount", tr!("file.unmount"), Eject),
}

impl MenuItem {
    pub(super) fn key(self) -> &'static str {
        self.appearance().0
    }

    pub(super) fn is_visible(self, layout: Option<&ContextMenuLayout>) -> bool {
        layout.is_none_or(|layout| !layout.hidden.contains(self.key()))
    }

    pub(super) fn icon(self) -> Icon {
        Icon::new(self.appearance().2).mr(MENU_ICON_EXTRA_GAP)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum MenuScope {
    #[default]
    File,
    Folder,
    Background,
    TrashEntry,
    TrashBackground,
    SidebarBookmark,
    SidebarTag,
    SidebarDevice,
    SidebarTrash,
}

impl MenuScope {
    pub(super) const ALL: &[Self] = &[
        Self::File,
        Self::Folder,
        Self::Background,
        Self::TrashEntry,
        Self::TrashBackground,
        Self::SidebarBookmark,
        Self::SidebarTag,
        Self::SidebarDevice,
        Self::SidebarTrash,
    ];

    pub(super) fn appearance(self) -> (&'static str, &'static str) {
        match self {
            Self::File => ("file", tr!("context.file")),
            Self::Folder => ("folder", tr!("context.folder")),
            Self::Background => ("background", tr!("context.folder_background")),
            Self::TrashEntry => ("trash_entry", tr!("context.item_in_trash")),
            Self::TrashBackground => ("trash_background", tr!("context.trash_background")),
            Self::SidebarBookmark => ("sidebar_bookmark", tr!("context.sidebar_bookmark")),
            Self::SidebarTag => ("sidebar_tag", tr!("context.sidebar_tag")),
            Self::SidebarDevice => ("sidebar_device", tr!("context.sidebar_device")),
            Self::SidebarTrash => ("sidebar_trash", tr!("context.sidebar_trash")),
        }
    }

    pub(super) fn key(self) -> &'static str {
        self.appearance().0
    }

    fn groups(self) -> &'static [&'static [MenuItem]] {
        use MenuItem::{
            Bookmark, Compress, Copy, CopyPath, CopyTo, Cut, Delete, DeleteTag, Duplicate, EditTag,
            EmptyTrash, Extract, InvertSelection, MoveTo, NewDocument, NewFolder, NewSplit, NewTab,
            NewWindow, Open, OpenWith, Paste, PreviewArchive, Properties, RemoveBookmark, Rename,
            Restore, Scripts, SelectAll, SelectPattern, ShowInFolder, Tags, Terminal, Trash, Undo,
            Unmount,
        };
        match self {
            Self::File => &[
                &[Open, OpenWith, ShowInFolder],
                &[Cut, Copy, CopyPath, Duplicate, Paste],
                &[
                    Rename,
                    Compress,
                    Extract,
                    PreviewArchive,
                    Bookmark,
                    Tags,
                    Scripts,
                ],
                &[Trash],
                &[Properties],
            ],
            Self::Folder => &[
                &[Open],
                &[Cut, Copy, Paste, Rename],
                &[Trash],
                &[CopyPath, Duplicate, Compress],
                &[NewTab, NewWindow, NewSplit, Terminal, OpenWith],
                &[Bookmark, Tags, Scripts],
                &[Properties],
            ],
            Self::Background => &[
                &[
                    NewFolder,
                    NewDocument,
                    SelectAll,
                    InvertSelection,
                    SelectPattern,
                    Paste,
                    Undo,
                ],
                &[Terminal],
                &[Properties],
            ],
            Self::TrashEntry => &[
                &[Open, OpenWith],
                &[Cut, Copy, MoveTo, CopyTo],
                &[Restore, Delete],
                &[Properties],
            ],
            Self::TrashBackground => &[&[
                EmptyTrash,
                SelectAll,
                InvertSelection,
                SelectPattern,
                Paste,
                Undo,
            ]],
            Self::SidebarBookmark => &[
                &[Open, NewTab, NewWindow, NewSplit],
                &[RemoveBookmark, Rename, Properties],
            ],
            Self::SidebarTag => &[&[NewTab, EditTag, DeleteTag]],
            Self::SidebarDevice => &[&[NewTab, NewWindow, NewSplit], &[Unmount, Properties]],
            Self::SidebarTrash => &[&[NewTab]],
        }
    }

    pub(super) fn ordered(self, layout: Option<&ContextMenuLayout>) -> Vec<(MenuItem, usize)> {
        let mut items: Vec<_> = self
            .groups()
            .iter()
            .enumerate()
            .flat_map(|(group, items)| items.iter().copied().map(move |item| (item, group)))
            .filter(|(item, _)| {
                cfg!(target_os = "linux")
                    || !matches!(
                        item,
                        MenuItem::OpenWith | MenuItem::Compress | MenuItem::Extract
                    )
            })
            .collect();
        if let Some(layout) = layout {
            // 稳定排序：忽略失效标识，新动作仍按默认顺序排在未配置的部分。
            items.sort_by_key(|(item, _)| {
                layout
                    .order
                    .iter()
                    .position(|id| id == item.key())
                    .unwrap_or(usize::MAX)
            });
        }
        items
    }
}

#[derive(Default)]
pub(super) struct MenuEntries(Vec<(MenuItem, Option<PopupMenuItem>)>);

impl MenuEntries {
    pub(super) fn item(mut self, id: MenuItem, item: PopupMenuItem) -> Self {
        self.0.push((id, Some(item.icon(id.icon()))));
        self
    }

    pub(super) fn submenu(mut self, id: MenuItem) -> Self {
        self.0.push((id, None));
        self
    }

    pub(super) fn finish(
        self,
        menu: PopupMenu,
        scope: MenuScope,
        config: &ContextMenuConfig,
    ) -> PopupMenu {
        self.finish_with_submenu(menu, scope, config, |menu, _| menu)
    }

    pub(super) fn finish_with_submenu(
        mut self,
        mut menu: PopupMenu,
        scope: MenuScope,
        config: &ContextMenuConfig,
        mut submenu: impl FnMut(PopupMenu, MenuItem) -> PopupMenu,
    ) -> PopupMenu {
        let layout = config.get(scope.key());

        let mut previous_group = None;
        for (id, group) in scope.ordered(layout) {
            if !id.is_visible(layout) {
                continue;
            }
            let Some(index) = self.0.iter().position(|(candidate, _)| *candidate == id) else {
                continue;
            };
            if previous_group.is_some_and(|previous| previous != group) {
                menu = menu.separator();
            }
            previous_group = Some(group);
            menu = match self.0.swap_remove(index).1 {
                Some(item) => menu.item(item),
                None => submenu(menu, id),
            };
        }
        menu
    }
}

#[cfg(test)]
mod tests {
    use super::{ContextMenuLayout, MenuItem, MenuScope};

    #[test]
    fn folder_menu_prioritizes_file_actions_unless_reordered() {
        use MenuItem::{Copy, Cut, NewTab, Open, Paste, Rename, Trash};

        let order = |layout| {
            MenuScope::Folder
                .ordered(layout)
                .into_iter()
                .map(|(item, _)| item)
                .collect::<Vec<_>>()
        };
        assert!(order(None).starts_with(&[Open, Cut, Copy, Paste, Rename, Trash]));
        let custom = ContextMenuLayout {
            order: vec![NewTab.key().into(), Open.key().into()],
            ..ContextMenuLayout::default()
        };
        assert!(order(Some(&custom)).starts_with(&[NewTab, Open, Cut, Copy]));
    }

    #[test]
    fn show_in_folder_follows_open_actions_only_in_file_menu() {
        use MenuItem::{Open, OpenWith, ShowInFolder};

        let file: Vec<_> = MenuScope::File
            .ordered(None)
            .into_iter()
            .map(|(item, _)| item)
            .collect();
        let expected: &[MenuItem] = if cfg!(target_os = "linux") {
            &[Open, OpenWith, ShowInFolder]
        } else {
            &[Open, ShowInFolder]
        };
        assert!(file.starts_with(expected));
        for scope in MenuScope::ALL.iter().filter(|s| **s != MenuScope::File) {
            assert!(
                scope
                    .ordered(None)
                    .iter()
                    .all(|(item, _)| *item != ShowInFolder),
                "{scope:?} 不应包含在文件夹中显示"
            );
        }
    }
}
