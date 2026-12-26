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
        EditPath,
        ToggleHidden,
        FilterDirectory,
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
        SelectFirstFile,
        SelectLastFile,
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
const CANCEL_CLIPBOARD_LABEL_KEY: &str = "shortcut.cancel_cut_or_copy";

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

fn trash_confirmation_keys() -> [KeyBinding; 8] {
    let trash = Some("TrashConfirmation > Dialog");
    let terminal = Some("TerminalCloseConfirmation > Dialog");
    [
        KeyBinding::new("tab", SwitchTrashConfirmationButton, trash),
        KeyBinding::new("shift-tab", SwitchTrashConfirmationButton, trash),
        KeyBinding::new("left", FocusTrashCancel, trash),
        KeyBinding::new("right", FocusTrashDelete, trash),
        KeyBinding::new("tab", SwitchTrashConfirmationButton, terminal),
        KeyBinding::new("shift-tab", SwitchTrashConfirmationButton, terminal),
        KeyBinding::new("left", FocusTrashCancel, terminal),
        KeyBinding::new("right", FocusTrashDelete, terminal),
    ]
}

fn address_keys() -> [KeyBinding; 7] {
    let path = Some("PathInput > Input");
    let results = Some("SearchResults > Input");
    let files = Some(ShortcutScope::FileList.context());
    [
        KeyBinding::new("down", NextPathSuggestion, path),
        KeyBinding::new("up", PreviousPathSuggestion, path),
        KeyBinding::new("down", SelectFirstFile, results),
        KeyBinding::new("home", SelectFirstFile, results),
        KeyBinding::new("end", SelectLastFile, results),
        KeyBinding::new("home", SelectFirstFile, files),
        KeyBinding::new("end", SelectLastFile, files),
    ]
}

pub(super) fn bind_fixed_keys(cx: &mut App) {
    let file_selection = Some(ShortcutScope::FileList.context());
    cx.bind_keys([
        KeyBinding::new(
            CANCEL_CLIPBOARD_KEY,
            CancelFileClipboard,
            Some(
                "(PendingFileCut || (PendingFileCopy && !SearchingDirectory)) && !Input && !EmbeddedTerminal && !FileNameEditor",
            ),
        ),
        KeyBinding::new("escape", CancelWorkspace, Some("WorkspaceDialog")),
        KeyBinding::new("escape", CancelWorkspace, Some("ArchivePreviewDialog")),
        KeyBinding::new("escape", CancelWorkspace, Some("UpdateDialog")),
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
    cx.bind_keys(address_keys());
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
    /// 裸字符快捷键只能在文本输入框外生效。
    FileList,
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
            Self::FileList => "FileManager && !EmbeddedTerminal && !OpenWith && !Input",
            Self::Everywhere => "FileManager",
            Self::Terminal => "EmbeddedTerminal",
        }
    }

    /// 两个范围的生效上下文是否相交，用于重复按键的冲突判定。
    fn overlaps(self, other: Self) -> bool {
        !matches!(
            (self, other),
            (Self::FileArea | Self::FileList, Self::Terminal)
                | (Self::Terminal, Self::FileArea | Self::FileList)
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
            Self::Tabs => tr!("shortcut.tabs_and_panes"),
            Self::Navigation => tr!("shortcut.navigation"),
            Self::Files => tr!("shortcut.file_operations"),
            Self::View => tr!("shortcut.view"),
            Self::Terminal => tr!("terminal.terminal"),
            Self::App => tr!("shortcut.application"),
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
    /// 按配置字段生成的翻译键，界面渲染时再查词典。
    pub(super) label_key: &'static str,
    /// 偏好设置页的分组。
    pub(super) group: ShortcutGroup,
    pub(super) scope: ShortcutScope,
}

impl ShortcutEntry {
    pub(super) fn label(&self) -> &'static str {
        crate::i18n::text(self.label_key)
    }

    pub(super) fn matches_label(&self, query: &str) -> bool {
        ["zh-CN", "en"].iter().any(|locale| {
            let label = crate::i18n::lookup(self.label_key, locale).to_lowercase();
            label.contains(query) || label.replace(' ', "").contains(query)
        })
    }
}

macro_rules! shortcut_entries {
    ($($(#[$meta:meta])* ($action:expr, $field:ident, $group:expr, $scope:expr)),* $(,)?) => {
        /// 全部可配置快捷键，顺序即偏好设置页的展示顺序（按分组排列）。
        pub(super) const SHORTCUTS: &[ShortcutEntry] = &[
            $(
                $(#[$meta])*
                ShortcutEntry {
                    id: stringify!($field),
                    action: || Box::new($action),
                    get: |config| &config.$field,
                    set: |config, value| config.$field = value,
                    label_key: concat!("command.", stringify!($field)),
                    group: $group,
                    scope: $scope,
                }
            ),*
        ];
    };
}

shortcut_entries! {
    // 标签页与分栏
    (NewTab, new_tab, ShortcutGroup::Tabs, ShortcutScope::FileArea),
    (NextTab, next_tab, ShortcutGroup::Tabs, ShortcutScope::FileArea),
    (PreviousTab, previous_tab, ShortcutGroup::Tabs, ShortcutScope::FileArea),
    (ReopenTab, reopen_tab, ShortcutGroup::Tabs, ShortcutScope::FileArea),
    (CloseTab, close_tab, ShortcutGroup::Tabs, ShortcutScope::FileArea),
    (SplitPane, split_pane, ShortcutGroup::Tabs, ShortcutScope::FileArea),
    (SplitDown, split_down, ShortcutGroup::Tabs, ShortcutScope::FileArea),
    (SplitLeft, split_left, ShortcutGroup::Tabs, ShortcutScope::FileArea),
    (SplitUp, split_up, ShortcutGroup::Tabs, ShortcutScope::FileArea),
    (PaneLeft, pane_left, ShortcutGroup::Tabs, ShortcutScope::FileArea),
    (PaneRight, pane_right, ShortcutGroup::Tabs, ShortcutScope::FileArea),
    (PaneUp, pane_up, ShortcutGroup::Tabs, ShortcutScope::FileArea),
    (PaneDown, pane_down, ShortcutGroup::Tabs, ShortcutScope::FileArea),
    (CloseCurrentPane, close_current_pane, ShortcutGroup::Tabs, ShortcutScope::FileArea),
    // 导航
    (NavigateBack, navigate_back, ShortcutGroup::Navigation, ShortcutScope::FileArea),
    (NavigateForward, navigate_forward, ShortcutGroup::Navigation, ShortcutScope::FileArea),
    // 文件操作
    (EditPath, edit_path, ShortcutGroup::Files, ShortcutScope::FileArea),
    (ToggleHidden, toggle_hidden, ShortcutGroup::View, ShortcutScope::FileArea),
    (FilterDirectory, filter_directory, ShortcutGroup::Files, ShortcutScope::FileList),
    (FocusSearch, focus_search, ShortcutGroup::Files, ShortcutScope::FileArea),
    #[cfg(target_os = "linux")]
    (OpenFileWith, open_with, ShortcutGroup::Files, ShortcutScope::FileArea),
    #[cfg(target_os = "linux")]
    (QuickPreview, quick_preview, ShortcutGroup::Files, ShortcutScope::FileArea),
    (FileAction::InvertSelection, invert_selection, ShortcutGroup::Files, ShortcutScope::FileArea),
    (FileAction::SelectPattern, select_pattern, ShortcutGroup::Files, ShortcutScope::FileArea),
    (FileAction::CopyPath, copy_path, ShortcutGroup::Files, ShortcutScope::FileArea),
    (FileAction::SelectAll, select_all, ShortcutGroup::Files, ShortcutScope::FileArea),
    (FileAction::Duplicate, duplicate, ShortcutGroup::Files, ShortcutScope::FileArea),
    (FileAction::Copy, copy, ShortcutGroup::Files, ShortcutScope::FileArea),
    (FileAction::Cut, cut, ShortcutGroup::Files, ShortcutScope::FileArea),
    (FileAction::Paste, paste, ShortcutGroup::Files, ShortcutScope::FileArea),
    (FileAction::Undo, undo, ShortcutGroup::Files, ShortcutScope::FileArea),
    (FileAction::Rename, rename, ShortcutGroup::Files, ShortcutScope::FileArea),
    (FileAction::Trash, trash, ShortcutGroup::Files, ShortcutScope::FileArea),
    (FileAction::DeletePermanently, permanent_delete, ShortcutGroup::Files, ShortcutScope::FileArea),
    (FileAction::NewFolder, new_folder, ShortcutGroup::Files, ShortcutScope::FileArea),
    (FileAction::NewDocument, new_document, ShortcutGroup::Files, ShortcutScope::FileArea),
    (FileAction::Properties, properties, ShortcutGroup::Files, ShortcutScope::FileArea),
    // 视图
    (ZoomIn, zoom_in, ShortcutGroup::View, ShortcutScope::FileArea),
    (ZoomOut, zoom_out, ShortcutGroup::View, ShortcutScope::FileArea),
    (ViewGrid, view_grid, ShortcutGroup::View, ShortcutScope::FileArea),
    (ViewList, view_list, ShortcutGroup::View, ShortcutScope::FileArea),
    // 终端
    (OpenTerminal, open_terminal, ShortcutGroup::Terminal, ShortcutScope::Everywhere),
    (TerminalCopy, terminal_copy, ShortcutGroup::Terminal, ShortcutScope::Terminal),
    (TerminalPaste, terminal_paste, ShortcutGroup::Terminal, ShortcutScope::Terminal),
    // 应用
    (MoveAcross, move_across, ShortcutGroup::App, ShortcutScope::FileArea),
    (CopyAcross, copy_across, ShortcutGroup::App, ShortcutScope::FileArea),
    (Palette, command_palette, ShortcutGroup::App, ShortcutScope::FileArea),
    (OpenPreferences, open_preferences, ShortcutGroup::App, ShortcutScope::FileArea),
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
        NavigationDirection::Back => Some(tr!("shortcut.mouse_back")),
        NavigationDirection::Forward => Some(tr!("shortcut.mouse_forward")),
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
        parse_binding(
            CANCEL_CLIPBOARD_KEY,
            crate::i18n::text(CANCEL_CLIPBOARD_LABEL_KEY),
        )?,
        "cancel_clipboard",
        CANCEL_CLIPBOARD_LABEL_KEY,
    )];
    for entry in SHORTCUTS {
        for value in (entry.get)(shortcuts) {
            if value.trim() == "/" && entry.scope != ShortcutScope::FileList {
                return Err(tr!("shortcut.requires_modifier", label = entry.label()));
            }
            let key = parse_binding(value, entry.label())?;
            if matches!(key, BindingInput::Mouse(_)) && entry.group != ShortcutGroup::Navigation {
                return Err(tr!("shortcut.mouse_unsupported", value = entry.label()));
            }
            if let Some((_, _, id, label_key)) = parsed
                .iter()
                .find(|(scope, other, _, _)| scope.overlaps(entry.scope) && other == &key)
            {
                let label = crate::i18n::text(label_key);
                if *id == entry.id {
                    return Err(tr!("shortcut.already_bound", label = label));
                }
                return Err(tr!(
                    "shortcut.conflict",
                    label = label,
                    value = entry.label()
                ));
            }
            parsed.push((entry.scope, key, entry.id, entry.label_key));
        }
    }
    Ok(())
}

/// 把一份快捷键配置安装为全局键绑定。整体校验通过后才安装，
/// 任一按键无效即报错且不改动现有绑定。
pub(super) fn bind_all(shortcuts: &ShortcutConfig, cx: &mut App) -> Result<(), String> {
    validate(shortcuts)?;
    let app = &*cx;
    let mut bindings = SHORTCUTS
        .iter()
        .flat_map(|entry| {
            (entry.get)(shortcuts)
                .iter()
                .filter_map(move |value| load_binding(value, (entry.action)(), entry.scope, app))
        })
        .collect::<Vec<_>>();
    // 命令面板打开时焦点位于输入框内，额外绑定同一组快捷键以便再次按下关闭。
    for value in &shortcuts.command_palette {
        if let Some(binding) =
            load_binding_in_context(value, Box::new(Palette), PALETTE_CONTEXT, app)
        {
            bindings.push(binding);
        }
    }
    cx.bind_keys(bindings);
    Ok(())
}

/// 解除一份快捷键配置对应的绑定。重新绑定前先移除旧按键，
/// 否则同一动作会同时挂着新旧两个键。
pub(super) fn unbind_all(shortcuts: &ShortcutConfig, cx: &mut App) {
    // 配置在加载或保存时已通过校验，这里的解析失败静默跳过即可。
    let app = &*cx;
    let mut unbind = SHORTCUTS
        .iter()
        .flat_map(|entry| {
            let action = (entry.action)().name();
            (entry.get)(shortcuts).iter().filter_map(move |value| {
                load_binding(value, Box::new(Unbind(action.into())), entry.scope, app)
            })
        })
        .collect::<Vec<_>>();
    let palette_action = Palette.name();
    for value in &shortcuts.command_palette {
        if let Some(binding) = load_binding_in_context(
            value,
            Box::new(Unbind(palette_action.into())),
            PALETTE_CONTEXT,
            app,
        ) {
            unbind.push(binding);
        }
    }
    cx.bind_keys(unbind);
}

const PALETTE_CONTEXT: &str = "CommandPalette || (CommandPalette > Input)";

/// 构造一条键绑定；上下文断言与按键格式都是静态字符串和已校验值，
/// 解析失败返回 None 由调用方决定如何处理。
fn load_binding(
    value: &str,
    action: Box<dyn Action>,
    scope: ShortcutScope,
    cx: &App,
) -> Option<KeyBinding> {
    load_binding_in_context(value, action, scope.context(), cx)
}

fn load_binding_in_context(
    value: &str,
    action: Box<dyn Action>,
    context: &str,
    cx: &App,
) -> Option<KeyBinding> {
    if mouse_button(value).is_some() {
        return None;
    }
    let context = KeyBindingContextPredicate::parse(context).ok()?;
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
        .map_err(|error| tr!("shortcut.invalid", label = label, error = error))?;
    let modifier = key.modifiers.control || key.modifiers.alt || key.modifiers.platform;
    // 裸斜杠由 validate 额外限制在文件列表范围内。
    let bare_typing_key = key.key.chars().count() == 1;
    if value.split_whitespace().count() != 1
        || key.key.is_empty()
        || key.key_char.is_some()
        || (!modifier && bare_typing_key && value != "/")
    {
        return Err(tr!("shortcut.requires_modifier", label = label));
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
    fn labels_are_searchable_in_both_languages() {
        for entry in super::SHORTCUTS {
            assert_eq!(entry.label_key, format!("command.{}", entry.id));
            for locale in ["en", "zh-CN"] {
                assert_ne!(
                    crate::i18n::lookup(entry.label_key, locale),
                    entry.label_key
                );
            }
        }
        let copy = super::SHORTCUTS.iter().find(|s| s.id == "copy").unwrap();
        assert!(copy.matches_label("copy") && copy.matches_label("复制"));
        assert!(!copy.matches_label("paste"));
    }

    #[test]
    fn language_switch_preserves_shortcut_identity() {
        // 全局语言影响所有线程，单独启动子测试，避免干扰并行测试。
        const CHILD: &str = "KTFM_TEST_LANGUAGE_SWITCH";
        if std::env::var_os(CHILD).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "app::keymap::tests::language_switch_preserves_shortcut_identity",
                ])
                .env(CHILD, "1")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let copy = super::SHORTCUTS.iter().find(|s| s.id == "copy").unwrap();
        let mut config = ShortcutConfig::default();
        config.trash = config.copy.clone();
        for (locale, name, conflict) in [
            ("zh-CN", "复制", "“复制”和“移到回收站”不能使用相同的快捷键"),
            (
                "en",
                "Copy",
                "“Copy” and “Move to Trash” cannot share a shortcut",
            ),
        ] {
            gpui_kit::component::set_locale(locale);
            assert_eq!(copy.label(), name);
            assert_eq!(copy.id, "copy");
            assert_eq!(validate(&config).unwrap_err(), conflict);
        }
    }

    #[test]
    fn slash_only_filters_from_the_file_list() {
        use super::{FilterDirectory, ShortcutScope};
        use gpui_kit::{KeyBinding, KeyContext, Keymap};
        let mut config = ShortcutConfig::default();
        assert_eq!(config.edit_path, ["ctrl-l"]);
        assert_eq!(config.toggle_hidden, ["ctrl-h"]);
        assert_eq!(config.filter_directory, ["/"]);
        let keys = Keymap::new(vec![KeyBinding::new(
            "/",
            FilterDirectory,
            Some(ShortcutScope::FileList.context()),
        )]);
        let key = [parse_shortcut("/", "测试").unwrap()];
        let matches = |names: &[&str]| {
            let context = names
                .iter()
                .map(|name| KeyContext::parse(name).unwrap())
                .collect::<Vec<_>>();
            !keys.bindings_for_input(&key, &context).0.is_empty()
        };
        assert!(matches(&["FileManager"]));
        assert!(!matches(&["FileManager", "SearchField", "Input"]));
        assert!(!matches(&["FileManager", "EmbeddedTerminal"]));
        config.rename = std::mem::take(&mut config.filter_directory);
        assert!(validate(&config).is_err());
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
    fn address_keys_keep_path_completion_separate_from_results() {
        use super::{
            NextPathSuggestion, PreviousPathSuggestion, SelectFirstFile, SelectLastFile,
            address_keys,
        };
        use gpui_kit::{Action as _, KeyContext, Keymap};
        let keys = Keymap::new(address_keys().into());
        let action = |key, names: &[&str]| {
            let context = names
                .iter()
                .map(|name| KeyContext::parse(name).unwrap())
                .collect::<Vec<_>>();
            keys.bindings_for_input(&[parse_shortcut(key, "测试").unwrap()], &context)
                .0
                .first()
                .map(|binding| binding.action().name())
        };
        let results = ["FileManager", "SearchField SearchResults", "Input"];
        let path = ["FileManager", "SearchField PathInput", "Input"];
        assert_eq!(action("up", &results), None);
        assert_eq!(action("down", &results), Some(SelectFirstFile.name()));
        assert_eq!(action("up", &path), Some(PreviousPathSuggestion.name()));
        assert_eq!(action("down", &path), Some(NextPathSuggestion.name()));
        for (key, expected) in [
            ("home", SelectFirstFile.name()),
            ("end", SelectLastFile.name()),
        ] {
            assert_eq!(action(key, &results), Some(expected));
            assert_eq!(action(key, &["FileManager"]), Some(expected));
            assert_eq!(action(key, &path), None);
            assert_eq!(action(key, &["FileManager", "SearchField", "Input"]), None);
            assert_eq!(action(key, &["FileManager", "EmbeddedTerminal"]), None);
        }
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
            "“Rename” and “Move to Trash” cannot share a shortcut"
        );

        let mut config = ShortcutConfig {
            terminal_copy: vec!["escape".into()],
            ..ShortcutConfig::default()
        };
        assert!(validate(&config).is_ok());
        config.trash = vec!["escape".into()];
        assert_eq!(
            validate(&config).unwrap_err(),
            "“Cancel Cut or Copy” and “Move to Trash” cannot share a shortcut"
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
            "“Copy” and “Move to Trash” cannot share a shortcut"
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
            assert!(validate(&shortcuts).is_ok(), "{}", entry.label());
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
