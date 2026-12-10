mod icon_button;
mod popup_surface;
mod title_bar;
mod truncated_text;
mod window_controls;

use gpui_kit::component::h_flex;
use gpui_kit::{Div, Hsla, Styled};

pub use icon_button::{icon_button, with_anchored_tooltip, with_tooltip};
pub use popup_surface::popup_surface;
pub use title_bar::{preferences_title_bar, title_bar, title_icon_button};
pub use truncated_text::truncated_text;

pub fn button_group(border: impl Into<Hsla>) -> Div {
    h_flex()
        .flex_shrink_0()
        .rounded_md()
        .border_1()
        .border_color(border)
        .overflow_hidden()
}
