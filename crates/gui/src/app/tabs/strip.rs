use super::{ActivePreferences, App, BrowserTab, PageDrag};
use crate::app::bookmarks::BrowserDrag;
use crate::components::{title_icon_button, truncated_text, with_tooltip};
use gpui_kit::assets::IconName;
use gpui_kit::base::StyledExt as _;
use gpui_kit::component::{ActiveTheme, Icon, h_flex};
use gpui_kit::prelude::*;
use gpui_kit::{ClickEvent, Div, DragMoveEvent, MouseButton, SharedString, Stateful, div, px, rgb};
use settings::command::AppCommand;
use settings::config::tab::Location;

impl App {
    pub(in crate::app) fn show_tab_bar(&self) -> bool {
        self.tabs.len() > 1
    }

    pub(in crate::app) fn new_tab_button(
        &self,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let keys = cx
            .global::<ActivePreferences>()
            .0
            .shortcuts
            .new_tab
            .as_slice();
        let label = crate::app::keymap::shortcut_tooltip(tr!("command.new_tab"), keys);
        with_tooltip(
            title_icon_button("new-tab", IconName::Plus, tr!("command.new_tab"))
                .on_click(cx.listener(|this, _, window, cx| this.open_new_tab(window, cx))),
            label,
        )
    }

    pub(in crate::app) fn tab_bar(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let theme = cx.theme();
        let (foreground, muted) = (theme.foreground, theme.muted_foreground);
        let divider = muted.opacity(0.45);
        let active_text = rgb(if theme.mode.is_dark() {
            0xe0c5f5
        } else {
            0x65417c
        });
        let active_background = active_text.opacity(if theme.mode.is_dark() { 0.32 } else { 0.23 });
        h_flex()
            .id("browser-tabs")
            .overflow_hidden()
            .overflow_x_scroll()
            .track_scroll(&self.tab_scroll)
            .children(self.tabs.iter().enumerate().map(|(index, tab)| {
                let (name, icon) = self.location_appearance(tab.location(), cx);
                let name = format!(
                    "{}{}{name}",
                    if tab.pinned { tr!("tab.pinned") } else { "" },
                    if tab.focused_pane().locked {
                        tr!("tab.locked")
                    } else {
                        ""
                    }
                );
                let icon = if tab.panes.len() > 1 {
                    IconName::Columns3
                } else {
                    icon
                };
                let tooltip: SharedString = match tab.location() {
                    Some(Location::Directory { path }) => {
                        path.0.to_string_lossy().into_owned().into()
                    }
                    _ => name.clone().into(),
                };
                let selected = index == self.active_tab;
                let next_selected = index + 1 == self.active_tab;
                let show_divider = index + 1 < self.tabs.len() && !selected && !next_selected;
                let id = tab.id;
                h_flex()
                    .id(SharedString::from(id.to_string()))
                    .relative()
                    .h_7()
                    .flex_1()
                    .min_w(px(112.))
                    .overflow_hidden()
                    .when(!selected, |tab| {
                        tab.text_color(muted)
                            .hover(|style| style.text_color(foreground))
                    })
                    .when(selected, |tab| {
                        tab.bg(active_background)
                            .text_color(active_text)
                            .font_semibold()
                    })
                    .on_drag_move::<BrowserDrag>(cx.listener(
                        move |this, event: &DragMoveEvent<BrowserDrag>, window, cx| {
                            if event.drag(cx).path().is_some() {
                                let visible = event.bounds.intersect(&this.tab_scroll.bounds());
                                this.hover_tab(id, visible, window, cx);
                            }
                        },
                    ))
                    .on_mouse_up(
                        MouseButton::Middle,
                        cx.listener(move |this, _, window, cx| {
                            match cx
                                .global::<ActivePreferences>()
                                .0
                                .actions
                                .middle_click_tab
                                .to_command()
                            {
                                Some(AppCommand::CloseCurrentTab) => {
                                    this.close_tab(index, window, cx)
                                }
                                Some(AppCommand::DuplicateCurrentTab) => {
                                    let seed =
                                        this.tabs.get(index).map(BrowserTab::copy_for_window);
                                    if let Some(seed) = seed {
                                        this.add_tab(seed, window, cx);
                                    }
                                }
                                _ => {}
                            }
                        }),
                    )
                    .when(show_divider, |tab| {
                        tab.child(
                            div()
                                .absolute()
                                .right_0()
                                .top(px(6.))
                                .bottom(px(6.))
                                .w(px(1.))
                                .bg(divider),
                        )
                    })
                    .child(
                        h_flex()
                            .id("select-tab")
                            .size_full()
                            .min_w_0()
                            .justify_center()
                            .pl_2()
                            .pr(px(30.))
                            .gap_1p5()
                            .cursor_pointer()
                            .on_drag(
                                PageDrag::Tab(id),
                                Self::page_drag_preview(name.clone().into(), cx),
                            )
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.switch_tab(index, window, cx);
                                }),
                            )
                            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                                cx.stop_propagation();
                                if matches!(event, ClickEvent::Keyboard(_) | ClickEvent::Touch(_)) {
                                    this.switch_tab(index, window, cx);
                                }
                            }))
                            .child(Icon::new(icon).size(px(15.)).flex_shrink_0())
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .child(truncated_text(name.into(), tooltip)),
                            ),
                    )
                    .child(
                        h_flex()
                            .id("close-tab")
                            .occlude()
                            .absolute()
                            .right(px(4.))
                            .top(px(3.))
                            .size(px(22.))
                            .justify_center()
                            .rounded_full()
                            .cursor_pointer()
                            .hover(move |style| {
                                style.bg(active_text.opacity(0.13)).text_color(active_text)
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_tab(index, window, cx);
                            }))
                            .child(Icon::new(IconName::X).size(px(14.))),
                    )
            }))
    }
}
