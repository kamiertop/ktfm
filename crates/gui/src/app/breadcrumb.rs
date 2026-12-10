use std::path::Path;

use gpui_kit::assets::IconName;
use gpui_kit::base::{ElementExt as _, Selectable as _, StyledExt};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Pixels, Role, ScrollHandle, SharedString, div, point, px};
use settings::config::tab::Location;
use settings::config::workspace::SavedPath;

use super::browser::SearchOptions;
use crate::app::App;
use crate::components::{icon_button, with_anchored_tooltip};
use crate::style::{NAVIGATION_LEFT_INSET, toolbar_border_color};

const SCROLLBAR_HEIGHT: Pixels = px(6.);

#[derive(Default)]
pub(super) struct BreadcrumbScroll {
    handle: ScrollHandle,
    navigation_revision: u64,
}

fn reveal_path_end(scroll: &ScrollHandle) {
    // GPUI 按当前布局的实际溢出宽度修正偏移。
    scroll.set_offset(point(-Pixels::MAX, px(0.)));
}

impl App {
    pub(super) fn home(&self) -> Option<&Path> {
        self.home.as_deref()
    }

    pub(super) fn path_appearance(&self, path: &Path) -> (String, IconName) {
        (
            path.file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned(),
            IconName::Folder,
        )
    }

    pub(super) fn browser_toolbar(
        &mut self,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let editing = self.pane().path_editor.is_some();
        let searching = !editing && self.pane().search_visible();
        let compact = width < px(190.);
        let tight = width < px(150.);
        let (edit_icon, edit_label) = if editing {
            (IconName::X, "取消编辑路径")
        } else {
            (IconName::Pencil, "编辑路径")
        };
        let foreground = cx.theme().muted_foreground;
        let field_background = cx.theme().muted.opacity(0.35);
        let field_border = toolbar_border_color(cx.theme());
        let field = if let Some(editor) = self.path_editor_view(cx) {
            editor.into_any_element()
        } else if searching {
            let (scope, _) = self.location_appearance(self.current_location(), cx);
            h_flex()
                .key_context("SearchField")
                .flex_1()
                .min_w_0()
                .when(width >= px(340.), |field| {
                    field.child(
                        div()
                            .ml_2()
                            .pr_2()
                            .max_w(px(112.))
                            .truncate()
                            .text_xs()
                            .text_color(foreground)
                            .child(scope),
                    )
                })
                .child(
                    div().flex_1().min_w_0().child(
                        Input::new(&self.pane().search)
                            .small()
                            .appearance(false)
                            .cleanable(true)
                            .when(!compact, |input| input.suffix(self.search_options(cx))),
                    ),
                )
                .into_any_element()
        } else {
            self.breadcrumb_strip(cx).into_any_element()
        };
        let search_toggle = if searching {
            icon_button("close-pane-search", IconName::X, "退出搜索")
                .on_click(cx.listener(|this, _, window, cx| this.cancel_search(window, cx)))
        } else {
            icon_button("open-pane-search", IconName::Search, "搜索文件")
                .on_click(cx.listener(|this, _, window, cx| this.focus_search(window, cx)))
        };
        let path_actions = (!searching).then(|| {
            let copy_path = self
                .pane()
                .browser
                .single_selected_entry()
                .filter(|_| !matches!(self.current_location(), Some(Location::TrashFolder { .. })))
                .and_then(vfs::Entry::display_path)
                .or_else(|| self.location())
                .map(Path::to_owned);
            h_flex()
                .flex_shrink_0()
                .child(with_anchored_tooltip(
                    "edit-path",
                    icon_button("edit-path-trigger", edit_icon, edit_label)
                        .small()
                        .when(compact, |button| button.with_size(px(20.)))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_path_editor(window, cx);
                        })),
                    edit_label,
                ))
                .child(self.copy_path_button(copy_path, compact, cx))
                .into_any_element()
        });
        let (inline_actions, actions_below) = if tight {
            (None, path_actions)
        } else {
            (path_actions, None)
        };
        v_flex()
            .w_full()
            .flex_shrink_0()
            .min_w_0()
            .pl(NAVIGATION_LEFT_INSET)
            .pr_2()
            .when(compact, Styled::pr_1)
            .py_1()
            .gap_1()
            .child(
                h_flex()
                    .min_w_0()
                    .gap_1()
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .min_h(px(32.))
                            .px_1()
                            .rounded_md()
                            .border_1()
                            .border_color(field_border)
                            .bg(field_background)
                            .when(editing, Styled::items_start)
                            .child(field)
                            .children(inline_actions)
                            .child(with_anchored_tooltip(
                                "pane-search",
                                search_toggle
                                    .small()
                                    .when(compact, |button| button.with_size(px(20.))),
                                if searching {
                                    "退出搜索"
                                } else {
                                    "搜索文件"
                                },
                            )),
                    )
                    .child(self.browser_view_tools(width, cx)),
            )
            .children(actions_below.map(|actions| h_flex().justify_end().child(actions)))
            .when(searching && compact, |bar| {
                bar.child(h_flex().justify_end().child(self.search_options(cx)))
            })
    }

    fn breadcrumb_strip(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let pane = &mut self.panes[self.pane_target];
        let scroll = &mut pane.breadcrumb_scroll;
        if scroll.navigation_revision != pane.navigation_revision {
            scroll.navigation_revision = pane.navigation_revision;
            reveal_path_end(&scroll.handle);
        }
        let scroll = scroll.handle.clone();
        let resize_scroll = scroll.clone();
        let mut path: Vec<_> = self
            .location()
            .into_iter()
            .flat_map(Path::ancestors)
            .map(|ancestor| {
                let (name, icon) = self.path_appearance(ancestor);
                (
                    Some(Location::directory(ancestor.to_path_buf())),
                    name,
                    icon,
                )
            })
            .collect();
        path.reverse();
        if let Some(location @ (Location::Tag { .. } | Location::Trash)) = self.current_location() {
            let (name, icon) = self.location_appearance(Some(location), cx);
            path.push((None, name, icon));
        }
        if let Some(Location::TrashFolder {
            root,
            relative,
            name,
        }) = self.current_location()
        {
            path.push((Some(Location::Trash), "回收站".to_owned(), IconName::Trash));
            path.extend(
                relative
                    .0
                    .ancestors()
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .map(|part| {
                        let location = Location::TrashFolder {
                            root: root.clone(),
                            relative: SavedPath(part.to_owned()),
                            name: name.clone(),
                        };
                        let (label, icon) = self.location_appearance(Some(&location), cx);
                        (Some(location), label, icon)
                    }),
            );
        }
        let active_index = path.len().checked_sub(1);
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let foreground = theme.foreground;
        let hover = theme.list_hover;

        let segments = path
            .into_iter()
            .enumerate()
            .map(|(index, (destination, name, icon))| {
                let active = active_index == Some(index);
                let name: SharedString = name.into();
                let segment = h_flex()
                    .id(("path-segment", index))
                    .flex_shrink_0()
                    .h_7()
                    .gap_1()
                    .px_2()
                    .rounded_md()
                    .text_color(if active { foreground } else { muted })
                    .text_sm()
                    .whitespace_nowrap()
                    .when(active, StyledExt::font_semibold)
                    .when_some(destination.filter(|_| !active), |segment, destination| {
                        segment
                            .role(Role::Link)
                            .cursor_pointer()
                            // 滚动时排版与绘制的悬停状态可能不同，文字颜色保持一致。
                            .hover(move |style| style.bg(hover))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.visit(destination.clone(), window, cx);
                            }))
                    })
                    .when(index == 0, |segment| {
                        segment.child(Icon::new(icon).size(px(15.)).flex_shrink_0())
                    })
                    .child(name);

                h_flex()
                    .flex_shrink_0()
                    .gap_0p5() // 右侧间距
                    .when(index > 0, |item| {
                        item.child(
                            Icon::new(IconName::ChevronRight)
                                .size(px(14.))
                                .flex_shrink_0()
                                .text_color(muted),
                        )
                    })
                    .child(segment)
            });

        h_flex()
            .flex_1()
            .min_w_0()
            .max_w_full()
            .relative()
            .on_prepaint(move |bounds, _, _| {
                if bounds.size.width != resize_scroll.bounds().size.width
                    && resize_scroll.offset().x + resize_scroll.max_offset().x <= Pixels::ZERO
                {
                    reveal_path_end(&resize_scroll);
                }
            })
            .child(
                h_flex()
                    .id("breadcrumb-scroll")
                    .w_full()
                    .h_7()
                    .overflow_hidden()
                    .overflow_x_scroll()
                    .track_scroll(&scroll)
                    .gap_0p5() // IconName::ChevronRight 的左侧间距
                    .children(segments),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(SCROLLBAR_HEIGHT)
                    .child(
                        Scrollbar::horizontal(&scroll)
                            .id("breadcrumb-scrollbar")
                            .viewport_from_layout()
                            .mode(ScrollbarMode::Hover)
                            .styles(|styles| {
                                styles
                                    .track(|track| track.width(SCROLLBAR_HEIGHT))
                                    .thumb(|thumb| thumb.width(px(2.)).inset(px(2.)))
                                    .thumb_active(|thumb| thumb.width(px(4.)).inset(px(1.)))
                            }),
                    ),
            )
    }

    fn search_options(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let browser = &self.pane().browser;
        let options = browser.search_options;
        let button = |id, label, title, enabled, next| {
            Button::new(id)
                .ghost()
                .compact()
                .xsmall()
                .label(label)
                .accessibility_label(title)
                .tooltip(title)
                .selected(enabled)
                .toggled(enabled)
                .on_click(cx.listener(move |this, _, window, cx| {
                    let search = this.pane().search.clone();
                    let query = search.read(cx).value();
                    this.update_search(&query, next, cx);
                    search.update(cx, |input, cx| input.focus(window, cx));
                }))
        };
        let error = browser.search_error().map(|error| {
            SharedString::from(
                error
                    .lines()
                    .next_back()
                    .unwrap_or(error)
                    .trim_start_matches("error: ")
                    .to_owned(),
            )
        });
        h_flex()
            .flex_shrink_0()
            .gap_0p5()
            .when_some(error, |suffix, error| {
                suffix.child(
                    div()
                        .id("search-regex-error")
                        .aria_label("正则表达式无效")
                        .tooltip(move |window, cx| Tooltip::new(error.clone()).build(window, cx))
                        .child(div().px_1().text_color(cx.theme().danger).child("!")),
                )
            })
            .child(button(
                "search-case-sensitive",
                "Aa",
                "区分大小写",
                options.case_sensitive,
                SearchOptions {
                    case_sensitive: !options.case_sensitive,
                    ..options
                },
            ))
            .child(button(
                "search-regex",
                ".*",
                "使用正则表达式",
                options.regex,
                SearchOptions {
                    regex: !options.regex,
                    ..options
                },
            ))
    }
}
