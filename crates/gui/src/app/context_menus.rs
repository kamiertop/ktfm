//! 右键菜单与设置预览共用的动作目录。

use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::prelude::*;
use settings::config::context_menu::{ContextMenuConfig, ContextMenuLayout};

use super::menu::MENU_ICON_EXTRA_GAP;

macro_rules! menu_items {
    ($($name:ident => ($key:literal, $label:literal, $icon:ident)),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(super) enum MenuItem { $($name),+ }

        impl MenuItem {
            pub(super) const fn appearance(self) -> (&'static str, &'static str, IconName) {
                match self {
                    $(Self::$name => ($key, $label, IconName::$icon)),+
                }
            }
        }
    }
}

menu_items! {
    Open => ("open", "打开", FolderOpen),
    NewTab => ("new_tab", "在新标签页打开", PanelsTopLeft),
    NewSplit => ("new_split", "在分屏中打开", Columns2),
    NewWindow => ("new_window", "在新窗口打开", AppWindow),
    Terminal => ("terminal", "打开外部终端", SquareTerminal),
    OpenWith => ("open_with", "打开方式…", AppWindowMac),
    Cut => ("cut", "剪切", Scissors),
    Duplicate => ("duplicate", "创建副本", Copy),
    CopyPath => ("copy_path","复制路径",Copy),
    InvertSelection => ("invert_selection","反选",RefreshCw),
    SelectPattern => ("select_pattern","按通配符选择",Search),
    Copy => ("copy", "复制", Copy),
    Paste => ("paste", "粘贴", ClipboardPaste),
    Undo => ("undo", "撤销文件操作", Undo2),
    Rename => ("rename", "重命名", PenLine),
    Compress => ("compress_zip", "压缩…", Archive),
    Extract => ("extract", "解压…", FolderOutput),
    Bookmark => ("bookmark", "切换侧栏书签", Bookmark),
    Scripts => ("scripts", "自定义脚本", SquareTerminal),
    Tags => ("tags", "标签", Tags),
    Trash => ("trash", "移到回收站", Trash),
    Properties => ("properties", "属性", Info),
    MoveTo => ("move_to", "移动到…", FolderInput),
    CopyTo => ("copy_to", "复制到…", FolderOutput),
    Restore => ("restore", "从回收站恢复", Undo2),
    Delete => ("delete", "从回收站删除", Trash),
    EmptyTrash => ("empty_trash", "清空回收站", Trash),
    NewFolder => ("new_folder", "新建文件夹", FolderPlus),
    NewDocument => ("new_document", "新建文档", FilePlus),
    SelectAll => ("select_all", "全选", ListChecks),
    RemoveBookmark => ("remove_bookmark", "从书签移除", BookmarkMinus),
    EditTag => ("edit_tag", "编辑标签", PenLine),
    DeleteTag => ("delete_tag", "删除标签", Trash),
    Unmount => ("unmount", "卸载", Eject),
}

impl MenuItem {
    pub(super) const fn key(self) -> &'static str {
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

    pub(super) const fn appearance(self) -> (&'static str, &'static str) {
        match self {
            Self::File => ("file", "文件条目"),
            Self::Folder => ("folder", "文件夹条目"),
            Self::Background => ("background", "文件区空白处"),
            Self::TrashEntry => ("trash_entry", "回收站条目"),
            Self::TrashBackground => ("trash_background", "回收站空白处"),
            Self::SidebarBookmark => ("sidebar_bookmark", "侧栏书签"),
            Self::SidebarTag => ("sidebar_tag", "侧栏标签"),
            Self::SidebarDevice => ("sidebar_device", "侧栏设备"),
            Self::SidebarTrash => ("sidebar_trash", "侧栏回收站"),
        }
    }

    pub(super) const fn key(self) -> &'static str {
        self.appearance().0
    }

    fn groups(self) -> &'static [&'static [MenuItem]] {
        use MenuItem::{
            Bookmark, Compress, Copy, CopyPath, CopyTo, Cut, Delete, DeleteTag, Duplicate, EditTag,
            EmptyTrash, Extract, InvertSelection, MoveTo, NewDocument, NewFolder, NewSplit, NewTab,
            NewWindow, Open, OpenWith, Paste, Properties, RemoveBookmark, Rename, Restore, Scripts,
            SelectAll, SelectPattern, Tags, Terminal, Trash, Undo, Unmount,
        };
        match self {
            Self::File => &[
                &[Open, OpenWith],
                &[Cut, Copy, CopyPath, Duplicate, Paste],
                &[Rename, Compress, Extract, Bookmark, Tags, Scripts],
                &[Trash],
                &[Properties],
            ],
            Self::Folder => &[
                &[Open, NewTab, NewWindow, NewSplit, Terminal, OpenWith],
                &[Cut, Copy, CopyPath, Duplicate, Paste],
                &[Rename, Compress, Bookmark, Tags, Scripts],
                &[Trash],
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
