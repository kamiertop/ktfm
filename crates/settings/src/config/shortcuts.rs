use serde::{Deserialize, Serialize};

pub const DEFAULT_REOPEN_TAB: &str = "ctrl-shift-t";
pub const DEFAULT_INVERT_SELECTION: &str = "ctrl-i";
pub const DEFAULT_SELECT_PATTERN: &str = "ctrl-g";
pub const DEFAULT_COPY_PATH: &str = "ctrl-alt-c";
pub const DEFAULT_FOCUS_SEARCH: &str = "ctrl-f";
pub const DEFAULT_OPEN_WITH: &str = "ctrl-enter";
pub const DEFAULT_DUPLICATE: &str = "ctrl-d";
pub const DEFAULT_UNDO: &str = "ctrl-z";
pub const DEFAULT_PERMANENT_DELETE: &str = "ctrl-delete";
#[cfg(target_os = "linux")]
pub const DEFAULT_PROPERTIES: &str = "alt-enter";
#[cfg(not(target_os = "linux"))]
pub const DEFAULT_PROPERTIES: &str = "space";
pub const DEFAULT_QUICK_PREVIEW: &str = "space";
pub const DEFAULT_NAVIGATE_BACK: &str = "alt-shift-left";
pub const DEFAULT_NAVIGATE_FORWARD: &str = "alt-shift-right";
pub const MOUSE_BACK: &str = "mouse-back";
pub const MOUSE_FORWARD: &str = "mouse-forward";

/// 兼容旧版单个键位字符串，同时支持多个独立绑定。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ShortcutBindings {
    Single(String),
    Multiple(Vec<String>),
}

impl ShortcutBindings {
    #[must_use]
    pub fn as_slice(&self) -> &[String] {
        match self {
            Self::Single(value) if value.trim().is_empty() => &[],
            Self::Single(value) => std::slice::from_ref(value),
            Self::Multiple(values) => values,
        }
    }
}

impl From<&str> for ShortcutBindings {
    fn from(value: &str) -> Self {
        Self::Single(value.to_owned())
    }
}

/// 全部可配置快捷键，使用 GPUI 的按键格式存储。
///
/// 每个字段对应 gui crate `keymap::SHORTCUTS` 注册表中的一条记录；
/// 空数组或旧版的空字符串表示未绑定。容器级 `serde(default)` 让旧配置文件缺字段时
/// 自动落到默认值。新增的可选快捷键缺失时由 GUI 按占用情况补齐。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ShortcutConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reopen_tab: Option<ShortcutBindings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invert_selection: Option<ShortcutBindings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub select_pattern: Option<ShortcutBindings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_path: Option<ShortcutBindings>,
    pub new_tab: ShortcutBindings,
    pub next_tab: ShortcutBindings,
    pub previous_tab: ShortcutBindings,
    pub close_tab: ShortcutBindings,
    pub split_pane: ShortcutBindings,
    pub split_down: ShortcutBindings,
    pub split_left: ShortcutBindings,
    pub split_up: ShortcutBindings,
    pub pane_left: ShortcutBindings,
    pub pane_right: ShortcutBindings,
    pub pane_up: ShortcutBindings,
    pub pane_down: ShortcutBindings,
    pub close_current_pane: ShortcutBindings,
    pub open_terminal: ShortcutBindings,
    pub open_preferences: ShortcutBindings,
    /// 返回当前标签页的上一条目录历史。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub navigate_back: Option<ShortcutBindings>,
    /// 前往当前标签页的下一条目录历史。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub navigate_forward: Option<ShortcutBindings>,
    /// 聚焦当前窗格的搜索框，默认 Ctrl+F。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_search: Option<ShortcutBindings>,
    /// 打开所选项目的应用选择器，默认 Ctrl+Enter。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_with: Option<ShortcutBindings>,
    pub zoom_in: ShortcutBindings,
    pub zoom_out: ShortcutBindings,
    /// 切换到网格视图，默认 Alt+1。
    pub view_grid: ShortcutBindings,
    /// 切换到列表视图，默认 Alt+2。
    pub view_list: ShortcutBindings,
    pub select_all: ShortcutBindings,
    pub copy: ShortcutBindings,
    pub cut: ShortcutBindings,
    pub paste: ShortcutBindings,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duplicate: Option<ShortcutBindings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo: Option<ShortcutBindings>,
    pub rename: ShortcutBindings,
    pub trash: ShortcutBindings,
    /// 永久删除所选项目，默认 Ctrl+Delete。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permanent_delete: Option<ShortcutBindings>,
    /// 新建文件夹，默认不绑定。
    pub new_folder: ShortcutBindings,
    /// 新建文档，默认不绑定。
    pub new_document: ShortcutBindings,
    /// 显示所选项目或当前文件夹的属性，Linux 默认 Alt+Enter。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub properties: Option<ShortcutBindings>,
    /// 快速预览所选项目，默认空格。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quick_preview: Option<ShortcutBindings>,
    /// 内嵌终端选区复制。
    pub terminal_copy: ShortcutBindings,
    /// 内嵌终端剪贴板粘贴。
    pub terminal_paste: ShortcutBindings,
}

impl Default for ShortcutConfig {
    fn default() -> Self {
        Self {
            reopen_tab: Some(DEFAULT_REOPEN_TAB.into()),
            invert_selection: Some(DEFAULT_INVERT_SELECTION.into()),
            select_pattern: Some(DEFAULT_SELECT_PATTERN.into()),
            copy_path: Some(DEFAULT_COPY_PATH.into()),
            new_tab: "ctrl-t".into(),
            next_tab: "ctrl-tab".into(),
            previous_tab: "ctrl-shift-tab".into(),
            close_tab: "ctrl-w".into(),
            split_pane: "ctrl-right".into(),
            split_down: "ctrl-down".into(),
            split_left: "ctrl-left".into(),
            split_up: "ctrl-up".into(),
            pane_left: "alt-left".into(),
            pane_right: "alt-right".into(),
            pane_up: "alt-up".into(),
            pane_down: "alt-down".into(),
            close_current_pane: "ctrl-shift-w".into(),
            open_terminal: "ctrl-`".into(),
            open_preferences: "ctrl-p".into(),
            navigate_back: Some(ShortcutBindings::Multiple(vec![
                DEFAULT_NAVIGATE_BACK.into(),
                MOUSE_BACK.into(),
            ])),
            navigate_forward: Some(ShortcutBindings::Multiple(vec![
                DEFAULT_NAVIGATE_FORWARD.into(),
                MOUSE_FORWARD.into(),
            ])),
            focus_search: Some(DEFAULT_FOCUS_SEARCH.into()),
            open_with: Some(DEFAULT_OPEN_WITH.into()),
            zoom_in: "ctrl-=".into(),
            zoom_out: "ctrl--".into(),
            view_grid: "alt-1".into(),
            view_list: "alt-2".into(),
            select_all: "ctrl-a".into(),
            copy: "ctrl-c".into(),
            cut: "ctrl-x".into(),
            paste: "ctrl-v".into(),
            duplicate: Some(DEFAULT_DUPLICATE.into()),
            undo: Some(DEFAULT_UNDO.into()),
            rename: "f2".into(),
            trash: "delete".into(),
            permanent_delete: Some(DEFAULT_PERMANENT_DELETE.into()),
            new_folder: ShortcutBindings::Multiple(Vec::new()),
            new_document: ShortcutBindings::Multiple(Vec::new()),
            properties: Some(DEFAULT_PROPERTIES.into()),
            quick_preview: cfg!(target_os = "linux").then(|| DEFAULT_QUICK_PREVIEW.into()),
            // 与文件区的复制/粘贴同键：两者生效范围不相交（见 keymap 注册表）。
            terminal_copy: "ctrl-c".into(),
            terminal_paste: "ctrl-v".into(),
        }
    }
}

impl ShortcutConfig {
    /// 整个快捷键段缺失时，由 GUI 补齐新增的导航与属性绑定。
    pub(super) fn legacy_defaults() -> Self {
        Self {
            navigate_back: None,
            navigate_forward: None,
            properties: None,
            duplicate: None,
            undo: None,
            quick_preview: None,
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ShortcutBindings, ShortcutConfig};

    #[test]
    fn navigation_accepts_legacy_strings_and_multiple_bindings() {
        let shortcuts: ShortcutConfig = toml::from_str(
            "navigate_back = 'alt-f3'\nnavigate_forward = ['alt-shift-right', 'mouse-forward']",
        )
        .unwrap();
        assert_eq!(
            shortcuts.navigate_back,
            Some(ShortcutBindings::Single("alt-f3".into()))
        );
        assert_eq!(
            shortcuts.navigate_forward.unwrap().as_slice(),
            ["alt-shift-right", "mouse-forward"]
        );
    }

    #[test]
    fn ordinary_and_optional_shortcut_lists_round_trip() {
        let source = "copy = ['ctrl-c', 'ctrl-shift-c']\nfocus_search = []\nrename = 'f2'";
        let shortcuts: ShortcutConfig = toml::from_str(source).unwrap();
        assert_eq!(shortcuts.copy.as_slice(), ["ctrl-c", "ctrl-shift-c"]);
        assert_eq!(
            shortcuts.focus_search,
            Some(ShortcutBindings::Multiple(Vec::new()))
        );
        assert_eq!(shortcuts.rename.as_slice(), ["f2"]);
        let saved = toml::to_string(&shortcuts).unwrap();
        assert_eq!(toml::from_str::<ShortcutConfig>(&saved).unwrap(), shortcuts);
    }

    #[test]
    fn omitted_search_shortcut_is_distinct_from_an_explicit_unbind() {
        let old = toml::from_str::<ShortcutConfig>("rename = 'ctrl-f'").unwrap();
        let unbound = toml::from_str::<ShortcutConfig>("focus_search = ''").unwrap();
        assert_eq!(old.focus_search, None);
        assert_eq!(
            unbound.focus_search,
            Some(ShortcutBindings::Single(String::new()))
        );
        assert_eq!(old.permanent_delete, None);
    }
}
