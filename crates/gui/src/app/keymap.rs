//! 快捷键的唯一事实来源。
//!
//! [`SHORTCUTS`] 注册表把「配置字段 ⇄ 动作 ⇄ 生效范围 ⇄ 界面文案」钉在
//! 同一行：启动加载、保存校验、重新绑定和偏好设置页全部由这张表驱动。
//! 新增可配置快捷键只需给 [`settings::config::shortcuts::ShortcutConfig`]
//! 加一个字段，再在这里加一行。
//!
//! 键盘输入统一走 GPUI 的「键绑定 → 动作 → `on_action`」管线，不再在
//! `on_key_down` 里逐键嗅探；内嵌终端的剪贴板键也一样，只是动作由
//! 终端视图自己处理（见 `ShortcutScope::Terminal`）。

use gpui_kit::{
    Action, App, KeyBinding, KeyBindingContextPredicate, Keystroke, NavigationDirection,
    OperatingSystem, Result, Unbind, actions,
};
use settings::config::AppConfig;
use settings::config::action::MouseNavigationAction;
use settings::config::shortcuts::{
    DEFAULT_COPY_PATH, DEFAULT_DUPLICATE, DEFAULT_FOCUS_SEARCH, DEFAULT_INVERT_SELECTION,
    DEFAULT_NAVIGATE_BACK, DEFAULT_NAVIGATE_FORWARD, DEFAULT_PERMANENT_DELETE, DEFAULT_PROPERTIES,
    DEFAULT_REOPEN_TAB, DEFAULT_SELECT_PATTERN, DEFAULT_UNDO, MOUSE_BACK, MOUSE_FORWARD,
    ShortcutBindings, ShortcutConfig,
};
#[cfg(target_os = "linux")]
use settings::config::shortcuts::{DEFAULT_OPEN_WITH, DEFAULT_QUICK_PREVIEW};

use super::file_operations::FileAction;

// 标签页、终端与偏好设置等应用级动作。
actions!(
    browser,
    [
        NewTab,
        NextTab,
        PreviousTab,
        CloseTab,
        ReopenTab,
        NavigateBack,
        NavigateForward,
        CancelFileClipboard,
        CancelFileName,
        NextPatternControl,
        PreviousPatternControl,
        ActivatePatternButton,
        CancelWorkspace,
        ToggleRipgrep,
        NextPathSuggestion,
        PreviousPathSuggestion,
        OpenTerminal,
        OpenPreferences,
        FocusSearch,
        CancelSearch,
        ZoomIn,
        ZoomOut,
        ViewGrid,
        ViewList,
        SplitPane,
        SplitDown,
        SplitLeft,
        SplitUp,
        PaneLeft,
        PaneRight,
        PaneUp,
        PaneDown,
        CloseCurrentPane,
        SelectFileUp,
        SelectFileDown,
        SelectFileLeft,
        SelectFileRight,
        ExtendFileSelectionUp,
        ExtendFileSelectionDown,
        ExtendFileSelectionLeft,
        ExtendFileSelectionRight,
        OpenSelectedEntry,
        SwitchTrashConfirmationButton,
        FocusTrashCancel,
        FocusTrashDelete,
    ]
);
// 内嵌终端聚焦时由终端视图处理的剪贴板动作。
actions!(browser, [TerminalCopy, TerminalPaste]);
#[cfg(target_os = "linux")]
actions!(
    browser,
    [
        OpenFileWith,
        QuickPreview,
        SelectPreviousApplication,
        SelectNextApplication,
        LaunchApplication
    ]
);

const CANCEL_CLIPBOARD_KEY: &str = "escape";
const CANCEL_CLIPBOARD_LABEL: &str = "取消剪切或复制";

#[cfg(target_os = "linux")]
fn open_with_keys() -> [KeyBinding; 3] {
    let chooser = Some("OpenWith || (OpenWith > Input)");
    [
        KeyBinding::new("up", SelectPreviousApplication, chooser),
        KeyBinding::new("down", SelectNextApplication, chooser),
        KeyBinding::new(
            "enter",
            LaunchApplication,
            Some("OpenWith > (Input || OpenWithApplication)"),
        ),
    ]
}

fn pattern_keys() -> [KeyBinding; 4] {
    let dialog = Some("PatternDialog || (PatternDialog > Input) || PatternButtons");
    [
        KeyBinding::new("tab", NextPatternControl, dialog),
        KeyBinding::new("shift-tab", PreviousPatternControl, dialog),
        KeyBinding::new("enter", ActivatePatternButton, Some("PatternButtons")),
        KeyBinding::new("space", ActivatePatternButton, Some("PatternButtons")),
    ]
}

fn trash_confirmation_keys() -> [KeyBinding; 4] {
    let dialog = Some("TrashConfirmation > Dialog");
    [
        KeyBinding::new("tab", SwitchTrashConfirmationButton, dialog),
        KeyBinding::new("shift-tab", SwitchTrashConfirmationButton, dialog),
        KeyBinding::new("left", FocusTrashCancel, dialog),
        KeyBinding::new("right", FocusTrashDelete, dialog),
    ]
}

pub(super) fn bind_fixed_keys(cx: &mut App) {
    let file_selection = Some("FileManager && !EmbeddedTerminal && !Input && !OpenWith");
    cx.bind_keys([
        KeyBinding::new(
            CANCEL_CLIPBOARD_KEY,
            CancelFileClipboard,
            Some(
                "(PendingFileCut || (PendingFileCopy && !SearchingDirectory)) && !Input && !EmbeddedTerminal && !FileNameEditor",
            ),
        ),
        KeyBinding::new("escape", CancelWorkspace, Some("WorkspaceDialog")),
        KeyBinding::new("escape", CancelFileName, Some("FileNameEditor")),
        KeyBinding::new("escape", CancelSearch, Some("SearchField > Input")),
        KeyBinding::new(
            "escape",
            CancelSearch,
            Some(
                "SearchingDirectory && !PendingFileCut && !EmbeddedTerminal && !FileNameEditor",
            ),
        ),
        KeyBinding::new("tab", ToggleRipgrep, Some("SearchField > Input")),
        KeyBinding::new("down", NextPathSuggestion, Some("SearchField > Input")),
        KeyBinding::new("up", PreviousPathSuggestion, Some("SearchField > Input")),
        KeyBinding::new("up", SelectFileUp, file_selection),
        KeyBinding::new("down", SelectFileDown, file_selection),
        KeyBinding::new("left", SelectFileLeft, file_selection),
        KeyBinding::new("right", SelectFileRight, file_selection),
        KeyBinding::new("shift-up", ExtendFileSelectionUp, file_selection),
        KeyBinding::new("shift-down", ExtendFileSelectionDown, file_selection),
        KeyBinding::new("shift-left", ExtendFileSelectionLeft, file_selection),
        KeyBinding::new("shift-right", ExtendFileSelectionRight, file_selection),
        KeyBinding::new("enter", OpenSelectedEntry, file_selection),
    ]);
    cx.bind_keys(pattern_keys());
    cx.bind_keys(trash_confirmation_keys());
    #[cfg(target_os = "linux")]
    cx.bind_keys(open_with_keys());
}

/// 快捷键的生效范围，决定绑定的按键上下文与冲突判定。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum ShortcutScope {
    /// 文件区持有焦点时生效；内嵌终端聚焦时不拦截终端自身的按键。
    FileArea,
    /// 文件管理器内任意焦点生效（含内嵌终端），用于开关内嵌终端。
    Everywhere,
    /// 仅内嵌终端聚焦时生效，由终端视图处理。
    Terminal,
}

impl ShortcutScope {
    /// 绑定使用的按键上下文断言。
    fn context(self) -> &'static str {
        match self {
            Self::FileArea => "FileManager && !EmbeddedTerminal && !OpenWith",
            Self::Everywhere => "FileManager",
            Self::Terminal => "EmbeddedTerminal",
        }
    }

    /// 两个范围的生效上下文是否相交，用于重复按键的冲突判定。
    fn overlaps(self, other: Self) -> bool {
        !matches!(
            (self, other),
            (Self::FileArea, Self::Terminal) | (Self::Terminal, Self::FileArea)
        )
    }
}

/// 快捷键在偏好设置页所属的功能分组。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum ShortcutGroup {
    Tabs,
    Navigation,
    Files,
    View,
    Terminal,
    App,
}

impl ShortcutGroup {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Tabs => "标签页与分栏",
            Self::Navigation => "导航",
            Self::Files => "文件操作",
            Self::View => "视图",
            Self::Terminal => "终端",
            Self::App => "应用",
        }
    }
}

/// 一条可配置快捷键的全部信息。
pub(super) struct ShortcutEntry {
    /// 动作构造器：绑定与解绑各需要一个新实例。
    pub(super) action: fn() -> Box<dyn Action>,
    /// 从配置读取绑定，空列表或空串表示未绑定。
    pub(super) get: fn(&ShortcutConfig) -> &[String],
    /// 写入偏好设置草稿。
    pub(super) set: fn(&mut ShortcutConfig, Vec<String>),
    /// 偏好设置页展示的名称。
    pub(super) label: &'static str,
    /// 偏好设置页的分组。
    pub(super) group: ShortcutGroup,
    pub(super) scope: ShortcutScope,
}

macro_rules! shortcut_entries {
    (@get $config:ident, $field:ident) => { $config.$field.as_slice() };
    (@get $config:ident, $field:ident, optional) => {
        $config.$field.as_ref().map_or(&[], ShortcutBindings::as_slice)
    };
    (@set $config:ident, $field:ident, $values:ident) => {
        $config.$field = ShortcutBindings::Multiple($values)
    };
    (@set $config:ident, $field:ident, $values:ident, optional) => {
        $config.$field = Some(ShortcutBindings::Multiple($values))
    };
    ($($(#[$meta:meta])* ($action:expr, $field:ident, $group:expr, $label:literal, $scope:expr $(, $kind:ident)?)),* $(,)?) => {
        /// 全部可配置快捷键，顺序即偏好设置页的展示顺序（按分组排列）。
        pub(super) const SHORTCUTS: &[ShortcutEntry] = &[
            $(
                $(#[$meta])*
                ShortcutEntry {
                    action: || Box::new($action),
                    get: |config| shortcut_entries!(@get config, $field $(, $kind)?),
                    set: |config, value| shortcut_entries!(@set config, $field, value $(, $kind)?),
                    label: $label,
                    group: $group,
                    scope: $scope,
                }
            ),*
        ];
    };
}

shortcut_entries! {
    // 标签页与分栏
    (NewTab, new_tab, ShortcutGroup::Tabs, "新建标签页", ShortcutScope::FileArea),
    (NextTab, next_tab, ShortcutGroup::Tabs, "下一个标签页", ShortcutScope::FileArea),
    (PreviousTab, previous_tab, ShortcutGroup::Tabs, "上一个标签页", ShortcutScope::FileArea),
    (ReopenTab, reopen_tab, ShortcutGroup::Tabs, "恢复关闭的标签页", ShortcutScope::FileArea, optional),
    (CloseTab, close_tab, ShortcutGroup::Tabs, "关闭标签页", ShortcutScope::FileArea),
    (SplitPane, split_pane, ShortcutGroup::Tabs, "向右分栏", ShortcutScope::FileArea),
    (SplitDown, split_down, ShortcutGroup::Tabs, "向下分栏", ShortcutScope::FileArea),
    (SplitLeft, split_left, ShortcutGroup::Tabs, "向左分栏", ShortcutScope::FileArea),
    (SplitUp, split_up, ShortcutGroup::Tabs, "向上分栏", ShortcutScope::FileArea),
    (PaneLeft, pane_left, ShortcutGroup::Tabs, "向左切换活动栏", ShortcutScope::FileArea),
    (PaneRight, pane_right, ShortcutGroup::Tabs, "向右切换活动栏", ShortcutScope::FileArea),
    (PaneUp, pane_up, ShortcutGroup::Tabs, "向上切换活动栏", ShortcutScope::FileArea),
    (PaneDown, pane_down, ShortcutGroup::Tabs, "向下切换活动栏", ShortcutScope::FileArea),
    (CloseCurrentPane, close_current_pane, ShortcutGroup::Tabs, "关闭当前窗格", ShortcutScope::FileArea),
    // 导航
    (NavigateBack, navigate_back, ShortcutGroup::Navigation, "后退", ShortcutScope::FileArea, optional),
    (NavigateForward, navigate_forward, ShortcutGroup::Navigation, "前进", ShortcutScope::FileArea, optional),
    // 文件操作
    (FocusSearch, focus_search, ShortcutGroup::Files, "搜索文件", ShortcutScope::FileArea, optional),
    #[cfg(target_os = "linux")]
    (OpenFileWith, open_with, ShortcutGroup::Files, "打开方式", ShortcutScope::FileArea, optional),
    #[cfg(target_os = "linux")]
    (QuickPreview, quick_preview, ShortcutGroup::Files, "文件预览 / 文件夹属性", ShortcutScope::FileArea, optional),
    (FileAction::InvertSelection, invert_selection, ShortcutGroup::Files, "反选", ShortcutScope::FileArea, optional),
    (FileAction::SelectPattern, select_pattern, ShortcutGroup::Files, "按通配符选择", ShortcutScope::FileArea, optional),
    (FileAction::CopyPath, copy_path, ShortcutGroup::Files, "复制绝对路径", ShortcutScope::FileArea, optional),
    (FileAction::SelectAll, select_all, ShortcutGroup::Files, "全选", ShortcutScope::FileArea),
    (FileAction::Duplicate, duplicate, ShortcutGroup::Files, "创建副本", ShortcutScope::FileArea, optional),
    (FileAction::Copy, copy, ShortcutGroup::Files, "复制", ShortcutScope::FileArea),
    (FileAction::Cut, cut, ShortcutGroup::Files, "剪切", ShortcutScope::FileArea),
    (FileAction::Paste, paste, ShortcutGroup::Files, "粘贴", ShortcutScope::FileArea),
    (FileAction::Undo, undo, ShortcutGroup::Files, "撤销文件操作", ShortcutScope::FileArea, optional),
    (FileAction::Rename, rename, ShortcutGroup::Files, "重命名", ShortcutScope::FileArea),
    (FileAction::Trash, trash, ShortcutGroup::Files, "移到回收站", ShortcutScope::FileArea),
    (FileAction::DeletePermanently, permanent_delete, ShortcutGroup::Files, "永久删除", ShortcutScope::FileArea, optional),
    (FileAction::NewFolder, new_folder, ShortcutGroup::Files, "新建文件夹", ShortcutScope::FileArea),
    (FileAction::NewDocument, new_document, ShortcutGroup::Files, "新建文档", ShortcutScope::FileArea),
    (FileAction::Properties, properties, ShortcutGroup::Files, "属性", ShortcutScope::FileArea, optional),
    // 视图
    (ZoomIn, zoom_in, ShortcutGroup::View, "放大文件视图", ShortcutScope::FileArea),
    (ZoomOut, zoom_out, ShortcutGroup::View, "缩小文件视图", ShortcutScope::FileArea),
    (ViewGrid, view_grid, ShortcutGroup::View, "切换到网格视图", ShortcutScope::FileArea),
    (ViewList, view_list, ShortcutGroup::View, "切换到列表视图", ShortcutScope::FileArea),
    // 终端
    (OpenTerminal, open_terminal, ShortcutGroup::Terminal, "打开终端", ShortcutScope::Everywhere),
    (TerminalCopy, terminal_copy, ShortcutGroup::Terminal, "内置终端复制", ShortcutScope::Terminal),
    (TerminalPaste, terminal_paste, ShortcutGroup::Terminal, "内置终端粘贴", ShortcutScope::Terminal),
    // 应用
    (OpenPreferences, open_preferences, ShortcutGroup::App, "偏好设置", ShortcutScope::FileArea),
}

/// 将旧版导航设置合并为独立绑定，保留用户明确配置的数组。
pub(super) fn resolve_config_shortcuts(config: &mut AppConfig) {
    let shortcuts = &mut config.shortcuts;
    let mouse_enabled = config.actions.mouse_navigation == MouseNavigationAction::History;
    for direction in [NavigationDirection::Back, NavigationDirection::Forward] {
        let (bindings, default, label) = match direction {
            NavigationDirection::Back => (&shortcuts.navigate_back, DEFAULT_NAVIGATE_BACK, "后退"),
            NavigationDirection::Forward => (
                &shortcuts.navigate_forward,
                DEFAULT_NAVIGATE_FORWARD,
                "前进",
            ),
        };
        let keyboard = match bindings {
            Some(ShortcutBindings::Multiple(_)) => continue,
            Some(ShortcutBindings::Single(value)) => value.clone(),
            None => available_default(shortcuts, default, label),
        };
        let mut values = Vec::new();
        if !keyboard.trim().is_empty() {
            values.push(keyboard);
        }
        if mouse_enabled {
            let mouse = available_default(shortcuts, mouse_binding(direction), label);
            if !mouse.is_empty() {
                values.push(mouse);
            }
        }
        let bindings = match direction {
            NavigationDirection::Back => &mut shortcuts.navigate_back,
            NavigationDirection::Forward => &mut shortcuts.navigate_forward,
        };
        *bindings = Some(ShortcutBindings::Multiple(values));
    }
    resolve_optional_shortcuts(shortcuts);
}

/// 旧配置缺少新增快捷键时，仅在默认键空闲时补上。
fn resolve_optional_shortcuts(shortcuts: &mut ShortcutConfig) {
    #[cfg(target_os = "linux")]
    if shortcuts.quick_preview.is_none() {
        // 旧版空格用于属性。迁移时保留同一动作的其他键位。
        if let Some(properties) = &shortcuts.properties
            && properties
                .as_slice()
                .iter()
                .any(|key| key.trim().eq_ignore_ascii_case(DEFAULT_QUICK_PREVIEW))
        {
            let remaining: Vec<_> = properties
                .as_slice()
                .iter()
                .filter(|key| !key.trim().eq_ignore_ascii_case(DEFAULT_QUICK_PREVIEW))
                .cloned()
                .collect();
            shortcuts.properties =
                (!remaining.is_empty()).then_some(ShortcutBindings::Multiple(remaining));
        }
        let key = available_default(shortcuts, DEFAULT_QUICK_PREVIEW, "文件预览 / 文件夹属性");
        shortcuts.quick_preview = Some(ShortcutBindings::Multiple(
            (!key.is_empty()).then_some(key).into_iter().collect(),
        ));
    }
    if shortcuts.reopen_tab.is_none() {
        shortcuts.reopen_tab = Some(ShortcutBindings::Single(available_default(
            shortcuts,
            DEFAULT_REOPEN_TAB,
            "恢复关闭的标签页",
        )));
    }
    if shortcuts.invert_selection.is_none() {
        shortcuts.invert_selection = Some(ShortcutBindings::Single(available_default(
            shortcuts,
            DEFAULT_INVERT_SELECTION,
            "反选",
        )));
    }
    if shortcuts.select_pattern.is_none() {
        shortcuts.select_pattern = Some(ShortcutBindings::Single(available_default(
            shortcuts,
            DEFAULT_SELECT_PATTERN,
            "按通配符选择",
        )));
    }
    if shortcuts.copy_path.is_none() {
        shortcuts.copy_path = Some(ShortcutBindings::Single(available_default(
            shortcuts,
            DEFAULT_COPY_PATH,
            "复制绝对路径",
        )));
    }
    if shortcuts.focus_search.is_none() {
        shortcuts.focus_search = Some(ShortcutBindings::Single(available_default(
            shortcuts,
            DEFAULT_FOCUS_SEARCH,
            "搜索文件",
        )));
    }
    #[cfg(target_os = "linux")]
    if shortcuts.open_with.is_none() {
        shortcuts.open_with = Some(ShortcutBindings::Single(available_default(
            shortcuts,
            DEFAULT_OPEN_WITH,
            "打开方式",
        )));
    }
    if shortcuts.duplicate.is_none() {
        shortcuts.duplicate = Some(ShortcutBindings::Single(available_default(
            shortcuts,
            DEFAULT_DUPLICATE,
            "创建副本",
        )));
    }
    if shortcuts.undo.is_none() {
        shortcuts.undo = Some(ShortcutBindings::Single(available_default(
            shortcuts,
            DEFAULT_UNDO,
            "撤销文件操作",
        )));
    }
    if shortcuts.permanent_delete.is_none() {
        shortcuts.permanent_delete = Some(ShortcutBindings::Single(available_default(
            shortcuts,
            DEFAULT_PERMANENT_DELETE,
            "永久删除",
        )));
    }
    // 旧版默认写空串，新版主动清除绑定会保存为空数组。
    if shortcuts.properties.is_none()
        || matches!(&shortcuts.properties, Some(ShortcutBindings::Single(value)) if value.trim().is_empty())
    {
        let key = available_default(shortcuts, DEFAULT_PROPERTIES, "属性");
        let bindings = if key.is_empty() {
            Vec::new()
        } else {
            vec![key]
        };
        shortcuts.properties = Some(ShortcutBindings::Multiple(bindings));
    }
}

fn available_default(shortcuts: &ShortcutConfig, binding: &str, label: &str) -> String {
    let default_key = parse_binding(binding, label).ok();
    let occupied = SHORTCUTS.iter().any(|entry| {
        entry.scope.overlaps(ShortcutScope::FileArea)
            && (entry.get)(shortcuts).iter().any(|value| {
                parse_binding(value, entry.label)
                    .is_ok_and(|key| Some(&key) == default_key.as_ref())
            })
    });
    if occupied {
        String::new()
    } else {
        binding.into()
    }
}

pub(super) fn mouse_binding(direction: NavigationDirection) -> &'static str {
    match direction {
        NavigationDirection::Back => MOUSE_BACK,
        NavigationDirection::Forward => MOUSE_FORWARD,
    }
}

fn mouse_button(value: &str) -> Option<NavigationDirection> {
    let value = value.trim();
    if value.eq_ignore_ascii_case(MOUSE_BACK) {
        Some(NavigationDirection::Back)
    } else if value.eq_ignore_ascii_case(MOUSE_FORWARD) {
        Some(NavigationDirection::Forward)
    } else {
        None
    }
}

pub(super) fn mouse_binding_label(value: &str) -> Option<&'static str> {
    match mouse_button(value)? {
        NavigationDirection::Back => Some("鼠标后退键"),
        NavigationDirection::Forward => Some("鼠标前进键"),
    }
}

pub(super) fn shortcut_tooltip(label: &str, bindings: &[String]) -> String {
    let keys = bindings
        .iter()
        .map(String::as_str)
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .collect::<Vec<_>>()
        .join(" / ");
    if keys.is_empty() {
        label.to_owned()
    } else {
        format!("{label} ({keys})")
    }
}

/// 从当前配置解析侧键绑定，允许交换或清除任意一个键。
pub(super) fn mouse_history_direction(
    shortcuts: &ShortcutConfig,
    button: NavigationDirection,
) -> Option<NavigationDirection> {
    [
        (&shortcuts.navigate_back, NavigationDirection::Back),
        (&shortcuts.navigate_forward, NavigationDirection::Forward),
    ]
    .into_iter()
    .find_map(|(bindings, direction)| {
        bindings
            .as_ref()?
            .as_slice()
            .iter()
            .any(|value| mouse_button(value) == Some(button))
            .then_some(direction)
    })
}

#[derive(PartialEq, Eq)]
enum BindingInput {
    Keyboard(Keystroke),
    Mouse(NavigationDirection),
}

fn parse_binding(value: &str, label: &str) -> Result<BindingInput, String> {
    mouse_button(value).map_or_else(
        || parse_shortcut(value, label).map(BindingInput::Keyboard),
        |button| Ok(BindingInput::Mouse(button)),
    )
}

/// 校验整份快捷键配置：逐条解析非空按键，并检查生效范围相交的重复。
pub(super) fn validate(shortcuts: &ShortcutConfig) -> Result<(), String> {
    let mut parsed = vec![(
        ShortcutScope::FileArea,
        parse_binding(CANCEL_CLIPBOARD_KEY, CANCEL_CLIPBOARD_LABEL)?,
        CANCEL_CLIPBOARD_LABEL,
    )];
    for entry in SHORTCUTS {
        for value in (entry.get)(shortcuts)
            .iter()
            .filter(|value| !value.trim().is_empty())
        {
            let key = parse_binding(value, entry.label)?;
            if matches!(key, BindingInput::Mouse(_)) && entry.group != ShortcutGroup::Navigation {
                return Err(format!("“{}”不支持鼠标侧键", entry.label));
            }
            if let Some((_, _, label)) = parsed
                .iter()
                .find(|(scope, other, _)| scope.overlaps(entry.scope) && other == &key)
            {
                if *label == entry.label {
                    return Err(format!("“{label}”已绑定这个按键"));
                }
                return Err(format!("“{label}”和“{}”不能使用相同的快捷键", entry.label));
            }
            parsed.push((entry.scope, key, entry.label));
        }
    }
    Ok(())
}

/// 把一份快捷键配置安装为全局键绑定。整体校验通过后才安装，
/// 任一按键无效即报错且不改动现有绑定。
pub(super) fn bind_all(shortcuts: &ShortcutConfig, cx: &mut App) -> Result<(), String> {
    validate(shortcuts)?;
    let app = &*cx;
    let bindings = SHORTCUTS
        .iter()
        .flat_map(|entry| {
            (entry.get)(shortcuts)
                .iter()
                .filter_map(move |value| load_binding(value, (entry.action)(), entry.scope, app))
        })
        .collect::<Vec<_>>();
    cx.bind_keys(bindings);
    Ok(())
}

/// 解除一份快捷键配置对应的绑定。重新绑定前先移除旧按键，
/// 否则同一动作会同时挂着新旧两个键。
pub(super) fn unbind_all(shortcuts: &ShortcutConfig, cx: &mut App) {
    // 旧配置在加载或保存时已通过校验，这里的解析失败静默跳过即可。
    let app = &*cx;
    let unbind = SHORTCUTS
        .iter()
        .flat_map(|entry| {
            let action = (entry.action)().name();
            (entry.get)(shortcuts).iter().filter_map(move |value| {
                load_binding(value, Box::new(Unbind(action.into())), entry.scope, app)
            })
        })
        .collect::<Vec<_>>();
    cx.bind_keys(unbind);
}

/// 构造一条键绑定；上下文断言与按键格式都是静态字符串和已校验值，
/// 解析失败返回 None 由调用方决定如何处理。
fn load_binding(
    value: &str,
    action: Box<dyn Action>,
    scope: ShortcutScope,
    cx: &App,
) -> Option<KeyBinding> {
    if value.trim().is_empty() || mouse_button(value).is_some() {
        return None;
    }
    let context = KeyBindingContextPredicate::parse(scope.context()).ok()?;
    KeyBinding::load(value, action, Some(context.into()), false, None, cx).ok()
}

pub(super) fn shortcut_os() -> OperatingSystem {
    if cfg!(target_os = "macos") {
        OperatingSystem::Mac
    } else if cfg!(target_os = "windows") {
        OperatingSystem::Windows
    } else if cfg!(target_os = "freebsd") {
        OperatingSystem::FreeBsd
    } else {
        OperatingSystem::Linux
    }
}

/// 解析单个快捷键。拒绝多键序列与裸字符键（会干扰文本输入），
/// 允许无修饰的功能键（F2、Delete 等）。空串由调用方过滤。
pub(super) fn parse_shortcut(value: &str, label: &str) -> Result<Keystroke, String> {
    let value = value.trim();
    let key = Keystroke::parse_with_os(value, shortcut_os())
        .map_err(|error| format!("{label}的快捷键无效：{error}"))?;
    let modifier = key.modifiers.control || key.modifiers.alt || key.modifiers.platform;
    // 无修饰时只接受功能键：字符键名不会只有一个字符（"f2"、"delete"）。
    let bare_typing_key = key.key.chars().count() == 1;
    if value.split_whitespace().count() != 1
        || key.key.is_empty()
        || key.key_char.is_some()
        || (!modifier && bare_typing_key)
    {
        return Err(format!(
            "{label}需要 Ctrl、Alt 或 Super 组合键，或 F2、Delete 这类功能键"
        ));
    }
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::{ShortcutConfig, parse_shortcut, resolve_optional_shortcuts, validate};
    #[test]
    fn new_commands_respect_occupied_shortcuts() {
        let mut config = ShortcutConfig {
            new_tab: "ctrl-shift-t".into(),
            copy: "ctrl-alt-c".into(),
            select_all: "ctrl-i".into(),
            focus_search: Some("ctrl-g".into()),
            reopen_tab: None,
            copy_path: None,
            invert_selection: None,
            select_pattern: None,
            ..Default::default()
        };
        resolve_optional_shortcuts(&mut config);
        validate(&config).unwrap();
        for binding in [
            config.reopen_tab,
            config.copy_path,
            config.invert_selection,
            config.select_pattern,
        ] {
            assert_eq!(binding, Some("".into()));
        }
    }

    #[test]
    fn history_defaults_keep_mouse_when_a_keyboard_default_is_occupied() {
        use super::{
            AppConfig, DEFAULT_NAVIGATE_BACK, DEFAULT_NAVIGATE_FORWARD, MOUSE_BACK, MOUSE_FORWARD,
            ShortcutBindings, resolve_config_shortcuts,
        };

        let mut config = AppConfig {
            shortcuts: ShortcutConfig {
                navigate_back: None,
                navigate_forward: None,
                rename: DEFAULT_NAVIGATE_BACK.into(),
                ..ShortcutConfig::default()
            },
            ..AppConfig::default()
        };
        resolve_config_shortcuts(&mut config);
        assert_eq!(
            config.shortcuts.navigate_back.unwrap().as_slice(),
            [MOUSE_BACK]
        );
        assert_eq!(
            config.shortcuts.navigate_forward.unwrap().as_slice(),
            [DEFAULT_NAVIGATE_FORWARD, MOUSE_FORWARD]
        );

        config.shortcuts.navigate_back = Some(ShortcutBindings::Multiple(Vec::new()));
        config.shortcuts.navigate_forward = Some(ShortcutBindings::Single("alt-f3".into()));
        resolve_config_shortcuts(&mut config);
        assert!(validate(&config.shortcuts).is_ok());
        let unbound: &[String] = &[];
        assert_eq!(config.shortcuts.navigate_back.unwrap().as_slice(), unbound);
        assert_eq!(
            config.shortcuts.navigate_forward.unwrap().as_slice(),
            ["alt-f3", MOUSE_FORWARD]
        );
    }

    #[test]
    fn mouse_history_bindings_can_be_removed_or_reassigned_and_reject_conflicts() {
        use super::{
            AppConfig, MOUSE_BACK, MouseNavigationAction, NavigationDirection, ShortcutBindings,
            mouse_history_direction, resolve_config_shortcuts,
        };

        let mut config = AppConfig::default();
        config.actions.mouse_navigation = MouseNavigationAction::None;
        config.shortcuts.navigate_back = Some(ShortcutBindings::Single("alt-f3".into()));
        config.shortcuts.navigate_forward = None;
        resolve_config_shortcuts(&mut config);
        let shortcuts = &mut config.shortcuts;
        assert_eq!(
            mouse_history_direction(shortcuts, NavigationDirection::Back),
            None
        );
        assert_eq!(
            mouse_history_direction(shortcuts, NavigationDirection::Forward),
            None
        );
        assert!(validate(shortcuts).is_ok());

        shortcuts.navigate_forward = Some(ShortcutBindings::Multiple(vec![
            "alt-f4".into(),
            MOUSE_BACK.into(),
        ]));
        assert_eq!(
            mouse_history_direction(shortcuts, NavigationDirection::Back),
            Some(NavigationDirection::Forward)
        );
        assert!(validate(shortcuts).is_ok());
        shortcuts.navigate_back = Some(ShortcutBindings::Multiple(vec![MOUSE_BACK.into()]));
        assert!(validate(shortcuts).is_err());
    }

    #[test]
    fn old_configs_get_permanent_delete_on_ctrl_delete_when_available() {
        use super::{FileAction, SHORTCUTS, ShortcutScope};
        use gpui_kit::Action as _;

        let entry = SHORTCUTS
            .iter()
            .find(|entry| (entry.action)().name() == FileAction::DeletePermanently.name())
            .unwrap();
        let mut shortcuts = ShortcutConfig {
            permanent_delete: None,
            ..ShortcutConfig::default()
        };
        resolve_optional_shortcuts(&mut shortcuts);
        assert_eq!((entry.get)(&shortcuts), ["ctrl-delete"]);
        assert_eq!(entry.scope, ShortcutScope::FileArea);
        assert!(validate(&shortcuts).is_ok());

        let mut occupied = ShortcutConfig {
            permanent_delete: None,
            rename: "ctrl-delete".into(),
            ..ShortcutConfig::default()
        };
        resolve_optional_shortcuts(&mut occupied);
        let unbound: &[String] = &[];
        assert_eq!((entry.get)(&occupied), unbound);
        assert!(validate(&occupied).is_ok());
    }

    #[test]
    fn duplicate_respects_legacy_shortcuts() {
        let mut shortcuts = ShortcutConfig {
            duplicate: None,
            rename: "ctrl-d".into(),
            ..ShortcutConfig::default()
        };
        resolve_optional_shortcuts(&mut shortcuts);
        assert_eq!(shortcuts.duplicate, Some("".into()));
        assert!(validate(&shortcuts).is_ok());
        shortcuts.rename = "f2".into();
        shortcuts.duplicate = None;
        resolve_optional_shortcuts(&mut shortcuts);
        assert_eq!(shortcuts.duplicate, Some("ctrl-d".into()));
    }

    #[test]
    fn undo_default_preserves_existing_and_explicitly_cleared_bindings() {
        let mut shortcuts = ShortcutConfig {
            rename: "ctrl-z".into(),
            undo: None,
            ..ShortcutConfig::default()
        };
        resolve_optional_shortcuts(&mut shortcuts);
        assert_eq!(shortcuts.undo, Some("".into()));
        assert!(validate(&shortcuts).is_ok());

        shortcuts.rename = "f2".into();
        resolve_optional_shortcuts(&mut shortcuts);
        assert_eq!(shortcuts.undo, Some("".into()));

        shortcuts.undo = None;
        resolve_optional_shortcuts(&mut shortcuts);
        assert_eq!(shortcuts.undo, Some("ctrl-z".into()));
        assert!(validate(&shortcuts).is_ok());
    }

    #[test]
    fn missing_search_shortcut_respects_existing_bindings_and_explicit_unbind() {
        let mut occupied = ShortcutConfig {
            focus_search: None,
            rename: "  CTRL-f  ".into(),
            ..ShortcutConfig::default()
        };
        resolve_optional_shortcuts(&mut occupied);
        assert_eq!(occupied.focus_search, Some("".into()));
        assert_eq!(occupied.rename.as_slice(), ["  CTRL-f  "]);
        assert!(validate(&occupied).is_ok());

        let mut free = ShortcutConfig {
            focus_search: None,
            ..ShortcutConfig::default()
        };
        resolve_optional_shortcuts(&mut free);
        assert_eq!(free.focus_search, Some("ctrl-f".into()));

        free.focus_search = Some("".into());
        resolve_optional_shortcuts(&mut free);
        assert_eq!(free.focus_search, Some("".into()));
    }

    #[test]
    fn default_shortcuts_are_valid() {
        validate(&ShortcutConfig::default()).expect("默认键位必须能整体通过校验");
    }

    #[test]
    fn properties_default_respects_existing_bindings() {
        use super::{DEFAULT_PROPERTIES, ShortcutBindings};

        for properties in [None, Some("".into())] {
            let mut shortcuts = ShortcutConfig {
                properties,
                ..ShortcutConfig::default()
            };
            resolve_optional_shortcuts(&mut shortcuts);
            assert_eq!(
                shortcuts.properties.unwrap().as_slice(),
                [DEFAULT_PROPERTIES]
            );
        }

        let mut occupied = ShortcutConfig {
            properties: None,
            rename: DEFAULT_PROPERTIES.into(),
            ..ShortcutConfig::default()
        };
        resolve_optional_shortcuts(&mut occupied);
        assert_eq!(
            occupied.properties,
            Some(ShortcutBindings::Multiple(Vec::new()))
        );
        assert!(validate(&occupied).is_ok());
        occupied.rename = "f2".into();
        resolve_optional_shortcuts(&mut occupied);
        assert_eq!(
            occupied.properties,
            Some(ShortcutBindings::Multiple(Vec::new()))
        );

        occupied.properties = Some("f4".into());
        resolve_optional_shortcuts(&mut occupied);
        assert_eq!(occupied.properties.unwrap().as_slice(), ["f4"]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn preview_migration_moves_space_from_properties_once() {
        use super::ShortcutBindings;

        let mut shortcuts = ShortcutConfig {
            quick_preview: None,
            properties: Some("space".into()),
            ..ShortcutConfig::default()
        };
        resolve_optional_shortcuts(&mut shortcuts);
        assert_eq!(
            shortcuts.quick_preview,
            Some(ShortcutBindings::Multiple(vec!["space".into()]))
        );
        assert_eq!(
            shortcuts.properties,
            Some(ShortcutBindings::Multiple(vec!["alt-enter".into()]))
        );
        assert!(validate(&shortcuts).is_ok());

        shortcuts.quick_preview = None;
        shortcuts.properties = Some(ShortcutBindings::Multiple(vec![
            "space".into(),
            "ctrl-i".into(),
        ]));
        resolve_optional_shortcuts(&mut shortcuts);
        assert_eq!(
            shortcuts.properties,
            Some(ShortcutBindings::Multiple(vec!["ctrl-i".into()]))
        );

        shortcuts.quick_preview = Some(ShortcutBindings::Multiple(Vec::new()));
        shortcuts.properties = Some("space".into());
        resolve_optional_shortcuts(&mut shortcuts);
        assert_eq!(shortcuts.properties, Some("space".into()));
        assert!(validate(&shortcuts).is_ok());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn missing_open_with_shortcut_respects_existing_bindings_and_explicit_unbind() {
        let mut shortcuts = ShortcutConfig {
            open_with: None,
            ..ShortcutConfig::default()
        };
        resolve_optional_shortcuts(&mut shortcuts);
        assert_eq!(shortcuts.open_with, Some("ctrl-enter".into()));

        shortcuts.open_with = None;
        shortcuts.rename = "ctrl-enter".into();
        resolve_optional_shortcuts(&mut shortcuts);
        assert_eq!(shortcuts.open_with, Some("".into()));
        assert!(validate(&shortcuts).is_ok());

        shortcuts.rename = "f2".into();
        resolve_optional_shortcuts(&mut shortcuts);
        assert_eq!(shortcuts.open_with, Some("".into()));
    }

    #[test]
    fn pattern_buttons_capture_activation_only_when_focused() {
        use super::{ActivatePatternButton, OpenSelectedEntry, pattern_keys};
        use gpui_kit::{Action as _, KeyBinding, KeyContext, Keymap};
        let mut keys = Keymap::new(vec![KeyBinding::new(
            "enter",
            OpenSelectedEntry,
            Some("FileManager"),
        )]);
        keys.add_bindings(pattern_keys());
        let buttons = [
            "FileManager",
            "FileNameEditor PatternDialog",
            "PatternButtons",
        ]
        .map(|name| KeyContext::parse(name).unwrap());
        for key in ["enter", "space"] {
            let key = parse_shortcut(key, "测试").unwrap();
            assert_eq!(
                keys.bindings_for_input(&[key], &buttons).0[0]
                    .action()
                    .name(),
                ActivatePatternButton.name()
            );
        }
        assert!(
            keys.bindings_for_input(&[parse_shortcut("space", "测试").unwrap()], &buttons[..2])
                .0
                .is_empty()
        );
    }

    #[test]
    fn pattern_tab_navigation_stays_local_to_the_dialog() {
        use super::{NextPatternControl, PreviousPatternControl, pattern_keys};
        use gpui_kit::{Action as _, KeyContext, Keymap};
        let keys = Keymap::new(pattern_keys().into());
        for (key, expected) in [
            ("tab", NextPatternControl.name()),
            ("shift-tab", PreviousPatternControl.name()),
        ] {
            let key = parse_shortcut(key, "测试").unwrap();
            let action = |names: &[&str]| {
                let context = names
                    .iter()
                    .map(|name| KeyContext::parse(name).unwrap())
                    .collect::<Vec<_>>();
                keys.bindings_for_input(std::slice::from_ref(&key), &context)
                    .0
                    .first()
                    .map(|binding| binding.action().name())
            };
            assert_eq!(
                action(&["FileManager", "FileNameEditor PatternDialog", "Input"]),
                Some(expected)
            );
            assert_eq!(
                action(&["FileManager", "FileNameEditor PatternDialog"]),
                Some(expected)
            );
            assert_eq!(action(&["FileManager", "FileNameEditor", "Input"]), None);
            assert_eq!(action(&["FileManager", "SearchField", "Input"]), None);
        }
    }

    #[test]
    fn trash_confirmation_arrows_only_override_file_navigation_in_the_dialog() {
        use super::{
            FocusTrashCancel, FocusTrashDelete, SelectFileLeft, SelectFileRight,
            SwitchTrashConfirmationButton, trash_confirmation_keys,
        };
        use gpui_kit::{Action as _, KeyBinding, KeyContext, Keymap};

        let mut keys = Keymap::new(vec![
            KeyBinding::new("left", SelectFileLeft, Some("FileManager")),
            KeyBinding::new("right", SelectFileRight, Some("FileManager")),
        ]);
        keys.add_bindings(trash_confirmation_keys());
        let context = ["FileManager", "TrashConfirmation", "Dialog"]
            .map(|name| KeyContext::parse(name).unwrap());
        let action = |key, context: &[KeyContext]| {
            let key = parse_shortcut(key, "测试").unwrap();
            keys.bindings_for_input(&[key], context).0[0]
                .action()
                .name()
        };
        assert_eq!(action("left", &context[..1]), SelectFileLeft.name());
        assert_eq!(action("right", &context[..1]), SelectFileRight.name());
        assert_eq!(action("left", &context), FocusTrashCancel.name());
        assert_eq!(action("right", &context), FocusTrashDelete.name());
        for key in ["tab", "shift-tab"] {
            assert_eq!(action(key, &context), SwitchTrashConfirmationButton.name());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn chooser_keys_take_priority_over_file_area_and_input_bindings() {
        use super::{LaunchApplication, OpenSelectedEntry, SelectNextApplication, open_with_keys};
        use gpui_kit::{Action as _, KeyBinding, KeyContext, Keymap};

        let mut keys = Keymap::new(vec![
            KeyBinding::new("down", OpenSelectedEntry, Some("Input")),
            KeyBinding::new("enter", OpenSelectedEntry, Some("Input")),
            KeyBinding::new("enter", OpenSelectedEntry, Some("FileManager")),
        ]);
        keys.add_bindings(open_with_keys());
        let context = ["FileManager", "Dialog", "OpenWith", "Input"]
            .map(|name| KeyContext::parse(name).unwrap());
        let action = |key, context: &[KeyContext]| {
            let key = parse_shortcut(key, "测试").unwrap();
            keys.bindings_for_input(&[key], context).0[0]
                .action()
                .name()
        };
        assert_eq!(action("enter", &context[..1]), OpenSelectedEntry.name());
        assert_eq!(action("enter", &context), LaunchApplication.name());
        assert_eq!(action("down", &context), SelectNextApplication.name());
        let mut row_context = context;
        row_context[3] = KeyContext::parse("OpenWithApplication").unwrap();
        assert_eq!(action("enter", &row_context), LaunchApplication.name());
        assert_eq!(action("down", &row_context), SelectNextApplication.name());
    }

    #[test]
    fn duplicate_keys_conflict_only_when_scopes_overlap() {
        // 默认配置里文件区复制与终端复制本就同为 ctrl-c：范围不相交，合法。
        let mut config = ShortcutConfig::default();
        assert_eq!(config.copy, config.terminal_copy);
        assert!(validate(&config).is_ok());

        // “打开终端”在终端聚焦时也生效，与终端复制冲突。
        config.open_terminal = config.terminal_copy.clone();
        assert!(validate(&config).is_err());

        // 同范围重复必然冲突。
        let mut config = ShortcutConfig::default();
        config.trash = config.rename.clone();
        assert_eq!(
            validate(&config).unwrap_err(),
            "“重命名”和“移到回收站”不能使用相同的快捷键"
        );

        let mut config = ShortcutConfig {
            terminal_copy: "escape".into(),
            ..ShortcutConfig::default()
        };
        assert!(validate(&config).is_ok());
        config.trash = "escape".into();
        assert_eq!(
            validate(&config).unwrap_err(),
            "“取消剪切或复制”和“移到回收站”不能使用相同的快捷键"
        );
    }

    #[test]
    fn surrounding_whitespace_does_not_hide_conflicts() {
        use super::ShortcutBindings;

        let config = ShortcutConfig {
            copy: ShortcutBindings::Multiple(vec!["ctrl-c".into(), "ctrl-shift-c".into()]),
            trash: "  ctrl-shift-c  ".into(),
            ..ShortcutConfig::default()
        };
        assert_eq!(
            validate(&config).unwrap_err(),
            "“复制”和“移到回收站”不能使用相同的快捷键"
        );
    }

    #[test]
    fn every_configurable_action_keeps_all_keyboard_bindings() {
        use super::SHORTCUTS;

        for entry in SHORTCUTS {
            let mut shortcuts = ShortcutConfig::default();
            let values = vec!["f11".into(), "f12".into()];
            (entry.set)(&mut shortcuts, values.clone());
            assert_eq!((entry.get)(&shortcuts), values);
            assert!(validate(&shortcuts).is_ok(), "{}", entry.label);
        }
    }

    #[test]
    fn function_keys_are_valid_without_modifiers() {
        assert!(parse_shortcut("f2", "重命名").is_ok());
        assert!(parse_shortcut("delete", "移到回收站").is_ok());
        assert!(parse_shortcut("ctrl-shift-c", "测试").is_ok());
        // 裸字符键会吞掉文本输入，必须拒绝。
        assert!(parse_shortcut("a", "测试").is_err());
        assert!(parse_shortcut("ctrl-`", "测试").is_ok());
    }
}
