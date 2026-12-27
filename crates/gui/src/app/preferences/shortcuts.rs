use gpui_kit::assets::IconName;
use gpui_kit::base::StyledExt as _;
use gpui_kit::component::input::Input;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Icon, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Focusable, Hsla, KeyDownEvent, Keystroke, Modifiers, ModifiersChangedEvent,
    MouseButton, MouseDownEvent, Role, SharedString, Window, div, px,
};
use settings::config::shortcuts::ShortcutConfig;

use super::{Page, Preferences, preference_row};
use crate::app::keymap::{
    SHORTCUTS, ShortcutEntry, ShortcutGroup, ShortcutScope, mouse_binding, mouse_binding_label,
    parse_shortcut, shortcut_os, validate,
};
use crate::style::preferences_palette;

impl Preferences {
    /// 快捷键页的统一按键入口：录制改键、按键查找，以及搜索框聚焦时
    /// 直接按下组合键查找。修饰键的实时预览由 [`Self::update_held_modifiers`] 维护。
    pub(super) fn handle_shortcut_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke;
        let trap_focused = self.shortcut_focus.is_focused(window);
        let input_focused = self
            .shortcut_search
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx);
        if !trap_focused && !input_focused {
            return;
        }
        // 纯修饰键的按下/抬起不结束捕获，预览交给 modifiers 变化回调。
        if key.is_modifier_key() {
            if trap_focused {
                cx.stop_propagation();
            }
            return;
        }

        // 焦点在捕获层：录制或查找期间所有按键在此终结。
        if trap_focused {
            if !self.search_capture && self.recording.is_none() {
                // 空闲的捕获层按 Esc 退回主焦点，其余按键放行。
                if key.key == "escape" && !key.modifiers.modified() {
                    cx.stop_propagation();
                    window.focus(&self.focus, cx);
                }
                return;
            }
            cx.stop_propagation();
            if event.is_held {
                return;
            }

            // 按键查找：把按下的任意按键写入搜索框，Esc 取消。
            if self.search_capture {
                if key.key == "escape" && !key.modifiers.modified() {
                    self.search_capture = false;
                } else {
                    let value = key.unparse(shortcut_os());
                    self.shortcut_search
                        .update(cx, |input, cx| input.set_value(value, window, cx));
                    self.search_capture = false;
                }
                self.held_modifiers.clear();
                self.focus_after_capture(window, cx);
                cx.notify();
                return;
            }

            if self.recording.is_none() || self.busy() {
                return;
            }
            self.held_modifiers.clear();
            if key.key == "escape" && !key.modifiers.modified() {
                self.recording = None;
                self.error = None;
                self.focus_after_capture(window, cx);
                cx.notify();
            } else {
                let value = (key.key != "backspace" || key.modifiers.modified())
                    .then(|| key.unparse(shortcut_os()));
                self.save_recorded_binding(value, window, cx);
            }
            return;
        }

        // 搜索框聚焦时，输入框自己未占用的组合键与功能键直接转为按键查找。
        // 输入框占用的键（Ctrl-A、退格、方向键等）在键绑定阶段就被消费，到不了这里。
        if !event.is_held && is_direct_search_key(key) {
            cx.stop_propagation();
            let value = key.unparse(shortcut_os());
            self.shortcut_search
                .update(cx, |input, cx| input.set_value(value, window, cx));
            cx.notify();
        }
    }

    pub(super) fn handle_shortcut_mouse(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let MouseButton::Navigate(button) = event.button else {
            return;
        };
        if !self.shortcut_focus.is_focused(window) {
            return;
        }
        let value = mouse_binding(button);
        if self.search_capture {
            cx.stop_propagation();
            self.shortcut_search
                .update(cx, |input, cx| input.set_value(value, window, cx));
            self.search_capture = false;
            self.held_modifiers.clear();
            self.focus_after_capture(window, cx);
            cx.notify();
        } else if self.recording.is_some() && !self.busy() {
            cx.stop_propagation();
            self.held_modifiers.clear();
            self.save_recorded_binding(Some(value.to_owned()), window, cx);
        }
    }

    fn save_recorded_binding(
        &mut self,
        value: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((index, slot)) = self.recording else {
            return;
        };
        let entry = &SHORTCUTS[index];
        let mut shortcuts = self.draft.shortcuts.clone();
        let mut values = (entry.get)(&shortcuts).to_vec();
        match value {
            Some(value) if slot < values.len() => values[slot] = value,
            Some(value) => values.push(value),
            None if slot < values.len() => {
                values.remove(slot);
            }
            None => {}
        }
        (entry.set)(&mut shortcuts, values);
        if let Err(error) = validate(&shortcuts) {
            self.error = Some(error);
            cx.notify();
            return;
        }
        self.draft.shortcuts = shortcuts;
        self.recording = None;
        self.focus_after_capture(window, cx);
        self.save(window, cx);
    }

    /// 结束录制/按键查找后的落点：快捷键页回到搜索框（此后 Esc 只会清空
    /// 搜索词）；其他页面留在捕获层，下一次 Esc 先退回主焦点而不是直接关窗。
    fn focus_after_capture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page == Page::Shortcuts {
            let search = self.shortcut_search.read(cx).focus_handle(cx);
            window.focus(&search, cx);
        }
    }

    /// 录制与按键查找时刷新按住的修饰键预览。
    pub(super) fn update_held_modifiers(
        &mut self,
        event: &ModifiersChangedEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.recording.is_none() && !self.search_capture {
            return;
        }
        let labels = held_modifier_labels(event.modifiers);
        if self.held_modifiers != labels {
            self.held_modifiers = labels;
            cx.notify();
        }
    }

    pub(super) fn shortcut_row(
        &self,
        index: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let entry = &SHORTCUTS[index];
        let bindings = (entry.get)(&self.draft.shortcuts);
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let border = preferences_palette(theme.mode).border;
        let keys = h_flex()
            .id(("shortcut-bindings", index))
            .min_w_0()
            .overflow_x_scroll()
            .children(bindings.iter().enumerate().map(|(slot, value)| {
                h_flex()
                    .flex_shrink_0()
                    .when(slot > 0, |group| {
                        group.child(div().w(px(1.)).h(px(14.)).bg(border))
                    })
                    .child(self.shortcut_binding(index, slot, value, false, cx))
            }))
            .when(
                bindings.is_empty() && self.recording != Some((index, 0)),
                |keys| {
                    keys.child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(tr!("shortcut.unbound")),
                    )
                },
            );
        let controls = h_flex()
            .min_w_0()
            .gap_1()
            .child(keys)
            .child(self.shortcut_binding(index, bindings.len(), "", true, cx));
        preference_row(entry.label(), controls)
    }

    fn shortcut_binding(
        &self,
        index: usize,
        slot: usize,
        value: &str,
        adding: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let entry = &SHORTCUTS[index];
        let recording = self.recording == Some((index, slot));
        let disabled =
            self.busy() || (entry.scope == ShortcutScope::Terminal && self.embedded_disabled());
        let theme = cx.theme();
        let border = preferences_palette(theme.mode).border;
        // 录制中：单行录制槽。accent 只用在边框上，文字与键帽用常规配色，
        // 完整操作提示放 tooltip。
        let content = if recording {
            h_flex()
                .flex_shrink_0()
                .w_full()
                .h(px(28.))
                .px(px(8.))
                .gap_1()
                .items_center()
                .rounded(px(5.))
                .border_1()
                .border_color(theme.accent)
                .bg(theme.accent.opacity(0.08))
                .text_xs()
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .items_center()
                        .when(self.held_modifiers.is_empty(), |row| {
                            row.child(div().child(if entry.group == ShortcutGroup::Navigation {
                                tr!("shortcut.key_or_side_mouse_button")
                            } else {
                                tr!("shortcut.press_a_new_key")
                            }))
                        })
                        .when(!self.held_modifiers.is_empty(), |row| {
                            row.children(
                                self.held_modifiers
                                    .iter()
                                    .map(|label| keycap(label, border, theme.list_hover)),
                            )
                            .child(div().text_color(theme.muted_foreground).child("+"))
                        }),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(theme.muted_foreground)
                        .child(tr!("shortcut.esc_to_cancel")),
                )
                .into_any_element()
        } else if adding {
            Icon::new(IconName::Plus)
                .size(px(15.))
                .text_color(theme.muted_foreground)
                .into_any_element()
        } else {
            binding_caps(
                entry,
                value,
                border,
                theme.list_hover,
                theme.muted_foreground,
            )
        };
        // 整块仍是可点击组件，但不再用边框包裹，悬停以底色反馈。
        h_flex()
            .id(SharedString::from(format!("shortcut-{index}-{slot}")))
            .role(Role::Button)
            .aria_label(if adding {
                tr!("shortcut.add_binding", value = entry.label())
            } else {
                entry.label().to_owned()
            })
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .when(adding && !recording, |button| button.w(px(32.)))
            .when(recording, |button| button.w(px(190.)))
            .h_9()
            .px_2()
            .rounded_md()
            .when(disabled, |row| row.opacity(0.5))
            .when(!disabled, |row| {
                row.cursor_pointer()
                    .hover(|style| style.bg(theme.list_hover.opacity(0.6)))
            })
            .when(recording, |row| {
                row.tooltip(|window, cx| {
                    Tooltip::new(tr!("shortcut.esc_to_cancel_backspace_to_clear")).build(window, cx)
                })
            })
            .when(adding && !recording, |row| {
                row.tooltip(|window, cx| {
                    Tooltip::new(tr!("shortcut.add_binding_dialog")).build(window, cx)
                })
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.busy()
                    || (SHORTCUTS[index].scope == ShortcutScope::Terminal
                        && this.embedded_disabled())
                {
                    return;
                }
                this.search_capture = false;
                this.held_modifiers.clear();
                this.recording = Some((index, slot));
                this.error = None;
                window.focus(&this.shortcut_focus, cx);
                cx.notify();
            }))
            .child(content)
    }

    pub(super) fn shortcuts_page(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let query = normalized_shortcut_query(&self.shortcut_search.read(cx).value());
        let muted = cx.theme().muted_foreground;
        let border = preferences_palette(cx.theme().mode).border;
        let mut matched = 0;
        let mut sections = Vec::new();
        for group in [
            ShortcutGroup::Tabs,
            ShortcutGroup::Navigation,
            ShortcutGroup::Files,
            ShortcutGroup::View,
            ShortcutGroup::Terminal,
            ShortcutGroup::App,
        ] {
            let mut rows = Vec::new();
            for (index, entry) in SHORTCUTS.iter().enumerate() {
                if entry.group == group
                    && shortcut_matches(entry, &self.draft.shortcuts, query.as_deref())
                {
                    matched += 1;
                    rows.push(self.shortcut_row(index, cx));
                }
            }
            let count = rows.len();
            if count > 0 {
                // 每组一张卡片，卡内行间用分隔线，避免上下串行。
                let card = v_flex()
                    .rounded_md()
                    .border_1()
                    .border_color(border)
                    .overflow_hidden()
                    .children(rows.into_iter().enumerate().map(|(position, row)| {
                        div()
                            .px_3()
                            .when(position + 1 < count, |row| {
                                row.border_b_1().border_color(border)
                            })
                            .child(row)
                    }));
                sections.push(
                    v_flex()
                        .gap_2()
                        .child(
                            div()
                                .text_sm()
                                .font_semibold()
                                .text_color(muted)
                                .child(group.label()),
                        )
                        .child(card),
                );
            }
        }
        let capturing = self.search_capture;
        let (accent, muted) = (cx.theme().accent, cx.theme().muted_foreground);
        // 顶部查找框：输入文字按名称过滤；聚焦时直接按下 Ctrl/Alt/Super 组合
        // 或功能键即按按键查找。键盘图标开启按键查找模式，可捕获 Esc、Home 等裸键。
        // accent 只用在边框和图标上，文字用常规前景色保证可读。
        let search_field: AnyElement = if capturing {
            h_flex()
                .id("shortcut-search-capture")
                .role(Role::Button)
                .aria_label(tr!("shortcut.cancel_key_search"))
                .w_full()
                .h(px(32.))
                .px_3()
                .gap_2()
                .items_center()
                .rounded_md()
                .border_1()
                .border_color(accent)
                .bg(accent.opacity(0.06))
                .cursor_pointer()
                .hover(|style| style.bg(accent.opacity(0.1)))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.search_capture = false;
                    this.held_modifiers.clear();
                    window.focus(&this.focus, cx);
                    cx.notify();
                }))
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .items_center()
                        .text_sm()
                        .when(self.held_modifiers.is_empty(), |row| {
                            row.child(div().child(tr!("shortcut.press_a_key_to_find")))
                        })
                        .when(!self.held_modifiers.is_empty(), |row| {
                            row.children(
                                self.held_modifiers
                                    .iter()
                                    .map(|label| keycap(label, border, cx.theme().list_hover)),
                            )
                            .child(div().text_color(muted).child("+"))
                        }),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(tr!("shortcut.esc_to_cancel")),
                )
                .into_any_element()
        } else {
            div()
                .flex_1()
                .child(
                    Input::new(&self.shortcut_search)
                        .prefix(Icon::new(IconName::Search).size(px(14.)).text_color(muted))
                        .suffix(
                            h_flex()
                                .id("shortcut-search-capture-toggle")
                                .role(Role::Button)
                                .aria_label(tr!("shortcut.find_by_key"))
                                .cursor_pointer()
                                .p(px(3.))
                                .rounded(px(4.))
                                .hover(|style| style.bg(cx.theme().list_hover))
                                .child(
                                    Icon::new(IconName::Keyboard)
                                        .size(px(14.))
                                        .text_color(muted),
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    // 进入按键查找：焦点移到捕获层，下一次按键写入搜索框。
                                    this.search_capture = true;
                                    this.recording = None;
                                    this.held_modifiers.clear();
                                    window.focus(&this.shortcut_focus, cx);
                                    cx.notify();
                                })),
                        ),
                )
                .into_any_element()
        };
        v_flex()
            .gap_4()
            .child(h_flex().gap_2().child(search_field))
            .children(sections)
            .when(query.is_some() && matched == 0, |page| {
                page.child(
                    div()
                        .text_sm()
                        .text_color(muted)
                        .child(tr!("shortcut.no_matching_shortcuts")),
                )
            })
    }
}

pub(in crate::app) fn binding_caps(
    entry: &ShortcutEntry,
    value: &str,
    border: Hsla,
    surface: Hsla,
    muted: Hsla,
) -> AnyElement {
    if let Some(label) = mouse_binding_label(value) {
        keycap(label, border, surface).into_any_element()
    } else {
        match parse_shortcut(value, entry.label()) {
            Ok(key) if !value.trim().is_empty() => h_flex()
                .items_center()
                .gap_1()
                .children(
                    keycap_labels(&key)
                        .into_iter()
                        .map(|label| keycap(&label, border, surface)),
                )
                .into_any_element(),
            _ if value.trim().is_empty() => div()
                .text_xs()
                .text_color(muted)
                .child(tr!("shortcut.unbound"))
                .into_any_element(),
            _ => div()
                .text_xs()
                .child(value.to_lowercase())
                .into_any_element(),
        }
    }
}

pub(in crate::app) fn key_hint(
    key: &str,
    label: &'static str,
    border: Hsla,
    surface: Hsla,
) -> impl IntoElement + use<> {
    h_flex()
        .gap_1()
        .child(keycap(key, border, surface))
        .child(label)
}

/// 键帽展示顺序与文本：修饰键在前，主键在后。
fn keycap_labels(key: &Keystroke) -> Vec<String> {
    let mut labels = Vec::new();
    if key.modifiers.control {
        labels.push("Ctrl".into());
    }
    if key.modifiers.alt {
        labels.push("Alt".into());
    }
    if key.modifiers.shift {
        labels.push("Shift".into());
    }
    if key.modifiers.platform {
        labels.push(
            if cfg!(target_os = "macos") {
                "Cmd"
            } else {
                "Super"
            }
            .into(),
        );
    }
    labels.push(display_key_name(&key.key));
    labels
}

/// 主键的展示名：单键大写，功能键与方向键用习惯缩写。
fn display_key_name(key: &str) -> String {
    match key {
        "escape" => "Esc".into(),
        "backspace" => "Backspace".into(),
        "delete" => "Del".into(),
        "insert" => "Ins".into(),
        "enter" => "Enter".into(),
        "tab" => "Tab".into(),
        "space" => "Space".into(),
        "up" => "Up".into(),
        "down" => "Down".into(),
        "left" => "Left".into(),
        "right" => "Right".into(),
        "home" => "Home".into(),
        "end" => "End".into(),
        "pageup" => "PgUp".into(),
        "pagedown" => "PgDn".into(),
        single if single.chars().count() == 1 => single.to_uppercase(),
        function
            if function.starts_with('f') && function[1..].bytes().all(|b| b.is_ascii_digit()) =>
        {
            function.to_uppercase()
        }
        other => {
            let mut chars = other.chars();
            chars
                .next()
                .map_or_default(|first| first.to_uppercase().collect::<String>() + chars.as_str())
        }
    }
}

/// 单个键帽格：底色填充，比仅边框更醒目。
fn keycap(label: &str, border: Hsla, surface: Hsla) -> impl IntoElement + use<> {
    h_flex()
        .flex_shrink_0()
        .min_w(px(22.))
        .h(px(22.))
        .px(px(6.))
        .items_center()
        .justify_center()
        .rounded(px(5.))
        .border_1()
        .border_color(border)
        .bg(surface)
        .text_xs()
        .child(label.to_owned())
}

/// 录制之外的展示文案：未绑定或规范化按键（如 ctrl+shift+n）。
fn shortcut_caption(entry: &ShortcutEntry, value: &str) -> String {
    if value.trim().is_empty() {
        tr!("shortcut.unbound").to_owned()
    } else {
        parse_shortcut(value, entry.label()).map_or_else(
            |_| value.to_lowercase(),
            |key| {
                let binding = key.unparse(shortcut_os());
                let prefix = &binding[..binding.len() - key.key.len()];
                format!("{}{}", prefix.replace('-', "+"), key.key.to_lowercase())
            },
        )
    }
}

/// 搜索词规范化：小写、去空格，并统一按 “ctrl-c” 形式比较按键段。
fn normalized_shortcut_query(value: &str) -> Option<String> {
    let normalized = value
        .trim()
        .to_lowercase()
        .replace(' ', "")
        .replace('+', "-");
    (!normalized.is_empty()).then_some(normalized)
}

/// 搜索框聚焦时可直接转为按键查找的按键：Ctrl/Alt/Super 组合与 F 功能键。
/// 这些按键不会向输入框插入文本；输入框自己占用的键（Ctrl-A、退格、
/// 方向键等）在键绑定阶段就被消费，根本到不了这里。
fn is_direct_search_key(key: &Keystroke) -> bool {
    !key.is_modifier_key()
        && (key.modifiers.control
            || key.modifiers.alt
            || key.modifiers.platform
            || is_function_key(&key.key))
}

/// 是否 F1–F35 这类功能键。
fn is_function_key(key: &str) -> bool {
    key.len() >= 2 && key.starts_with('f') && key[1..].bytes().all(|b| b.is_ascii_digit())
}

/// 按住修饰键的展示顺序，与键帽一致：修饰键在前。
fn held_modifier_labels(modifiers: Modifiers) -> Vec<&'static str> {
    let mut labels = Vec::new();
    if modifiers.control {
        labels.push("Ctrl");
    }
    if modifiers.alt {
        labels.push("Alt");
    }
    if modifiers.shift {
        labels.push("Shift");
    }
    if modifiers.platform {
        labels.push(if cfg!(target_os = "macos") {
            "Cmd"
        } else {
            "Super"
        });
    }
    labels
}

/// 名称或当前按键包含搜索词即命中；无搜索词时全部命中。
fn shortcut_matches(
    entry: &ShortcutEntry,
    shortcuts: &ShortcutConfig,
    query: Option<&str>,
) -> bool {
    let Some(query) = query else {
        return true;
    };
    if entry.matches_label(query) {
        return true;
    }
    let values = (entry.get)(shortcuts);
    (values.is_empty() && tr!("shortcut.unbound").to_lowercase().contains(query))
        || values.iter().any(|value| {
            value.to_lowercase().contains(query)
                || mouse_binding_label(value)
                    .is_some_and(|label| label.to_lowercase().replace(' ', "").contains(query))
                || shortcut_caption(entry, value)
                    .to_lowercase()
                    .replace('+', "-")
                    .contains(query)
        })
}

#[cfg(test)]
mod tests {
    use super::{
        Keystroke, Modifiers, display_key_name, keycap_labels, parse_shortcut, shortcut_os,
    };

    #[test]
    fn shortcut_search_matches_english_phrases_and_chinese() {
        let entry = super::SHORTCUTS.iter().find(|s| s.id == "new_tab").unwrap();
        for phrase in ["New Tab", "newtab", "新建标签页"] {
            let query = super::normalized_shortcut_query(phrase);
            assert!(super::shortcut_matches(
                entry,
                &super::ShortcutConfig::default(),
                query.as_deref()
            ));
        }
    }

    #[test]
    fn keycap_labels_place_modifiers_before_the_key() {
        let key = parse_shortcut("ctrl-shift-t", "测试").unwrap();
        assert_eq!(keycap_labels(&key), ["Ctrl", "Shift", "T"]);
        let key = parse_shortcut("alt-f2", "测试").unwrap();
        assert_eq!(keycap_labels(&key), ["Alt", "F2"]);
        assert_eq!(display_key_name("pageup"), "PgUp");
        assert_eq!(display_key_name("escape"), "Esc");
        assert_eq!(display_key_name("single"), "Single");
    }

    #[test]
    fn direct_search_keys_cover_combos_and_function_keys_only() {
        let key = |source: &str| Keystroke::parse_with_os(source, shortcut_os()).unwrap();
        assert!(super::is_direct_search_key(&key("ctrl-shift-n")));
        assert!(super::is_direct_search_key(&key("alt-f2")));
        assert!(super::is_direct_search_key(&key("super-e")));
        // 裸功能键不插入文本，可直接查找。
        assert!(super::is_direct_search_key(&key("f5")));
        // 裸字母与 Shift 组合仍是正常打字，不触发按键查找。
        assert!(!super::is_direct_search_key(&key("a")));
        assert!(!super::is_direct_search_key(&key("shift-a")));
        // 纯修饰键不结束捕获。
        assert!(!super::is_direct_search_key(&key("control")));
        assert!(super::is_function_key("f12"));
        assert!(!super::is_function_key("f"));
        assert!(!super::is_function_key("filter"));
    }

    #[test]
    fn held_modifier_labels_follow_keycap_order() {
        let modifiers = Modifiers {
            control: true,
            shift: true,
            platform: true,
            ..Modifiers::default()
        };
        let expected: &[&str] = if cfg!(target_os = "macos") {
            &["Ctrl", "Shift", "Cmd"]
        } else {
            &["Ctrl", "Shift", "Super"]
        };
        assert_eq!(super::held_modifier_labels(modifiers), expected);
        assert_eq!(
            super::held_modifier_labels(Modifiers::default()),
            Vec::<&str>::new()
        );
    }

    #[test]
    fn recorded_shortcuts_round_trip_with_modifiers() {
        for source in ["ctrl-shift-c", "alt-f12", "super-v", "ctrl-`"] {
            let event = Keystroke::parse_with_os(source, shortcut_os()).unwrap();
            let stored = event.unparse(shortcut_os());
            assert_eq!(parse_shortcut(&stored, "测试").unwrap(), event);
        }
    }
}
