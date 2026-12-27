use std::rc::Rc;
use std::sync::OnceLock;

use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme, Theme, ThemeMode};
use gpui_kit::{App, Global, Hsla, Pixels, SharedString, TextSystem, WindowAppearance, px, rgb};
use settings::config::font::FontConfig;
use settings::config::general::ThemePreference;

pub const APP_ID: &str = "io.github.kamiertop.ktfm";

pub const WINDOW_WIDTH: Pixels = px(1200.);
pub const WINDOW_HEIGHT: Pixels = px(900.);
// 给单行标题栏里的搜索输入和匹配按钮留出空间。
pub const MIN_WINDOW_WIDTH: Pixels = px(880.);
pub const MIN_WINDOW_HEIGHT: Pixels = px(400.);
pub const TITLE_BAR_HEIGHT: Pixels = px(48.);
pub const NAVIGATION_LEFT_INSET: Pixels = px(4.);
pub const TITLE_ICON_SIZE: Pixels = px(18.);
pub const SIDEBAR_WIDTH: Pixels = px(160.);
pub const SIDEBAR_MIN_WIDTH: Pixels = SIDEBAR_WIDTH;
pub const SIDEBAR_MAX_WIDTH: Pixels = px(420.);
pub const SIDEBAR_ICON_SIZE: Pixels = px(18.);
const SIDEBAR_DIVIDER_LIGHT: u32 = 0xcbd6e3;
const SIDEBAR_DIVIDER_DARK: u32 = 0x38404c;

pub const WINDOW_RADIUS: Pixels = px(18.);
pub const WINDOW_RESIZE_EDGE: Pixels = px(5.);
pub const WINDOW_RESIZE_CORNER: Pixels = px(12.);

struct Palette {
    sidebar: &'static str,
    selection: &'static str,
    hover: &'static str,
    accent: &'static str,
    table_header: &'static str,
    table_column_divider: &'static str,
}

const LIGHT: Palette = Palette {
    sidebar: "#edf3fa",
    selection: "#d4e6fc",
    hover: "#dce7f4",
    accent: "#cbdff7",
    table_header: "#f3f6fa",
    table_column_divider: "#d6dee8",
};

const DARK: Palette = Palette {
    sidebar: "#1e2229",
    selection: "#29476c",
    hover: "#2b333f",
    accent: "#334b69",
    table_header: "#20242b",
    table_column_divider: "#353c47",
};

#[derive(Clone)]
struct DefaultFonts {
    interface: SharedString,
    monospace: SharedString,
}

impl Global for DefaultFonts {}

pub fn font_families(text: &TextSystem) -> &'static [String] {
    static FAMILIES: OnceLock<Vec<String>> = OnceLock::new();
    FAMILIES.get_or_init(|| text.all_font_names())
}

fn installed_family(family: &str, text: &TextSystem) -> Option<SharedString> {
    let family = family.trim();
    if family.is_empty() {
        return None;
    }
    font_families(text)
        .iter()
        .find(|installed| installed.eq_ignore_ascii_case(family))
        .map(|name| SharedString::from(name.clone()))
}

pub fn default_interface_font(cx: &App) -> SharedString {
    let family = &cx.global::<DefaultFonts>().interface;
    let text = cx.text_system();
    if family == ".SystemUIFont" && !font_families(text).is_empty() {
        return text
            .get_font_for_id(text.resolve_font(&gpui_kit::font(family.clone())))
            .map_or_else(|| family.clone(), |font| font.family);
    }
    family.clone()
}

pub fn default_monospace_font(cx: &App) -> &SharedString {
    &cx.global::<DefaultFonts>().monospace
}

pub fn apply_fonts(fonts: &FontConfig, cx: &mut App) {
    let default = cx.global::<DefaultFonts>().clone();
    let interface =
        installed_family(&fonts.interface, cx.text_system()).unwrap_or(default.interface);
    let monospace =
        installed_family(&fonts.monospace, cx.text_system()).unwrap_or(default.monospace);
    let size = f32::from(fonts.resolved_text_size());
    Theme::update(cx, |theme| {
        // 主题切换也从同一份字体设置读取。
        for config in [&mut theme.light_theme, &mut theme.dark_theme] {
            let config = Rc::make_mut(config);
            config.font_family = Some(interface.clone());
            config.mono_font_family = Some(monospace.clone());
            config.font_size = Some(size);
        }
        theme.font_family = interface;
        theme.mono_font_family = monospace;
        theme.font_size = px(size);
    });
}

pub fn install_themes(cx: &mut App) {
    let mode = cx.theme().mode;
    // 保留组件初始化时解析出的真实字体，切换主题时沿用它。
    let resolved_font = cx.theme().font_family.clone();
    Theme::update(cx, |theme| {
        let dark = &mut Rc::make_mut(&mut theme.dark_theme).colors;
        dark.background = Some("#17191d".into());
        dark.foreground = Some("#e6e9ef".into());
        dark.muted = Some("#252a32".into());
        dark.muted_foreground = Some("#aab4c3".into());
        dark.border = Some("#323944".into());
        dark.input = Some("#424b59".into());
        dark.popover = Some("#20242b".into());
        dark.table = dark.background.clone();
        dark.title_bar = Some("#1c2026".into());
        dark.status_bar = dark.title_bar.clone();
        dark.sidebar_border = dark.border.clone();
        let light = &mut Rc::make_mut(&mut theme.light_theme).colors;
        light.title_bar = Some("#f8fafc".into());
        light.status_bar = light.title_bar.clone();
        for (config, palette) in [
            (&mut theme.light_theme, LIGHT),
            (&mut theme.dark_theme, DARK),
        ] {
            let config = Rc::make_mut(config);
            if config
                .font_family
                .as_deref()
                .is_none_or(|family| family == ".SystemUIFont")
                && resolved_font != ".SystemUIFont"
            {
                config.font_family = Some(resolved_font.clone());
            }
            config.colors.sidebar = Some(palette.sidebar.into());
            config.colors.sidebar_accent = Some(palette.selection.into());
            config.colors.sidebar_accent_foreground = config.colors.sidebar_foreground.clone();
            config.colors.list_hover = Some(palette.hover.into());
            config.colors.accent = Some(palette.accent.into());
            config.colors.table_head = Some(palette.table_header.into());
            // DataTable 的列宽手柄使用这个颜色绘制表头竖线。
            config.colors.table_row_border = Some(palette.table_column_divider.into());
        }
    });
    Theme::change(mode, None, cx);
    cx.set_global(DefaultFonts {
        interface: cx.theme().font_family.clone(),
        monospace: cx.theme().mono_font_family.clone(),
    });
}

pub fn apply_theme(preference: ThemePreference, appearance: WindowAppearance, cx: &mut App) {
    let mode = match preference {
        ThemePreference::System => appearance.into(),
        ThemePreference::Light => ThemeMode::Light,
        ThemePreference::Dark => ThemeMode::Dark,
    };
    if mode != cx.theme().mode {
        Theme::change(mode, None, cx);
    }
}

pub fn sidebar_divider_color(mode: ThemeMode) -> Hsla {
    rgb(if mode.is_dark() {
        SIDEBAR_DIVIDER_DARK
    } else {
        SIDEBAR_DIVIDER_LIGHT
    })
    .into()
}

pub fn pane_focus_color(mode: ThemeMode) -> Hsla {
    rgb(if mode.is_dark() { 0x75aff5 } else { 0x367ac9 }).into()
}

pub fn focus_tint_background(theme: &Theme) -> Hsla {
    let accent = pane_focus_color(theme.mode);
    theme
        .background
        .blend(accent.opacity(if theme.mode.is_dark() { 0.24 } else { 0.16 }))
}

pub fn toolbar_border_color(theme: &Theme) -> Hsla {
    if theme.mode.is_dark() {
        theme.border.blend(theme.foreground.opacity(0.08))
    } else {
        theme.border
    }
}

pub fn volume_usage_fill(mode: ThemeMode) -> Hsla {
    rgb(if mode.is_dark() { 0x78aef5 } else { 0x5088cd }).into()
}

pub fn file_selection_color(mode: ThemeMode) -> Hsla {
    rgb(if mode.is_dark() { 0x29476c } else { 0xc8e0fc }).into()
}

pub struct PreferencesPalette {
    pub background: Hsla,
    pub sidebar: Hsla,
    pub border: Hsla,
    pub hover: Hsla,
    pub selected: Hsla,
    pub selected_text: Hsla,
}

pub fn preferences_palette(mode: ThemeMode) -> PreferencesPalette {
    let (background, sidebar, border, hover, selected, selected_text) = if mode.is_dark() {
        (0x171e20, 0x202a29, 0x344341, 0x2c3b38, 0x39564d, 0xf1faf7)
    } else {
        (0xfcfdfd, 0xeff7f4, 0xdbe8e3, 0xe4f0eb, 0xd0e7de, 0x203c34)
    };
    PreferencesPalette {
        background: rgb(background).into(),
        sidebar: rgb(sidebar).into(),
        border: rgb(border).into(),
        hover: rgb(hover).into(),
        selected: rgb(selected).into(),
        selected_text: rgb(selected_text).into(),
    }
}

pub fn icon_color(icon: IconName, mode: ThemeMode) -> Hsla {
    let (light, dark) = match icon {
        IconName::Folder | IconName::Star | IconName::FileArchive => (0x97600d, 0xf2bd68),
        IconName::Images | IconName::Image | IconName::Download => (0x127463, 0x69d6be),
        IconName::Music | IconName::FileMusic | IconName::Tag => (0x7850aa, 0xc7a0f2),
        IconName::Film | IconName::Trash => (0xab455c, 0xf29bad),
        IconName::FileType => (0xb73541, 0xff8e98),
        IconName::Presentation => (0xad4b1e, 0xffab78),
        IconName::FileSpreadsheet => (0x207247, 0x7cdb9c),
        IconName::Table2 => (0x147984, 0x79d9e1),
        _ => (0x3667a3, 0x8cbcf5),
    };
    rgb(if mode.is_dark() { dark } else { light }).into()
}
