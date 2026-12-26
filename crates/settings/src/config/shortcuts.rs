use serde::{Deserialize, Serialize};

#[cfg(target_os = "linux")]
const DEFAULT_PROPERTIES: &str = "alt-enter";
#[cfg(not(target_os = "linux"))]
const DEFAULT_PROPERTIES: &str = "space";
pub const MOUSE_BACK: &str = "mouse-back";
pub const MOUSE_FORWARD: &str = "mouse-forward";

/// 全部可配置快捷键，使用 GPUI 的按键格式存储。
///
/// 每个字段对应 gui crate `keymap::SHORTCUTS` 注册表中的一条记录；
/// 空数组表示未绑定。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShortcutConfig {
    pub reopen_tab: Vec<String>,
    pub invert_selection: Vec<String>,
    pub select_pattern: Vec<String>,
    pub copy_path: Vec<String>,
    pub new_tab: Vec<String>,
    pub next_tab: Vec<String>,
    pub previous_tab: Vec<String>,
    pub close_tab: Vec<String>,
    pub split_pane: Vec<String>,
    pub split_down: Vec<String>,
    pub split_left: Vec<String>,
    pub split_up: Vec<String>,
    pub pane_left: Vec<String>,
    pub pane_right: Vec<String>,
    pub pane_up: Vec<String>,
    pub pane_down: Vec<String>,
    pub close_current_pane: Vec<String>,
    pub open_terminal: Vec<String>,
    pub open_preferences: Vec<String>,
    pub move_across: Vec<String>,
    pub copy_across: Vec<String>,
    pub command_palette: Vec<String>,
    /// 返回当前标签页的上一条目录历史。
    pub navigate_back: Vec<String>,
    /// 前往当前标签页的下一条目录历史。
    pub navigate_forward: Vec<String>,
    /// 编辑当前窗格的地址栏，默认 Ctrl+L。
    pub edit_path: Vec<String>,
    /// 切换当前窗格的隐藏文件显示，默认 Ctrl+H。
    pub toggle_hidden: Vec<String>,
    /// 仅过滤当前层级，默认 /。
    pub filter_directory: Vec<String>,
    /// 聚焦当前窗格的搜索框，默认 Ctrl+F。
    pub focus_search: Vec<String>,
    /// 打开所选项目的应用选择器，默认 Ctrl+Enter。
    pub open_with: Vec<String>,
    pub zoom_in: Vec<String>,
    pub zoom_out: Vec<String>,
    /// 切换到网格视图，默认 Alt+1。
    pub view_grid: Vec<String>,
    /// 切换到列表视图，默认 Alt+2。
    pub view_list: Vec<String>,
    pub select_all: Vec<String>,
    pub copy: Vec<String>,
    pub cut: Vec<String>,
    pub paste: Vec<String>,
    pub duplicate: Vec<String>,
    pub undo: Vec<String>,
    pub rename: Vec<String>,
    pub trash: Vec<String>,
    /// 永久删除所选项目，默认 Ctrl+Delete。
    pub permanent_delete: Vec<String>,
    /// 新建文件夹，默认不绑定。
    pub new_folder: Vec<String>,
    /// 新建文档，默认不绑定。
    pub new_document: Vec<String>,
    /// 显示所选项目或当前文件夹的属性，Linux 默认 Alt+Enter。
    pub properties: Vec<String>,
    /// 快速预览所选项目，默认空格。
    pub quick_preview: Vec<String>,
    /// 内嵌终端选区复制。
    pub terminal_copy: Vec<String>,
    /// 内嵌终端剪贴板粘贴。
    pub terminal_paste: Vec<String>,
}

impl Default for ShortcutConfig {
    fn default() -> Self {
        Self {
            reopen_tab: vec!["ctrl-shift-t".into()],
            invert_selection: vec!["ctrl-i".into()],
            select_pattern: vec!["ctrl-g".into()],
            copy_path: vec!["ctrl-alt-c".into()],
            new_tab: vec!["ctrl-t".into()],
            next_tab: vec!["ctrl-tab".into()],
            previous_tab: vec!["ctrl-shift-tab".into()],
            close_tab: vec!["ctrl-w".into()],
            split_pane: vec!["ctrl-right".into()],
            split_down: vec!["ctrl-down".into()],
            split_left: vec!["ctrl-left".into()],
            split_up: vec!["ctrl-up".into()],
            pane_left: vec!["alt-left".into()],
            pane_right: vec!["alt-right".into()],
            pane_up: vec!["alt-up".into()],
            pane_down: vec!["alt-down".into()],
            close_current_pane: vec!["ctrl-shift-w".into()],
            open_terminal: vec!["ctrl-`".into()],
            open_preferences: vec!["ctrl-p".into()],
            move_across: vec!["f6".into()],
            copy_across: vec!["f5".into()],
            command_palette: vec!["ctrl-shift-p".into()],
            navigate_back: vec!["alt-shift-left".into(), MOUSE_BACK.into()],
            navigate_forward: vec!["alt-shift-right".into(), MOUSE_FORWARD.into()],
            edit_path: vec!["ctrl-l".into()],
            toggle_hidden: vec!["ctrl-h".into()],
            filter_directory: vec!["/".into()],
            focus_search: vec!["ctrl-f".into()],
            open_with: vec!["ctrl-enter".into()],
            zoom_in: vec!["ctrl-=".into()],
            zoom_out: vec!["ctrl--".into()],
            view_grid: vec!["alt-1".into()],
            view_list: vec!["alt-2".into()],
            select_all: vec!["ctrl-a".into()],
            copy: vec!["ctrl-c".into()],
            cut: vec!["ctrl-x".into()],
            paste: vec!["ctrl-v".into()],
            duplicate: vec!["ctrl-d".into()],
            undo: vec!["ctrl-z".into()],
            rename: vec!["f2".into()],
            trash: vec!["delete".into()],
            permanent_delete: vec!["ctrl-delete".into()],
            new_folder: Vec::new(),
            new_document: Vec::new(),
            properties: vec![DEFAULT_PROPERTIES.into()],
            quick_preview: if cfg!(target_os = "linux") {
                vec!["space".into()]
            } else {
                Vec::new()
            },
            // 与文件区的复制/粘贴同键：两者生效范围不相交（见 keymap 注册表）。
            terminal_copy: vec!["ctrl-c".into()],
            terminal_paste: vec!["ctrl-v".into()],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ShortcutConfig;
    #[test]
    fn bindings_keep_defaults_and_explicit_empty_lists() {
        let bindings: ShortcutConfig = toml::from_str("copy=['ctrl-c','f9']\nundo=[]").unwrap();
        assert_eq!(bindings.copy, ["ctrl-c", "f9"]);
        assert_eq!(bindings.undo, Vec::<String>::new());
        assert_eq!(bindings.navigate_back, ["alt-shift-left", "mouse-back"]);
        let text = toml::to_string(&bindings).unwrap();
        assert_eq!(toml::from_str::<ShortcutConfig>(&text).unwrap(), bindings);
    }
}
