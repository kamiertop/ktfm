use crate::assets::window_restore;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Icon, h_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{App, IntoElement, ParentElement, Styled, Window};

pub(super) fn window_controls(window: &Window, cx: &App) -> impl IntoElement {
    let supported = window.window_controls();
    let (zoom_icon, zoom_label) = if window.is_maximized() {
        (window_restore(), tr!("window.restore_window"))
    } else {
        (Icon::new(IconName::Square), tr!("window.maximize"))
    };
    let theme = cx.theme();
    let normal = ButtonCustomVariant::new(cx)
        .hover(theme.secondary_hover)
        .active(theme.secondary_active);
    let close = ButtonCustomVariant::new(cx)
        .hover(theme.danger.opacity(0.22))
        .active(theme.danger.opacity(0.35));

    h_flex()
        .flex_shrink_0()
        .gap_1()
        .when(supported.minimize, |row| {
            row.child(
                control(
                    "window-minimize",
                    Icon::new(IconName::Minus),
                    tr!("window.minimize"),
                    normal,
                )
                .on_click(|_, window, _| window.minimize_window()),
            )
        })
        .when(supported.maximize, |row| {
            row.child(
                control("window-zoom", zoom_icon, zoom_label, normal)
                    .on_click(|_, window, _| window.zoom_window()),
            )
        })
        .child(
            control(
                "window-close",
                Icon::new(IconName::X),
                tr!("window.close_window"),
                close,
            )
            .on_click(|_, window, _| window.remove_window()),
        )
}

fn control(
    id: &'static str,
    icon: Icon,
    label: &'static str,
    variant: ButtonCustomVariant,
) -> Button {
    Button::new(id)
        .custom(variant)
        .icon(icon)
        .accessibility_label(label)
}
