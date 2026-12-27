//! 偏好设置窗口的渲染实现与共享选项控件。

use gpui_kit::base::Selectable as _;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Decorations, ElementId, Focusable, FontWeight, KeyDownEvent, Window, div, px, rgb};

use super::super::window_resize;
use super::{PREFERENCES_SIDEBAR_WIDTH, Page, Preferences};
use crate::components::{popup_surface, preferences_title_bar};
use crate::style::{WINDOW_RADIUS, preferences_palette};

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
                    this.pending_script_edit = None;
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
                    cx.stop_propagation();
                    return;
                }
                cx.stop_propagation();
                window.remove_window();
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

pub(super) fn preference_segments(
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

pub(super) fn preference_choice(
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

pub(super) fn preference_row(label: &'static str, control: impl IntoElement) -> impl IntoElement {
    h_flex()
        .min_h_10()
        .items_center()
        .justify_between()
        .gap_3()
        .child(div().text_sm().child(label))
        .child(control)
}
