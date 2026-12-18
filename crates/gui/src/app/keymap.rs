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
use settings::config::shortcuts::{MOUSE_BACK, MOUSE_FORWARD, ShortcutConfig};

use super::file_operations::FileAction;

// 标签页、终端与偏好设置等应用级动作。
actions!(
    browser,
    [
        Palette,
        PreviousCommand,
        NextCommand,
        CopyAcross,
        MoveAcross,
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

fn palette_keys() -> [KeyBinding; 3] {
    let context = Some("CommandPalette || (CommandPalette > Input)");
    [
        KeyBinding::new("up", PreviousCommand, context),
        KeyBinding::new("down", NextCommand, context),
        KeyBinding::new("escape", CancelWorkspace, context),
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
    cx.bind_keys(palette_keys());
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
    pub(super) id: &'static str,
    /// 动作构造器：绑定与解绑各需要一个新实例。
    pub(super) action: fn() -> Box<dyn Action>,
    /// 从配置读取绑定，空列表表示未绑定。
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
    ($($(#[$meta:meta])* ($action:expr, $field:ident, $group:expr, $label:literal, $scope:expr)),* $(,)?) => {
        /// 全部可配置快捷键，顺序即偏好设置页的展示顺序（按分组排列）。
        pub(super) const SHORTCUTS: &[ShortcutEntry] = &[
            $(
                $(#[$meta])*
                ShortcutEntry {
                    id: stringify!($field),
                    action: || Box::new($action),
                    get: |config| &config.$field,
                    set: |config, value| config.$field = value,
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
    (ReopenTab, reopen_tab, ShortcutGroup::Tabs, "恢复关闭的标签页", ShortcutScope::FileArea),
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
    (NavigateBack, navigate_back, ShortcutGroup::Navigation, "后退", ShortcutScope::FileArea),
    (NavigateForward, navigate_forward, ShortcutGroup::Navigation, "前进", ShortcutScope::FileArea),
    // 文件操作
    (FocusSearch, focus_search, ShortcutGroup::Files, "搜索文件", ShortcutScope::FileArea),
    #[cfg(target_os = "linux")]
    (OpenFileWith, open_with, ShortcutGroup::Files, "打开方式", ShortcutScope::FileArea),
    #[cfg(target_os = "linux")]
    (QuickPreview, quick_preview, ShortcutGroup::Files, "文件预览 / 文件夹属性", ShortcutScope::FileArea),
    (FileAction::InvertSelection, invert_selection, ShortcutGroup::Files, "反选", ShortcutScope::FileArea),
    (FileAction::SelectPattern, select_pattern, ShortcutGroup::Files, "按通配符选择", ShortcutScope::FileArea),
    (FileAction::CopyPath, copy_path, ShortcutGroup::Files, "复制绝对路径", ShortcutScope::FileArea),
    (FileAction::SelectAll, select_all, ShortcutGroup::Files, "全选", ShortcutScope::FileArea),
    (FileAction::Duplicate, duplicate, ShortcutGroup::Files, "创建副本", ShortcutScope::FileArea),
    (FileAction::Copy, copy, ShortcutGroup::Files, "复制", ShortcutScope::FileArea),
    (FileAction::Cut, cut, ShortcutGroup::Files, "剪切", ShortcutScope::FileArea),
    (FileAction::Paste, paste, ShortcutGroup::Files, "粘贴", ShortcutScope::FileArea),
    (FileAction::Undo, undo, ShortcutGroup::Files, "撤销文件操作", ShortcutScope::FileArea),
    (FileAction::Rename, rename, ShortcutGroup::Files, "重命名", ShortcutScope::FileArea),
    (FileAction::Trash, trash, ShortcutGroup::Files, "移到回收站", ShortcutScope::FileArea),
    (FileAction::DeletePermanently, permanent_delete, ShortcutGroup::Files, "永久删除", ShortcutScope::FileArea),
    (FileAction::NewFolder, new_folder, ShortcutGroup::Files, "新建文件夹", ShortcutScope::FileArea),
    (FileAction::NewDocument, new_document, ShortcutGroup::Files, "新建文档", ShortcutScope::FileArea),
    (FileAction::Properties, properties, ShortcutGroup::Files, "属性", ShortcutScope::FileArea),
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
    (MoveAcross, move_across, ShortcutGroup::App, "移动到其他窗格", ShortcutScope::FileArea),
    (CopyAcross, copy_across, ShortcutGroup::App, "复制到其他窗格", ShortcutScope::FileArea),
    (Palette, command_palette, ShortcutGroup::App, "命令面板", ShortcutScope::FileArea),
    (OpenPreferences, open_preferences, ShortcutGroup::App, "偏好设置", ShortcutScope::FileArea),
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

/// 校验整份快捷键配置：逐条解析按键，并检查生效范围相交的重复。
pub(super) fn validate(shortcuts: &ShortcutConfig) -> Result<(), String> {
    let mut parsed = vec![(
        ShortcutScope::FileArea,
        parse_binding(CANCEL_CLIPBOARD_KEY, CANCEL_CLIPBOARD_LABEL)?,
        CANCEL_CLIPBOARD_LABEL,
    )];
    for entry in SHORTCUTS {
        for value in (entry.get)(shortcuts) {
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
    // 配置在加载或保存时已通过校验，这里的解析失败静默跳过即可。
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
    if mouse_button(value).is_some() {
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
/// 允许无修饰的功能键（F2、Delete 等）。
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
    use super::{ShortcutConfig, parse_shortcut, validate};
    #[test]
    fn favorite_ids_are_unique_and_independent_of_labels() {
        let ids = super::SHORTCUTS
            .iter()
            .map(|s| s.id)
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(ids.len(), super::SHORTCUTS.len());
        assert!(ids.contains("copy") && ids.contains("new_tab"));
    }
    #[test]
    fn default_shortcuts_are_valid() {
        validate(&ShortcutConfig::default()).unwrap();
    }
    #[test]
    fn mouse_history_bindings_can_be_removed_or_reassigned_and_reject_conflicts() {
        use super::{MOUSE_BACK, NavigationDirection, mouse_history_direction};
        let shortcuts = &mut ShortcutConfig {
            navigate_back: vec!["alt-f3".into()],
            navigate_forward: vec![],
            ..ShortcutConfig::default()
        };
        assert_eq!(
            mouse_history_direction(shortcuts, NavigationDirection::Back),
            None
        );
        assert_eq!(
            mouse_history_direction(shortcuts, NavigationDirection::Forward),
            None
        );
        assert!(validate(shortcuts).is_ok());

        shortcuts.navigate_forward = vec!["alt-f4".into(), MOUSE_BACK.into()];
        assert_eq!(
            mouse_history_direction(shortcuts, NavigationDirection::Back),
            Some(NavigationDirection::Forward)
        );
        assert!(validate(shortcuts).is_ok());
        shortcuts.navigate_back = vec![MOUSE_BACK.into()];
        assert!(validate(shortcuts).is_err());
    }

    #[test]
    fn palette_arrows_override_input_only_inside_the_palette() {
        use super::{NextCommand, PreviousCommand, SelectFileDown, SelectFileUp, palette_keys};
        use gpui_kit::{Action as _, KeyBinding, KeyContext, Keymap};
        let mut keys = Keymap::new(vec![
            KeyBinding::new("up", SelectFileUp, Some("Input")),
            KeyBinding::new("down", SelectFileDown, Some("Input")),
        ]);
        keys.add_bindings(palette_keys());
        let inside =
            ["FileManager", "CommandPalette", "Input"].map(|s| KeyContext::parse(s).unwrap());
        let outside = ["FileManager", "Input"].map(|s| KeyContext::parse(s).unwrap());
        for (key, action, normal) in [
            ("up", PreviousCommand.name(), SelectFileUp.name()),
            ("down", NextCommand.name(), SelectFileDown.name()),
        ] {
            let input = [parse_shortcut(key, "测试").unwrap()];
            assert_eq!(
                keys.bindings_for_input(&input, &inside).0[0]
                    .action()
                    .name(),
                action
            );
            assert_eq!(
                keys.bindings_for_input(&input, &outside).0[0]
                    .action()
                    .name(),
                normal
            );
        }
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
            terminal_copy: vec!["escape".into()],
            ..ShortcutConfig::default()
        };
        assert!(validate(&config).is_ok());
        config.trash = vec!["escape".into()];
        assert_eq!(
            validate(&config).unwrap_err(),
            "“取消剪切或复制”和“移到回收站”不能使用相同的快捷键"
        );
    }

    #[test]
    fn only_empty_lists_unbind_actions() {
        let mut config = ShortcutConfig {
            copy: Vec::new(),
            ..ShortcutConfig::default()
        };
        assert!(validate(&config).is_ok());
        config.copy.push("  ".into());
        assert!(validate(&config).is_err());
    }
    #[test]
    fn surrounding_whitespace_does_not_hide_conflicts() {
        let config = ShortcutConfig {
            copy: vec!["ctrl-c".into(), "ctrl-shift-c".into()],
            trash: vec!["  ctrl-shift-c  ".into()],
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
