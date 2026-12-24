use gpui_kit::assets::IconName;
use gpui_kit::base::{Dialog, Disableable as _, ElementExt as _, Selectable as _, StyledExt as _};
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme, Icon, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Div, Stateful, Window, black, div, px, relative};
use sys::opener::ApplicationChoice;
use vfs::EntryKind;

use super::super::file_icon::{application_icon, file_icon};
use super::super::keymap::{LaunchApplication, SelectNextApplication, SelectPreviousApplication};
use super::{App, OpenWith};
use crate::components::popup_surface;

impl App {
    pub(in crate::app) fn open_with_dialog(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Dialog> {
        let dialog = self.open_with.as_ref()?;
        let owner = cx.weak_entity();
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let heading = if dialog.is_directory {
            tr!("open_with.open_folder_with_another_app")
        } else {
            tr!("command.open_with")
        };
        let header = Self::open_with_header(dialog, heading, window, cx);
        let content = Self::open_with_results(dialog, window, cx);
        let footer = Self::open_with_footer(dialog, cx);

        Some(
            Dialog::new(cx)
                .focus_handle(dialog.focus.clone())
                .accessibility_label(heading)
                .on_ok(|_, _, cx| {
                    // 未匹配选择器快捷键时，把回车交给当前聚焦的按钮。
                    cx.propagate();
                    false
                })
                .on_open_change(move |open, _, window, cx| {
                    if !open {
                        let _ = owner.update(cx, |app, cx| app.close_open_with(window, cx));
                    }
                })
                .backdrop(div().size_full().bg(black().opacity(0.35)).occlude())
                .popup(
                    popup_surface("open-with-dialog", cx)
                        .occlude()
                        .key_context("OpenWith")
                        .on_action(
                            cx.listener(|app, _: &SelectPreviousApplication, window, cx| {
                                app.move_open_with_selection(false, window, cx);
                            }),
                        )
                        .on_action(cx.listener(|app, _: &SelectNextApplication, window, cx| {
                            app.move_open_with_selection(true, window, cx);
                        }))
                        .on_action(cx.listener(|app, _: &LaunchApplication, window, cx| {
                            app.launch_open_with(window, cx);
                        }))
                        .w(px(456.))
                        .max_w(relative(0.9))
                        .rounded(px(16.))
                        .flex()
                        .flex_col()
                        .child(header)
                        .child(
                            div().px_4().pt_3().child(
                                Input::new(&dialog.search)
                                    .aria_label(tr!("open_with.search_apps"))
                                    .prefix(
                                        Icon::new(IconName::Search).size(px(16.)).text_color(muted),
                                    )
                                    .cleanable(true),
                            ),
                        )
                        .child(content)
                        .when_some(dialog.error.clone(), |panel, error| {
                            panel.child(
                                div()
                                    .px_4()
                                    .pb_3()
                                    .text_sm()
                                    .text_color(danger)
                                    .child(error),
                            )
                        })
                        .child(footer),
                ),
        )
    }

    fn open_with_header(
        dialog: &OpenWith,
        heading: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let theme = cx.theme();
        let (border, muted, accent) = (theme.border, theme.muted_foreground, theme.accent);
        let (kind, fallback) = if dialog.is_directory {
            (EntryKind::Directory, IconName::Folder)
        } else {
            (EntryKind::File, IconName::File)
        };
        let name = dialog
            .path
            .file_name()
            .unwrap_or(dialog.path.as_os_str())
            .to_string_lossy();
        let icon = file_icon(kind, &dialog.path, fallback, px(24.), window, cx);
        h_flex()
            .gap_3()
            .px_4()
            .py_3()
            .border_b_1()
            .border_color(border)
            .child(
                h_flex()
                    .size(px(40.))
                    .flex_shrink_0()
                    .justify_center()
                    .rounded(px(10.))
                    .bg(accent)
                    .child(icon),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(div().text_lg().font_semibold().child(heading))
                    .child(
                        div()
                            .truncate()
                            .text_sm()
                            .text_color(muted)
                            .child(name.into_owned()),
                    ),
            )
    }

    fn open_with_results(
        dialog: &OpenWith,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let muted = cx.theme().muted_foreground;
        let associated_count = dialog
            .choices
            .as_ref()
            .map_or(0, |choices| choices.associated_count);
        let results: Vec<_> = dialog.visible_applications().collect();
        let (associated, other) =
            results.split_at(results.partition_point(|(index, _)| *index < associated_count));
        let mut content = v_flex().gap_3().px_4().py_3();
        if !associated.is_empty() {
            content = content.child(Self::application_group(
                tr!("open_with.associated_apps"),
                associated,
                dialog,
                window,
                cx,
            ));
        }
        if !other.is_empty() {
            content = content.child(Self::application_group(
                tr!("open_with.other_apps"),
                other,
                dialog,
                window,
                cx,
            ));
        }
        if results.is_empty() {
            let status = if dialog.choices.is_some() {
                Some(if dialog.query.is_empty() {
                    tr!("open_with.no_associated_apps_available")
                } else {
                    tr!("open_with.no_matching_apps")
                })
            } else if dialog.error.is_none() {
                Some(tr!("open_with.finding_apps"))
            } else {
                None
            };
            content = content.children(status.map(|status| {
                div()
                    .py_4()
                    .text_center()
                    .text_sm()
                    .text_color(muted)
                    .child(status)
            }));
        }
        let list_height = (window.viewport_size().height - px(206.)).clamp(px(100.), px(336.));
        v_flex()
            .id("open-with-applications")
            .relative()
            .min_h_0()
            .max_h(list_height)
            .overflow_y_scroll()
            .track_scroll(&dialog.scroll)
            .child(content.flex_shrink_0())
            .vertical_scrollbar(&dialog.scroll)
    }

    fn open_with_footer(dialog: &OpenWith, cx: &mut Context<Self>) -> Div {
        let border = cx.theme().border;
        let has_other = dialog
            .choices
            .as_ref()
            .is_some_and(|choices| choices.applications.len() > choices.associated_count);
        h_flex()
            .justify_between()
            .gap_2()
            .px_4()
            .py_3()
            .border_t_1()
            .border_color(border)
            .child(
                h_flex()
                    .min_w_0()
                    .when(has_other && dialog.query.is_empty(), |area| {
                        area.child(
                            Button::new("open-with-toggle-all")
                                .ghost()
                                .label(if dialog.show_all {
                                    tr!("open_with.show_associated_apps_only")
                                } else {
                                    tr!("open_with.show_all_apps")
                                })
                                .disabled(dialog.opening)
                                .on_click(cx.listener(|app, _, _, cx| {
                                    if let Some(dialog) = &mut app.open_with {
                                        dialog.show_all = !dialog.show_all;
                                        if !dialog.show_all || dialog.selected.is_none() {
                                            dialog.reset_results();
                                        }
                                        cx.notify();
                                    }
                                })),
                        )
                    }),
            )
            .child(
                h_flex()
                    .gap_2()
                    .flex_shrink_0()
                    .child(
                        Button::new("cancel-open-with")
                            .ghost()
                            .label(tr!("task.cancel"))
                            .on_click(
                                cx.listener(|app, _, window, cx| app.close_open_with(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("launch-open-with")
                            .primary()
                            .label(if dialog.opening {
                                tr!("open_with.opening")
                            } else {
                                tr!("file.open")
                            })
                            .disabled(dialog.selected.is_none() || dialog.opening)
                            .on_click(
                                cx.listener(|app, _, window, cx| app.launch_open_with(window, cx)),
                            ),
                    ),
            )
    }

    fn application_group(
        heading: &'static str,
        applications: &[(usize, &ApplicationChoice)],
        dialog: &OpenWith,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (border, muted, primary) = (theme.border, theme.muted_foreground, theme.primary);
        let variant = ButtonCustomVariant::new(cx)
            .hover(theme.list_hover)
            .active(theme.accent);
        let rows = applications.iter().map(|&(index, application)| {
            let selected = dialog.selected == Some(index);
            let icon = application_icon(application, px(24.), window, cx);
            let label = if application.is_default {
                tr!("open_with.default_app", value = application.name)
            } else {
                application.name.clone()
            };
            let row = Button::new(("open-with-application", index))
                .custom(variant)
                .w_full()
                .h(px(44.))
                .flex_shrink_0()
                .px_2()
                .rounded(px(8.))
                .selected(selected)
                .toggled(selected)
                .disabled(dialog.opening)
                .accessibility_label(label)
                .child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .gap_3()
                        .child(icon)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(application.name.clone()),
                        )
                        .when(application.is_default, |row| {
                            row.child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(tr!("open_with.default")),
                            )
                        })
                        .child(h_flex().w(px(16.)).flex_shrink_0().when(selected, |mark| {
                            mark.child(Icon::new(IconName::Check).size(px(16.)).text_color(primary))
                        })),
                )
                .on_click(cx.listener(move |app, _, _, cx| {
                    if let Some(dialog) = &mut app.open_with
                        && dialog.select_application(index)
                    {
                        cx.notify();
                    }
                }));
            let row_bounds = dialog.row_bounds.clone();
            let scroll = dialog.scroll.clone();
            div()
                .relative()
                .key_context("OpenWithApplication")
                .on_action(cx.listener(move |app, _: &LaunchApplication, window, cx| {
                    if let Some(dialog) = &mut app.open_with
                        && dialog.select_application(index)
                    {
                        app.launch_open_with(window, cx);
                    }
                }))
                .child(row)
                .on_prepaint(move |mut bounds, _, _| {
                    // 保存未滚动的位置，连续按键也能按当前偏移计算可见范围。
                    bounds.origin.y -= scroll.offset().y;
                    row_bounds.borrow_mut().insert(index, bounds);
                })
        });
        v_flex()
            .flex_shrink_0()
            .gap_1p5()
            .child(
                div()
                    .pl_1()
                    .text_sm()
                    .font_medium()
                    .text_color(muted)
                    .child(heading),
            )
            .child(
                v_flex()
                    .gap_0p5()
                    .p_1()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(border)
                    .children(rows),
            )
    }
}
