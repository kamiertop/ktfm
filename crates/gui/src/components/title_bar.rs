use gpui_kit::assets::IconName;
use gpui_kit::base::{InteractiveElementExt as _, StyledExt};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Icon, h_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, ClickEvent, Decorations, Div, Entity, MouseButton, MouseMoveEvent, Pixels, Stateful,
    Window, div, img, px,
};

use super::window_controls::window_controls;
use super::with_tooltip;
use crate::assets::APP_ICON;
use crate::style::{
    NAVIGATION_LEFT_INSET, TITLE_BAR_HEIGHT, TITLE_ICON_SIZE, WINDOW_RADIUS, preferences_palette,
};

pub fn title_icon_button(id: &'static str, icon: IconName, label: &'static str) -> Button {
    Button::new(id)
        .ghost()
        .icon(icon)
        .accessibility_label(label)
}

pub fn title_bar(
    navigation: impl IntoElement,
    tabs: Option<impl IntoElement>,
    toolbar_controls: impl IntoElement,
    sidebar_width: Pixels,
    toggle_settings: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    // 两处拖拽区独立记录按下状态，区外点击只清除对应区域的状态。
    let title_drag = window.use_state(cx, |_, _| false);
    let toolbar_drag = window.use_state(cx, |_, _| false);
    let has_tabs = tabs.is_some();
    let client = matches!(window.window_decorations(), Decorations::Client { .. });

    let theme = cx.theme();
    h_flex()
        .h(TITLE_BAR_HEIGHT)
        .flex_shrink_0()
        .child(drag_region(
            h_flex()
                .w(sidebar_width)
                .h_full()
                // 窗口较窄时允许左侧标题区收缩，为标签和按钮留出空间。
                .when(!has_tabs, Styled::flex_shrink_0)
                .px(WINDOW_RADIUS)
                .gap_2()
                .border_r_1()
                .border_color(theme.sidebar_border)
                .text_base()
                .font_semibold()
                .child(img(APP_ICON.clone()).size(TITLE_ICON_SIZE))
                .child("ktfm"),
            "title-drag",
            window,
            &title_drag,
        ))
        .child(
            h_flex()
                .h_full()
                .flex_1()
                .when(!has_tabs, Styled::min_w_0)
                .bg(theme.title_bar)
                .border_b_1()
                .border_color(theme.border)
                .pl(NAVIGATION_LEFT_INSET)
                .pr_2()
                .gap_2()
                .child(navigation)
                .children(tabs)
                .child(drag_region(
                    div()
                        .h_full()
                        .min_w(px(24.))
                        .when(!has_tabs, Styled::flex_1),
                    "toolbar-drag",
                    window,
                    &toolbar_drag,
                ))
                .child(toolbar_controls)
                .child(with_tooltip(
                    title_icon_button("settings", IconName::Settings, tr!("window.settings"))
                        .on_click(toggle_settings),
                    tr!("window.settings_ctrl_p"),
                ))
                .when(client, |bar| {
                    bar.child(div().w(px(1.)).h(px(18.)).bg(theme.border))
                        .child(window_controls(window, cx))
                }),
        )
}

pub fn preferences_title_bar(
    radius: Pixels,
    sidebar_width: Pixels,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement {
    let drag = window.use_state(cx, |_, _| false);
    let theme = cx.theme();
    let palette = preferences_palette(theme.mode);
    let client = matches!(window.window_decorations(), Decorations::Client { .. });
    h_flex()
        .h(TITLE_BAR_HEIGHT)
        .flex_shrink_0()
        .pr_2()
        .child(drag_region(
            h_flex().h_full().flex_1().min_w_0().child(
                h_flex()
                    .w(sidebar_width)
                    .h_full()
                    .flex_shrink_0()
                    .px(WINDOW_RADIUS)
                    .gap_2()
                    .rounded_tl(radius)
                    .bg(palette.sidebar)
                    .border_r_1()
                    .border_color(palette.border)
                    .font_semibold()
                    .child(
                        Icon::new(IconName::Settings)
                            .size(TITLE_ICON_SIZE)
                            .text_color(theme.sidebar_foreground),
                    )
                    .child(tr!("command.open_preferences")),
            ),
            "preferences-title-drag",
            window,
            &drag,
        ))
        .when(client, |bar| bar.child(window_controls(window, cx)))
}

fn drag_region(
    region: Div,
    id: &'static str,
    window: &Window,
    drag: &Entity<bool>,
) -> Stateful<Div> {
    region.id(id).when(
        matches!(window.window_decorations(), Decorations::Client { .. }),
        |region| {
            region
                .on_mouse_down(
                    MouseButton::Left,
                    window.listener_for(drag, |drag, _, _, _| *drag = true),
                )
                .on_mouse_down_out(window.listener_for(drag, |drag, _, _, _| *drag = false))
                .on_mouse_up(
                    MouseButton::Left,
                    window.listener_for(drag, |drag, _, _, _| *drag = false),
                )
                .on_mouse_move(window.listener_for(
                    drag,
                    |drag, event: &MouseMoveEvent, window, _| {
                        if std::mem::take(drag) && event.pressed_button == Some(MouseButton::Left) {
                            window.start_window_move();
                        }
                    },
                ))
                .on_double_click(|_, window, _| {
                    if window.window_controls().maximize {
                        window.zoom_window();
                    }
                })
                .on_mouse_down(MouseButton::Right, |event, window, _| {
                    window.show_window_menu(event.position)
                })
        },
    )
}
