use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::base::{Disableable as _, Selectable as _};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    ActiveTheme, Icon, Sizable as _, StyledExt as _, TitleBar, h_flex, v_flex,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyWindowHandle, AppContext, Decorations, ElementId, Entity, FocusHandle, Focusable,
    FontWeight, Global, KeyDownEvent, Pixels, Result, Role, Task, TitlebarOptions, WeakEntity,
    Window, WindowBackgroundAppearance, WindowBounds, WindowDecorations, WindowOptions, div, img,
    px, rgb, size,
};
use settings::config::action::{
    BlankDoubleClickAction, FolderMiddleClickAction, TabMiddleClickAction,
};
use settings::config::context_menu::ContextMenuConfig;
use settings::config::font::FontConfig;
use settings::config::general::{GeneralConfig, ThemePreference};
use settings::config::scripts::CustomAction;
use settings::config::shortcuts::ShortcutConfig;
use settings::config::terminal::TerminalConfig;
use settings::config::view::{FileDateFormat, ViewMode};
use settings::config::{AppConfig, ViewConfig};

use super::context_menus::MenuScope;
use super::embed_terminal::parse_background;
use super::io_queue::IoQueue;
use super::keymap::{SHORTCUTS, bind_all, unbind_all, validate};
use super::{App, window_resize};
use crate::assets::APP_ICON;
use crate::components::{popup_surface, preferences_title_bar};
use crate::style::{APP_ID, WINDOW_RADIUS, apply_fonts, apply_theme, preferences_palette};

#[cfg(target_os = "linux")]
use super::view::desktop::{self, Desktop};
mod appearance;
#[cfg(target_os = "linux")]
mod cache;
mod context_menu;
mod general;
mod scripts;
mod shortcuts;
mod startup;
mod terminal;

#[cfg(target_os = "linux")]
use cache::CacheStatus;

pub(super) struct ActivePreferences(pub AppConfig);

impl Global for ActivePreferences {}

const PREFERENCES_SIDEBAR_WIDTH: Pixels = px(176.);
const SAVE_ERROR_DURATION: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    General,
    Appearance,
    View,
    Behavior,
    Shortcuts,
    ContextMenus,
    Scripts,
    Terminal,
    #[cfg(target_os = "linux")]
    Cache,
    About,
}

impl Page {
    const ALL: &[Self] = &[
        Self::General,
        Self::Appearance,
        Self::View,
        Self::Behavior,
        Self::Terminal,
        Self::Shortcuts,
        Self::ContextMenus,
        Self::Scripts,
        #[cfg(target_os = "linux")]
        Self::Cache,
        Self::About,
    ];

    fn appearance(self) -> (&'static str, IconName) {
        match self {
            Self::General => (tr!("preferences.general"), IconName::Settings),
            Self::Appearance => (tr!("preferences.appearance"), IconName::Sun),
            Self::View => (tr!("preferences.file_view"), IconName::LayoutGrid),
            Self::Behavior => (tr!("preferences.behavior"), IconName::Mouse),
            Self::Terminal => (tr!("terminal.terminal"), IconName::Terminal),
            Self::Shortcuts => (tr!("preferences.shortcuts"), IconName::Keyboard),
            Self::Scripts => (tr!("file.custom_scripts"), IconName::SquareTerminal),
            Self::ContextMenus => (tr!("preferences.context_menu"), IconName::MousePointer2),
            #[cfg(target_os = "linux")]
            Self::Cache => (tr!("preferences.cache"), IconName::Database),
            Self::About => (tr!("preferences.about"), IconName::Info),
        }
    }
}

#[derive(Clone, PartialEq)]
struct PreferenceValues {
    general: GeneralConfig,
    fonts: FontConfig,
    shortcuts: ShortcutConfig,
    context_menus: ContextMenuConfig,
    custom_actions: Vec<CustomAction>,
    terminal: TerminalConfig,
    view: ViewConfig,
    middle_click_tab: TabMiddleClickAction,
    middle_click_folder: FolderMiddleClickAction,
    blank_double_click: BlankDoubleClickAction,
    duplicate_on_same_directory_paste: bool,
    extract_archives_on_activation: bool,
}

impl From<&AppConfig> for PreferenceValues {
    fn from(config: &AppConfig) -> Self {
        Self {
            general: config.general.clone(),
            fonts: config.fonts.clone(),
            shortcuts: config.shortcuts.clone(),
            context_menus: config.context_menus.clone(),
            custom_actions: config.custom_actions.clone(),
            terminal: config.terminal.clone(),
            view: config.view.clone(),
            middle_click_tab: config.actions.middle_click_tab,
            middle_click_folder: config.actions.middle_click_folder,
            blank_double_click: config.actions.blank_double_click,
            duplicate_on_same_directory_paste: config.operations.duplicate_on_same_directory_paste,
            extract_archives_on_activation: config.operations.extract_archives_on_activation,
        }
    }
}

impl PreferenceValues {
    /// 把草稿中用户改过的字段合并进磁盘配置。
    ///
    /// 只写草稿与基线的差异：保存前其他进程写入的新值不会被打开
    /// 设置窗口时的旧快照覆盖。快捷键逐字段比较由 `SHORTCUTS`
    /// 注册表驱动，新增字段无需改这里。
    // 草稿与基线都是从同一份配置读出的精确值，这里就是按位比较判断字段是否改过。
    #[allow(clippy::float_cmp)]
    fn merge_into(self, baseline: Self, config: &mut AppConfig) {
        if self.general.check_updates != baseline.general.check_updates {
            config.general.check_updates = self.general.check_updates;
        }
        if self.general.file_manager_service != baseline.general.file_manager_service {
            config.general.file_manager_service = self.general.file_manager_service;
        }
        if self.general.startup_behavior != baseline.general.startup_behavior {
            config.general.startup_behavior = self.general.startup_behavior;
        }
        if self.general.language != baseline.general.language {
            config.general.language = self.general.language;
        }
        if self.general.theme != baseline.general.theme {
            config.general.theme = self.general.theme;
        }
        if self.fonts.interface != baseline.fonts.interface {
            config.fonts.interface = self.fonts.interface;
        }
        if self.fonts.monospace != baseline.fonts.monospace {
            config.fonts.monospace = self.fonts.monospace;
        }
        if self.fonts.text_size != baseline.fonts.text_size {
            config.fonts.text_size = self.fonts.text_size;
        }
        for entry in SHORTCUTS {
            let (draft, base) = (
                (entry.get)(&self.shortcuts),
                (entry.get)(&baseline.shortcuts),
            );
            if draft != base {
                (entry.set)(&mut config.shortcuts, draft.to_owned());
            }
        }
        if self.custom_actions != baseline.custom_actions {
            config.custom_actions = self.custom_actions;
        }
        context_menu::merge_layouts(
            &self.context_menus,
            &baseline.context_menus,
            &mut config.context_menus,
        );
        if self.terminal.mode != baseline.terminal.mode {
            config.terminal.mode = self.terminal.mode;
        }
        if self.terminal.external_program != baseline.terminal.external_program {
            config.terminal.external_program = self.terminal.external_program;
        }
        if self.terminal.background != baseline.terminal.background {
            config.terminal.background = self.terminal.background;
        }
        if self.terminal.cursor_shape != baseline.terminal.cursor_shape {
            config.terminal.cursor_shape = self.terminal.cursor_shape;
        }
        if self.terminal.font_size != baseline.terminal.font_size {
            config.terminal.font_size = self.terminal.font_size;
        }
        if self.view.view_mode != baseline.view.view_mode {
            config.view.view_mode = self.view.view_mode;
        }
        if self.view.recent.limit != baseline.view.recent.limit {
            config.view.recent.limit = self.view.recent.limit;
        }
        if self.view.recent.enabled != baseline.view.recent.enabled {
            config.view.recent.enabled = self.view.recent.enabled;
        }
        if self.view.remember_tab_state != baseline.view.remember_tab_state {
            config.view.remember_tab_state = self.view.remember_tab_state;
        }
        if self.view.file_date_format != baseline.view.file_date_format {
            config.view.file_date_format = self.view.file_date_format;
        }
        if self.view.use_gnome_thumbnail_factory != baseline.view.use_gnome_thumbnail_factory {
            config.view.use_gnome_thumbnail_factory = self.view.use_gnome_thumbnail_factory;
        }
        if self.blank_double_click != baseline.blank_double_click {
            config.actions.blank_double_click = self.blank_double_click;
        }
        if self.middle_click_folder != baseline.middle_click_folder {
            config.actions.middle_click_folder = self.middle_click_folder;
        }
        if self.middle_click_tab != baseline.middle_click_tab {
            config.actions.middle_click_tab = self.middle_click_tab;
        }
        if self.extract_archives_on_activation != baseline.extract_archives_on_activation {
            config.operations.extract_archives_on_activation = self.extract_archives_on_activation;
        }
        if self.duplicate_on_same_directory_paste != baseline.duplicate_on_same_directory_paste {
            config.operations.duplicate_on_same_directory_paste =
                self.duplicate_on_same_directory_paste;
        }
    }
}

/// 设置窗口持有自己的草稿，只有保存成功才更新文件管理器。
pub(super) struct Preferences {
    owner: WeakEntity<App>,
    baseline: PreferenceValues,
    saving: bool,
    focus: FocusHandle,
    page: Page,
    menu_scope: MenuScope,
    script_editor: Option<scripts::Editor>,
    font_controls: appearance::FontControls,
    draft: PreferenceValues,
    /// 正在录制的动作下标和绑定下标。绑定下标等于现有数量时追加。
    recording: Option<(usize, usize)>,
    shortcut_focus: FocusHandle,
    /// 快捷键页顶部的搜索词。
    shortcut_search: Entity<InputState>,
    /// 按键查找模式：下一次按键写入搜索框而不是当作输入。
    search_capture: bool,
    /// 录制/按键查找时当前按住的修饰键，用于录制槽里的实时预览。
    held_modifiers: Vec<&'static str>,
    choosing_path: bool,
    terminal_background: Entity<InputState>,
    #[cfg(target_os = "linux")]
    cache_status: CacheStatus,
    #[cfg(target_os = "linux")]
    handler: general::Handler,
    error: Option<String>,
    save_error: Option<String>,
    save_error_timeout: Option<Task<()>>,
}

impl App {
    pub(super) fn open_preferences(&mut self, cx: &mut Context<Self>) {
        if self.preferences_opening {
            return;
        }
        if let Some(handle) = self.preferences.map(AnyWindowHandle::from)
            && cx.windows().contains(&handle)
        {
            // 窗口正在处理事件时可能暂时不可更新，等本轮事件结束再激活。
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, _| {
                    if !window.is_window_active() {
                        window.activate_window();
                    }
                });
            });
            return;
        }
        self.preferences = None;

        let owner = cx.entity();
        let window_owner = owner.clone();
        let baseline = PreferenceValues::from(&cx.global::<ActivePreferences>().0);
        let options = WindowOptions {
            app_id: Some(APP_ID.into()),
            window_bounds: Some(WindowBounds::centered(None, size(px(820.), px(580.)), cx)),
            window_min_size: Some(size(px(640.), px(460.))),
            titlebar: Some(TitlebarOptions {
                title: Some(tr!("preferences.ktfm_preferences").into()),
                ..TitleBar::title_bar_options()
            }),
            window_background: WindowBackgroundAppearance::Transparent,
            window_decorations: Some(WindowDecorations::Client),
            ..TitleBar::window_options()
        };
        self.preferences_opening = true;
        let request = cx.open_window(options, move |window, cx| {
            let handle = window.window_handle();
            cx.new(|cx| {
                cx.observe_global_in::<crate::i18n::LanguageChanged>(
                    window,
                    |this: &mut Preferences, window, cx| {
                        window.set_window_title(tr!("preferences.ktfm_preferences"));
                        this.font_controls
                            .sync_families(&this.draft.fonts, true, window, cx);
                        cx.notify();
                    },
                )
                .detach();
                cx.observe_global::<ActivePreferences>(|this: &mut Preferences, cx| {
                    let general = &cx.global::<ActivePreferences>().0.general;
                    let theme = general.theme;
                    if this.baseline.general.language != general.language {
                        if this.draft.general.language == this.baseline.general.language {
                            this.draft.general.language = general.language;
                        }
                        this.baseline.general.language = general.language;
                        cx.notify();
                    }
                    if this.baseline.general.theme != theme {
                        if this.draft.general.theme == this.baseline.general.theme {
                            this.draft.general.theme = theme;
                        }
                        this.baseline.general.theme = theme;
                        cx.notify();
                    }
                })
                .detach();
                cx.observe_release(&window_owner, move |_, _, cx| {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                })
                .detach();

                let focus = cx.focus_handle();
                window.focus(&focus, cx);
                let shortcut_focus = cx.focus_handle();
                cx.on_focus_out(
                    &shortcut_focus,
                    window,
                    |this: &mut Preferences, _, _, cx| {
                        this.search_capture = false;
                        this.held_modifiers.clear();
                        if this.recording.take().is_some() {
                            cx.notify();
                        }
                    },
                )
                .detach();
                let terminal_background = cx.new(|cx| {
                    InputState::new(window, cx).default_value(baseline.terminal.background.clone())
                });
                let shortcut_search =
                    cx.new(|cx| crate::i18n::input("preferences.shortcut_search_hint", window, cx));
                cx.subscribe_in(
                    &shortcut_search,
                    window,
                    |_: &mut Preferences,
                     _: &Entity<InputState>,
                     event: &InputEvent,
                     _: &mut Window,
                     cx: &mut Context<Preferences>| {
                        if matches!(event, InputEvent::Change) {
                            cx.notify();
                        }
                    },
                )
                .detach();
                cx.subscribe_in(
                    &terminal_background,
                    window,
                    |this: &mut Preferences, input, event, window, cx| {
                        if !matches!(event, InputEvent::Change) || this.embedded_disabled() {
                            return;
                        }
                        let value = input.read(cx).value().trim().to_owned();
                        if parse_background(&value).is_none() {
                            this.error = Some(
                                tr!("preferences.use_rrggbb_for_the_terminal_background").into(),
                            );
                            cx.notify();
                            return;
                        }
                        this.change(window, cx, |draft| draft.terminal.background = value);
                    },
                )
                .detach();

                Preferences::load_font_choices(cx);
                #[cfg(target_os = "linux")]
                cx.observe_global::<Desktop>(|_, cx| cx.notify()).detach();
                Preferences {
                    font_controls: appearance::FontControls::new(&baseline.fonts, window, cx),
                    owner: owner.downgrade(),
                    draft: baseline.clone(),
                    baseline,
                    saving: false,
                    focus,
                    page: Page::General,
                    #[cfg(target_os = "linux")]
                    handler: Preferences::query_handler(false, cx),
                    menu_scope: MenuScope::default(),
                    script_editor: None,
                    shortcut_search,
                    shortcut_focus,
                    search_capture: false,
                    recording: None,
                    held_modifiers: Vec::new(),
                    choosing_path: false,
                    terminal_background,
                    #[cfg(target_os = "linux")]
                    cache_status: CacheStatus::Idle,
                    error: None,
                    save_error: None,
                    save_error_timeout: None,
                }
            })
        });
        cx.spawn(async move |owner, cx| match request.await {
            Ok(handle) => {
                let _ = owner.update(cx, |this, _| {
                    this.preferences = Some(handle);
                    this.preferences_opening = false;
                });
            }
            Err(error) => {
                let _ = owner.update(cx, |this, cx| {
                    this.preferences_opening = false;
                    this.workspace_error =
                        Some(tr!("preferences.could_not_open_preferences", error = error));
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

pub(super) fn save_theme_preference(theme: ThemePreference, cx: &mut Context<App>) {
    let owner = cx.weak_entity();
    IoQueue::submit(
        cx,
        move || {
            AppConfig::update_file(|config| {
                config.general.theme = theme;
                Ok(())
            })
        },
        move |result, cx| match result {
            Ok(_) => {
                if cx.global::<ActivePreferences>().0.general.theme != theme {
                    cx.global_mut::<ActivePreferences>().0.general.theme = theme;
                    apply_theme(theme, cx.window_appearance(), cx);
                }
            }
            Err(error) => {
                let _ = owner.update(cx, |app, cx| {
                    app.workspace_error =
                        Some(tr!("preferences.could_not_save_theme", error = error));
                    cx.notify();
                });
            }
        },
    );
}

fn install_preferences(config: AppConfig, cx: &mut gpui_kit::App) -> Result<(), String> {
    if config.shortcuts != cx.global::<ActivePreferences>().0.shortcuts {
        validate(&config.shortcuts)?;
        // 先解绑旧键再绑新键，避免同一动作同时挂着两个键。
        // 校验通过后再改动当前窗口的键位。
        let old = cx.global::<ActivePreferences>().0.shortcuts.clone();
        unbind_all(&old, cx);
        bind_all(&config.shortcuts, cx)?;
    }
    if config.general.language != cx.global::<ActivePreferences>().0.general.language {
        crate::i18n::apply(config.general.language, cx);
    }
    if config.general.theme != cx.global::<ActivePreferences>().0.general.theme {
        apply_theme(config.general.theme, cx.window_appearance(), cx);
    }
    if config.fonts != cx.global::<ActivePreferences>().0.fonts {
        apply_fonts(&config.fonts, cx);
    }
    #[cfg(target_os = "linux")]
    if config.general.file_manager_service
        != cx
            .global::<ActivePreferences>()
            .0
            .general
            .file_manager_service
    {
        desktop::listen(config.general.file_manager_service, cx);
    }
    cx.set_global(ActivePreferences(config));
    Ok(())
}

impl Preferences {
    fn dismiss_notice(&mut self) -> bool {
        if self.error.take().is_some() {
            return true;
        }
        self.clear_save_error()
    }

    fn clear_save_error(&mut self) -> bool {
        self.save_error_timeout = None;
        self.save_error.take().is_some()
    }

    fn show_save_error(&mut self, error: String, cx: &mut Context<Self>) {
        self.save_error = Some(error);
        let timer = cx.background_executor().timer(SAVE_ERROR_DURATION);
        self.save_error_timeout = Some(cx.spawn(async move |preferences, cx| {
            timer.await;
            let _ = preferences.update(cx, |this, cx| {
                this.clear_save_error();
                cx.notify();
            });
        }));
    }

    fn busy(&self) -> bool {
        self.saving || self.choosing_path
    }

    fn change(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        update: impl FnOnce(&mut PreferenceValues),
    ) {
        if !self.busy() {
            update(&mut self.draft);
            self.save(window, cx);
        }
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.error = None;
        let mut draft = self.draft.clone();
        let baseline = self.baseline.clone();
        if draft == baseline {
            cx.notify();
            return;
        }
        let handle = window.window_handle().downcast::<Self>();
        let owner = self.owner.clone();
        let scripts_changed = draft.custom_actions != baseline.custom_actions;
        let submitted_menus = draft.context_menus.clone();
        let update_mode = draft.view.view_mode != baseline.view.view_mode;
        self.saving = true;
        IoQueue::submit(
            cx,
            move || {
                let program = &draft.terminal.external_program;
                if *program != baseline.terminal.external_program
                    && !program.is_empty()
                    && sys::opener::split_command(program)
                        .and_then(|(name, _)| sys::opener::resolve_executable(&name))
                        .is_none()
                {
                    return Err(settings::Error::InvalidExternalTerminal(program.clone()));
                }
                if scripts_changed {
                    for script in &draft.custom_actions {
                        if script.enabled && !baseline.custom_actions.contains(script) {
                            sys::scripts::resolve(&script.command)?;
                        }
                    }
                }
                AppConfig::update_file(|config| {
                    if scripts_changed {
                        draft.custom_actions = settings::config::scripts::merge(
                            &baseline.custom_actions,
                            &draft.custom_actions,
                            &config.custom_actions,
                        )
                        .ok_or_else(|| {
                            settings::Error::ScriptsChanged(config.custom_actions.clone())
                        })?;
                    }
                    draft.merge_into(baseline, config);
                    validate(&config.shortcuts).map_err(settings::Error::InvalidShortcuts)
                })
            },
            move |result, cx| {
                let conflict = if let Err(settings::Error::ScriptsChanged(latest)) = &result {
                    cx.global_mut::<ActivePreferences>()
                        .0
                        .custom_actions
                        .clone_from(latest);
                    Some(latest.clone())
                } else {
                    None
                };
                let result = result
                    .map_err(crate::i18n::settings_error)
                    .and_then(|config| {
                        let saved = PreferenceValues::from(&config);
                        install_preferences(config, cx)?;
                        let _ = owner.update(cx, |owner, cx| {
                            if update_mode {
                                owner.set_view_mode(saved.view.view_mode, cx);
                            }
                        });
                        Ok(saved)
                    });
                if let Some(handle) = handle {
                    let _ = handle.update(cx, |this, window, cx| {
                        this.saving = false;
                        if let Some(latest) = conflict {
                            if let Some(editor) = &mut this.script_editor {
                                editor.rebase(&latest);
                            }
                            this.baseline.custom_actions = latest;
                        }
                        let submitted_background = this.draft.terminal.background.clone();
                        let saved = match result {
                            Ok(saved) => {
                                if scripts_changed {
                                    this.script_editor = None;
                                }
                                this.clear_save_error();
                                this.baseline = saved;
                                Some(&this.baseline.context_menus)
                            }
                            Err(error) => {
                                this.show_save_error(error, cx);
                                None
                            }
                        };
                        let menus = context_menu::reconcile_save(
                            std::mem::take(&mut this.draft.context_menus),
                            &submitted_menus,
                            saved,
                        );
                        this.draft = this.baseline.clone();
                        this.draft.context_menus = menus;
                        this.font_controls.sync(&this.draft.fonts, window, cx);
                        let background = &this.draft.terminal.background;
                        if *background != submitted_background
                            && this.terminal_background.read(cx).value().trim()
                                == submitted_background
                        {
                            this.terminal_background.update(cx, |input, cx| {
                                input.set_value(background.clone(), window, cx);
                            });
                        }
                        if saved.is_none()
                            || this.draft.context_menus == this.baseline.context_menus
                        {
                            cx.notify();
                        } else {
                            this.save(window, cx);
                        }
                    });
                }
            },
        );
        cx.notify();
    }

    fn sidebar(&self, radius: Pixels, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let palette = preferences_palette(cx.theme().mode);
        v_flex()
            .w(PREFERENCES_SIDEBAR_WIDTH)
            .flex_shrink_0()
            .px_3()
            .py_4()
            .gap_1()
            .rounded_bl(radius)
            .bg(palette.sidebar)
            .border_r_1()
            .border_color(palette.border)
            .children(Page::ALL.iter().copied().map(|page| {
                let (label, icon) = page.appearance();
                let active = self.page == page;
                h_flex()
                    .id(("preferences-page", page as usize))
                    .role(Role::Tab)
                    .aria_selected(active)
                    .h_9()
                    .gap_2()
                    .px_3()
                    .rounded_md()
                    .cursor_pointer()
                    .when(active, |row| {
                        row.bg(palette.selected)
                            .text_color(palette.selected_text)
                            .font_semibold()
                    })
                    .when(!active, |row| row.hover(|style| style.bg(palette.hover)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.page = page;
                        #[cfg(target_os = "linux")]
                        if page == Page::General
                            && !matches!(this.handler, general::Handler::Loading)
                        {
                            this.handler = Self::query_handler(false, cx);
                        }
                        #[cfg(target_os = "linux")]
                        if page == Page::Cache {
                            this.update_thumbnail_cache(false, cx);
                        }
                        window.focus(&this.focus, cx);
                        cx.notify();
                    }))
                    .child(Icon::new(icon).size(px(17.)))
                    .child(div().text_sm().child(label))
            }))
    }

    fn view_page(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        v_flex()
            .gap_3()
            .child(preference_row(
                tr!("preferences.view_mode"),
                preference_segments(
                    cx,
                    [
                        (ViewMode::List, "view-list", tr!("preferences.list")),
                        (ViewMode::Grid, "view-grid", tr!("preferences.grid")),
                    ]
                    .into_iter()
                    .map(|(mode, id, label)| {
                        preference_choice(id, label, self.draft.view.view_mode == mode, cx)
                            .disabled(self.busy())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.change(window, cx, |draft| draft.view.view_mode = mode);
                            }))
                    }),
                ),
            ))
            .child(self.view_switch(
                "remember-recent",
                tr!("preferences.remember_recent_files_and_folders_cleared"),
                self.draft.view.recent.enabled,
                |view, checked| view.recent.enabled = checked,
                cx,
            ))
            .when(self.draft.view.recent.enabled, |panel| {
                let limit = self.draft.view.recent.capacity();
                panel.child(preference_row(
                    tr!("preferences.recent_items_limit"),
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("recent-less")
                                .small()
                                .label("−")
                                .disabled(self.busy() || limit <= 1)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.change(window, cx, |draft| {
                                        draft.view.recent.limit = limit.saturating_sub(1).max(1)
                                    })
                                })),
                        )
                        .child(div().text_center().w(px(40.)).child(limit.to_string()))
                        .child(
                            Button::new("recent-more")
                                .small()
                                .label("+")
                                .disabled(self.busy() || limit >= 100)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.change(window, cx, |draft| {
                                        draft.view.recent.limit = (limit + 1).min(100)
                                    })
                                })),
                        ),
                ))
            })
            .child(self.view_switch(
                "remember-tab-state",
                tr!("preferences.keep_browsing_state_when_switching_tabs"),
                self.draft.view.remember_tab_state,
                |view, checked| view.remember_tab_state = checked,
                cx,
            ))
            .child(self.view_switch(
                "use-gnome-thumbnail-factory",
                tr!("preferences.use_gnome_thumbnail_factory"),
                self.draft.view.use_gnome_thumbnail_factory,
                |view, checked| view.use_gnome_thumbnail_factory = checked,
                cx,
            ))
            .child(preference_row(
                tr!("preferences.date_and_time_format"),
                preference_segments(
                    cx,
                    [
                        (
                            FileDateFormat::Simple,
                            "date-simple",
                            tr!("preferences.simple"),
                        ),
                        (
                            FileDateFormat::Detailed,
                            "date-detailed",
                            tr!("preferences.detailed"),
                        ),
                    ]
                    .into_iter()
                    .map(|(format, id, label)| {
                        preference_choice(id, label, self.draft.view.file_date_format == format, cx)
                            .disabled(self.busy())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.change(window, cx, |draft| {
                                    draft.view.file_date_format = format
                                });
                            }))
                    }),
                ),
            ))
    }

    fn view_switch(
        &self,
        id: &'static str,
        label: &'static str,
        checked: bool,
        update: fn(&mut ViewConfig, bool),
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        preference_row(
            label,
            Switch::new(id)
                .accessibility_label(label)
                .color(rgb(if cx.theme().mode.is_dark() {
                    0x767676
                } else {
                    0x454340
                }))
                .checked(checked)
                .disabled(self.busy())
                .on_change(cx.listener(move |this, checked: &bool, window, cx| {
                    this.change(window, cx, |draft| update(&mut draft.view, *checked));
                })),
        )
    }

    fn behavior_page(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        v_flex()
            .gap_3()
            .when(cfg!(target_os = "linux"), |page| {
                let label = tr!("preferences.when_opening_archives");
                page.child(preference_row(
                    label,
                    preference_segments(
                        cx,
                        [
                            (
                                "archive-activate-extract",
                                tr!("preferences.extract_here"),
                                true,
                            ),
                            (
                                "archive-activate-open",
                                tr!("preferences.open_with_default_app"),
                                false,
                            ),
                        ]
                        .into_iter()
                        .map(|(id, title, extract)| {
                            preference_choice(
                                id,
                                title,
                                self.draft.extract_archives_on_activation == extract,
                                cx,
                            )
                            .disabled(self.busy())
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.change(window, cx, |draft| {
                                        draft.extract_archives_on_activation = extract;
                                    });
                                },
                            ))
                        }),
                    ),
                ))
            })
            .child(preference_row(
                tr!("preferences.paste_into_original_folder"),
                preference_segments(
                    cx,
                    [
                        (
                            "same-directory-paste-duplicate",
                            tr!("file.duplicate"),
                            true,
                        ),
                        (
                            "same-directory-paste-skip",
                            tr!("preferences.do_nothing"),
                            false,
                        ),
                    ]
                    .into_iter()
                    .map(|(id, label, duplicate)| {
                        preference_choice(
                            id,
                            label,
                            self.draft.duplicate_on_same_directory_paste == duplicate,
                            cx,
                        )
                        .disabled(self.busy())
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.change(window, cx, |draft| {
                                    draft.duplicate_on_same_directory_paste = duplicate;
                                });
                            },
                        ))
                    }),
                ),
            ))
            .child(preference_row(
                tr!("preferences.double_click_empty_space"),
                preference_segments(
                    cx,
                    [
                        (
                            "blank-double-click-up",
                            tr!("preferences.go_up"),
                            BlankDoubleClickAction::GoUp,
                        ),
                        (
                            "blank-double-click-refresh",
                            tr!("preferences.refresh"),
                            BlankDoubleClickAction::Refresh,
                        ),
                        (
                            "blank-double-click-none",
                            tr!("preferences.do_nothing"),
                            BlankDoubleClickAction::None,
                        ),
                    ]
                    .into_iter()
                    .map(|(id, label, action)| {
                        preference_choice(id, label, self.draft.blank_double_click == action, cx)
                            .disabled(self.busy())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.change(window, cx, |draft| draft.blank_double_click = action);
                            }))
                    }),
                ),
            ))
            .child(preference_row(
                tr!("preferences.middle_click_tab"),
                preference_segments(
                    cx,
                    [
                        (
                            "middle-click-close",
                            tr!("common.close"),
                            TabMiddleClickAction::CloseTab,
                        ),
                        (
                            "middle-click-copy",
                            tr!("file.copy"),
                            TabMiddleClickAction::CopyTab,
                        ),
                        (
                            "middle-click-none",
                            tr!("preferences.do_nothing"),
                            TabMiddleClickAction::None,
                        ),
                    ]
                    .into_iter()
                    .map(|(id, label, action)| {
                        preference_choice(id, label, self.draft.middle_click_tab == action, cx)
                            .disabled(self.busy())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.change(window, cx, |draft| draft.middle_click_tab = action);
                            }))
                    }),
                ),
            ))
            .child(preference_row(
                tr!("preferences.middle_click_folder"),
                preference_segments(
                    cx,
                    [
                        (
                            "folder-middle-click-tab",
                            tr!("preferences.new_tab"),
                            FolderMiddleClickAction::OpenInNewTab,
                        ),
                        (
                            "folder-middle-click-window",
                            tr!("preferences.new_window"),
                            FolderMiddleClickAction::OpenInNewWindow,
                        ),
                        (
                            "folder-middle-click-none",
                            tr!("preferences.do_nothing"),
                            FolderMiddleClickAction::None,
                        ),
                    ]
                    .into_iter()
                    .map(|(id, label, action)| {
                        preference_choice(id, label, self.draft.middle_click_folder == action, cx)
                            .disabled(self.busy())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.change(window, cx, |draft| draft.middle_click_folder = action);
                            }))
                    }),
                ),
            ))
    }

    fn about_page(&self, cx: &gpui_kit::App) -> impl IntoElement + use<> {
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .gap_2()
                    .child(img(APP_ICON.clone()).size(px(24.)))
                    .child(div().text_xl().font_semibold().child("ktfm")),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(tr!(
                        "preferences.version",
                        value = env!("CARGO_PKG_VERSION")
                    )),
            )
            .child(
                Button::new("project-source")
                    .ghost()
                    .label(tr!("preferences.view_source"))
                    .on_click(|_, _, cx| cx.open_url("https://github.com/kamiertop/ktfm")),
            )
    }
}

impl Render for Preferences {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        window.set_rem_size(cx.theme().font_size);
        let square = window.is_maximized()
            || window.is_fullscreen()
            || matches!(window.window_decorations(), Decorations::Client { tiling } if tiling.is_tiled());
        let radius = if square { px(0.) } else { WINDOW_RADIUS };
        let theme = cx.theme();
        let palette = preferences_palette(theme.mode);
        let font_family = theme.font_family.clone();
        let (foreground, danger) = (theme.foreground, theme.danger);
        let notice = self
            .error
            .as_ref()
            .map(|error| (tr!("preferences.preferences_notice"), error))
            .or_else(|| {
                self.save_error
                    .as_ref()
                    .map(|error| (tr!("preferences.could_not_save_preferences"), error))
            })
            .map(|(title, error)| (title, error.clone()));
        let (title, _) = self.page.appearance();
        let content = match self.page {
            Page::General => self.general_page(cx).into_any_element(),
            Page::Appearance => self.appearance_page(cx).into_any_element(),
            Page::View => self.view_page(cx).into_any_element(),
            Page::Behavior => self.behavior_page(cx).into_any_element(),
            Page::Terminal => self.terminal_page(cx).into_any_element(),
            Page::Shortcuts => self.shortcuts_page(cx).into_any_element(),
            Page::Scripts => self.scripts_page(cx).into_any_element(),
            Page::ContextMenus => self.context_menu_page(cx).into_any_element(),
            #[cfg(target_os = "linux")]
            Page::Cache => self.cache_page(cx).into_any_element(),
            Page::About => self.about_page(cx).into_any_element(),
        };

        let panel = v_flex()
            .id((ElementId::from("preferences-content"), title))
            .flex_1()
            .min_h_0()
            .px_6()
            .py_5()
            .child(content);
        let panel = if self.page == Page::ContextMenus {
            panel.into_any_element()
        } else {
            panel.overflow_y_scrollbar().into_any_element()
        };

        v_flex()
            .id("preferences-window")
            .font_family(font_family)
            .relative()
            .size_full()
            .rounded(radius)
            .bg(palette.background)
            .text_color(foreground)
            .when(!square, |frame| {
                frame.border_1().border_color(palette.border)
            })
            .track_focus(&self.focus)
            .capture_key_down(cx.listener(Self::handle_shortcut_key))
            .capture_any_mouse_down(cx.listener(Self::handle_shortcut_mouse))
            // 录制与按键查找时刷新按住的修饰键，用于录制槽的实时预览。
            .on_modifiers_changed(cx.listener(Self::update_held_modifiers))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key != "escape" {
                    return;
                }
                // Esc 退出当前交互，不关闭设置窗口。
                if this.recording.is_some() || this.search_capture || this.saving {
                    cx.stop_propagation();
                    return;
                }
                if this.page == Page::Scripts && this.script_editor.take().is_some() {
                    this.error = None;
                    window.focus(&this.focus, cx);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                // 搜索框聚焦时 Esc 只清空搜索词，不关闭窗口。
                if this
                    .shortcut_search
                    .read(cx)
                    .focus_handle(cx)
                    .contains_focused(window, cx)
                {
                    if !this.shortcut_search.read(cx).value().trim().is_empty() {
                        this.shortcut_search
                            .update(cx, |input, cx| input.set_value("", window, cx));
                    }
                    cx.stop_propagation();
                    return;
                }
                // 焦点离开搜索框后，Esc 仍可清空搜索词。
                if !this.shortcut_search.read(cx).value().trim().is_empty() {
                    this.shortcut_search
                        .update(cx, |input, cx| input.set_value("", window, cx));
                    cx.stop_propagation();
                    return;
                }
                if this.dismiss_notice() {
                    cx.notify();
                }
                cx.stop_propagation();
            }))
            .child(
                div()
                    .id("shortcut-recorder-focus")
                    .absolute()
                    .track_focus(&self.shortcut_focus),
            )
            .child(preferences_title_bar(
                radius,
                PREFERENCES_SIDEBAR_WIDTH,
                window,
                cx,
            ))
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .child(self.sidebar(radius, cx))
                    .child(v_flex().flex_1().min_w_0().min_h_0().child(panel)),
            )
            .when_some(notice, |frame, (title, message)| {
                frame.child(
                    popup_surface("preferences-error", cx)
                        .absolute()
                        .bottom_4()
                        .right_4()
                        .w(px(336.))
                        .flex()
                        .items_start()
                        .gap_3()
                        .px_4()
                        .py_3()
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_1()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_semibold()
                                        .text_color(danger)
                                        .child(title),
                                )
                                .child(div().text_sm().whitespace_normal().child(message)),
                        )
                        .child(
                            Button::new("dismiss-preferences-error")
                                .ghost()
                                .small()
                                .label(tr!("common.close"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.dismiss_notice();
                                    cx.notify();
                                })),
                        ),
                )
            })
            .when(
                !square
                    && window.is_resizable()
                    && matches!(window.window_decorations(), Decorations::Client { .. }),
                |frame| frame.children(window_resize::handles()),
            )
    }
}

fn preference_segments(
    cx: &gpui_kit::App,
    choices: impl IntoIterator<Item = Button>,
) -> impl IntoElement {
    let (track, border) = if cx.theme().mode.is_dark() {
        (0x232b2e, 0x47565b)
    } else {
        (0xe9eff0, 0xcbd8da)
    };
    crate::components::button_group(rgb(border))
        .bg(rgb(track))
        .children(choices)
}

fn preference_choice(
    id: &'static str,
    label: &'static str,
    selected: bool,
    cx: &gpui_kit::App,
) -> Button {
    let (background, foreground, muted) = if cx.theme().mode.is_dark() {
        (0x465457, 0xffffff, 0xc5d0d2)
    } else {
        (0xffffff, 0x172426, 0x46585b)
    };
    Button::new(id)
        .ghost()
        .label(label)
        .small()
        .h_7()
        .px_3()
        .rounded(px(0.))
        .text_color(rgb(if selected { foreground } else { muted }))
        .font_weight(if selected {
            FontWeight::BOLD
        } else {
            FontWeight::NORMAL
        })
        .when(selected, |button| button.bg(rgb(background)))
        .selected(selected)
        .toggled(selected)
}

fn preference_row(label: &'static str, control: impl IntoElement) -> impl IntoElement {
    h_flex()
        .min_h_10()
        .items_center()
        .justify_between()
        .gap_3()
        .child(div().text_sm().child(label))
        .child(control)
}

#[cfg(test)]
mod tests {
    use settings::config::general::StartupBehavior;

    use super::{AppConfig, BlankDoubleClickAction, PreferenceValues, ThemePreference, ViewMode};

    #[test]
    fn general_settings_are_opt_in_and_merge_independently() {
        let mut config = AppConfig::default();
        let baseline = PreferenceValues::from(&config);
        assert!(!baseline.general.check_updates && !baseline.general.file_manager_service);
        let mut draft = baseline.clone();
        draft.general.file_manager_service = true;
        config.general.check_updates = true;
        draft.merge_into(baseline, &mut config);
        assert!(config.general.check_updates && config.general.file_manager_service);
    }

    #[test]
    fn preference_draft_does_not_overwrite_unedited_fields() {
        let mut baseline = PreferenceValues::from(&AppConfig::default());
        baseline.blank_double_click = BlankDoubleClickAction::GoUp;
        let mut draft = baseline.clone();
        draft.view.recent.enabled = true;
        let mut latest = AppConfig::default();
        latest.general.theme = ThemePreference::Dark;
        latest.general.startup_behavior = StartupBehavior::OpenSpecifiedDir("/tmp".into());
        latest.shortcuts.new_tab = vec!["ctrl-shift-t".into(), "f11".into()];
        latest.view.view_mode = ViewMode::Grid;
        latest.actions.blank_double_click = BlankDoubleClickAction::Refresh;
        latest.operations.duplicate_on_same_directory_paste = false;

        draft.merge_into(baseline, &mut latest);

        assert_eq!(latest.shortcuts.new_tab.as_slice(), ["ctrl-shift-t", "f11"]);
        assert_eq!(latest.general.theme, ThemePreference::Dark);
        assert_eq!(
            latest.general.startup_behavior,
            StartupBehavior::OpenSpecifiedDir("/tmp".into())
        );
        assert_eq!(latest.view.view_mode, ViewMode::Grid);
        assert!(latest.view.recent.enabled);
        assert!(!latest.operations.duplicate_on_same_directory_paste);
        assert_eq!(
            latest.actions.blank_double_click,
            BlankDoubleClickAction::Refresh
        );
    }

    #[test]
    fn script_settings_preserve_external_changes_when_untouched() {
        let mut config = AppConfig::default();
        let baseline = PreferenceValues::from(&config);
        config.custom_actions.push(super::CustomAction {
            name: "编辑".into(),
            command: "code".into(),
            ..super::CustomAction::default()
        });
        baseline.clone().merge_into(baseline, &mut config);
        assert_eq!(config.custom_actions.len(), 1);
        let baseline = PreferenceValues::from(&config);
        let mut draft = baseline.clone();
        draft.custom_actions[0].enabled = false;
        draft.merge_into(baseline, &mut config);
        assert!(!config.custom_actions[0].enabled);
    }

    #[test]
    fn language_changes_merge_independently() {
        use settings::config::general::LanguagePreference;
        let mut config = AppConfig::default();
        let baseline = PreferenceValues::from(&config);
        config.general.language = LanguagePreference::English;
        baseline.clone().merge_into(baseline.clone(), &mut config);
        assert_eq!(config.general.language, LanguagePreference::English);
        let mut draft = baseline.clone();
        draft.general.language = LanguagePreference::ChineseSimplified;
        draft.merge_into(baseline, &mut config);
        assert_eq!(
            config.general.language,
            LanguagePreference::ChineseSimplified
        );
    }

    #[test]
    fn preference_draft_saves_a_changed_theme() {
        let mut config = AppConfig::default();
        let baseline = PreferenceValues::from(&config);
        let mut draft = baseline.clone();
        draft.general.theme = ThemePreference::Light;
        config.general.theme = ThemePreference::Dark;

        draft.merge_into(baseline, &mut config);

        assert_eq!(config.general.theme, ThemePreference::Light);
    }
}
