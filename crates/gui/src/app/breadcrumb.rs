use std::path::{Path, PathBuf};

use gpui_kit::assets::IconName;
use gpui_kit::base::{ElementExt as _, Selectable as _, StyledExt};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{CursorStyle, Pixels, Role, ScrollHandle, SharedString, Window, div, point, px};
use settings::config::tab::Location;
use settings::config::workspace::SavedPath;

use super::browser::{SearchOptions, is_navigation_path};
use super::file_icon::{entry_icon_fallback, file_icon};
use super::tabs::PageDrag;
use crate::app::App;
use crate::components::{icon_button, with_anchored_tooltip};
use crate::style::{NAVIGATION_LEFT_INSET, focus_tint_background, pane_focus_color};

const SCROLLBAR_HEIGHT: Pixels = px(6.);

#[derive(Default)]
pub(super) struct BreadcrumbScroll {
    handle: ScrollHandle,
    navigation_revision: u64,
    selected_path: Option<PathBuf>,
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let searching = self.pane().search_visible();
        let split = self.tab().panes.len() > 1;
        let active_split = self.is_active_split_pane();
        let compact = width < px(190.);
        let tight = width < px(150.);
        let theme = cx.theme();
        let accent = pane_focus_color(theme.mode);
        let bar_background = if active_split {
            focus_tint_background(theme)
        } else if split {
            theme.title_bar
        } else {
            theme.background
        };
        let bar_border = if active_split {
            accent.opacity(0.75)
        } else {
            theme.border
        };
        let field_background = theme.background;
        let field = if searching {
            let options = &self.pane().browser.search_options;
            let local = options.local_filter();
            let scope = if local {
                tr!("search.current_folder").to_owned()
            } else {
                self.location_appearance(self.current_location(), cx).0
            };
            let path_input =
                options.accepts_paths() && is_navigation_path(&self.pane().search.read(cx).value());
            let input = h_flex()
                .flex_1()
                .min_w_0()
                .when(
                    (local || width >= px(340.)) && !tight && !path_input,
                    |field| {
                        field.child(
                            div()
                                .ml_1()
                                .mr_1()
                                .px_1p5()
                                .py_0p5()
                                .rounded_sm()
                                .bg(theme.sidebar_accent)
                                .max_w(px(112.))
                                .truncate()
                                .text_xs()
                                .text_color(theme.foreground)
                                .child(scope),
                        )
                    },
                )
                .child(
                    div().flex_1().min_w_0().child(
                        Input::new(&self.pane().search)
                            .small()
                            .appearance(false)
                            .when(!compact, |input| input.suffix(self.search_options(cx))),
                    ),
                )
                .into_any_element();
            self.path_editor_view(input, cx).into_any_element()
        } else {
            self.breadcrumb_strip(window, cx).into_any_element()
        };
        let search_toggle = if searching {
            icon_button(
                "close-pane-search",
                IconName::X,
                tr!("search.close_navigation_input"),
            )
            .on_click(cx.listener(|this, _, window, cx| this.cancel_search(window, cx)))
        } else {
            icon_button(
                "open-pane-search",
                IconName::Search,
                tr!("search.edit_path_or_search"),
            )
            .on_click(cx.listener(|this, _, window, cx| this.focus_search(window, cx)))
        };
        let selected_path = self
            .pane()
            .browser
            .single_selected_entry()
            .filter(|_| !matches!(self.current_location(), Some(Location::TrashFolder { .. })))
            .and_then(vfs::Entry::display_path)
            .map(Path::to_owned);
        let copy_path = selected_path.or_else(|| self.location().map(Path::to_owned));
        let copy_button = self.copy_path_button(copy_path, compact, cx);
        let (inline_actions, actions_below) = if tight && !searching {
            (None, Some(copy_button))
        } else {
            (Some(copy_button), None)
        };
        v_flex()
            .w_full()
            .flex_shrink_0()
            .min_w_0()
            .bg(bar_background)
            .border_b_1()
            .border_color(bar_border)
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
                            .h(px(30.))
                            .when(searching, |field| {
                                field.px_1().rounded_md().bg(field_background)
                            })
                            .child(field)
                            .children(inline_actions)
                            .child(with_anchored_tooltip(
                                "pane-search",
                                search_toggle
                                    .small()
                                    .when(compact, |button| button.with_size(px(20.))),
                                if searching {
                                    tr!("search.close_navigation_input")
                                } else {
                                    tr!("search.edit_path_or_search")
                                },
                            )),
                    )
                    .child(self.browser_view_tools(width, cx)),
            )
            .children(actions_below.map(|actions| h_flex().justify_end().child(actions)))
            .when(
                searching && self.pane().browser.search_options.content(),
                |bar| {
                    let pane = self.pane();
                    let enabled = pane.browser.search_options.git_ignore;
                    bar.child(
                        h_flex()
                            .gap_1p5()
                            .when(width < px(380.), |row| row.flex_col().items_stretch())
                            .child(
                                div()
                                    .min_w_0()
                                    .when(width >= px(380.), Styled::flex_1)
                                    .child(Input::new(&pane.filters[0]).small()),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .when(width >= px(380.), Styled::flex_1)
                                    .child(Input::new(&pane.filters[1]).small()),
                            )
                            .child(
                                Button::new("respect-gitignore")
                                    .label(".gitignore")
                                    .xsmall()
                                    .toggled(enabled)
                                    .tooltip(tr!("search.respect_gitignore"))
                                    .on_click(cx.listener(|app, _, window, cx| {
                                        let mut options = app.pane().browser.search_options.clone();
                                        options.git_ignore = !options.git_ignore;
                                        app.change_search_options(options, window, cx);
                                    })),
                            ),
                    )
                },
            )
            .when(searching && compact, |bar| {
                bar.child(h_flex().justify_end().child(self.search_options(cx)))
            })
    }

    fn breadcrumb_strip(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let split = self.tab().panes.len() > 1;
        let pane = self.pane_mut();
        let pane_id = pane.id;
        let selected_path = pane
            .browser
            .single_selected_entry()
            .map(|entry| &entry.path);
        let scroll = &mut pane.breadcrumb_scroll;
        if scroll.navigation_revision != pane.navigation_revision
            || scroll.selected_path.as_ref() != selected_path
        {
            scroll.navigation_revision = pane.navigation_revision;
            scroll.selected_path = selected_path.cloned();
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
        if let Some(location @ (Location::Recent | Location::Tag { .. } | Location::Trash)) =
            self.current_location()
        {
            let (name, icon) = self.location_appearance(Some(location), cx);
            path.push((None, name, icon));
        }
        if let Some(Location::TrashFolder {
            root,
            relative,
            name,
        }) = self.current_location()
        {
            path.push((
                Some(Location::Trash),
                tr!("search.trash").to_owned(),
                IconName::Trash,
            ));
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
        let mut selected_icon = self.pane().browser.single_selected_entry().map(|entry| {
            let fallback = entry_icon_fallback(entry);
            let label = if self.current_location() == Some(&Location::Recent) {
                entry.path.display().to_string()
            } else {
                entry.name.to_string_lossy().into_owned()
            };
            path.push((None, label, fallback));
            file_icon(entry.kind, &entry.path, fallback, px(15.), window, cx)
        });
        let active_index = path.len().checked_sub(1);
        let theme = cx.theme();
        let active_split = self.is_active_split_pane();
        let muted = if active_split {
            theme.foreground.opacity(0.72)
        } else {
            theme.muted_foreground
        };
        // 分栏时未选中侧当前路径文字略微弱化，选中侧保持清晰前景色以防底色同频降低对比度。
        let foreground = if active_split || !split {
            theme.foreground
        } else {
            theme.muted_foreground
        };
        // 选中分栏导航栏带强调底色，普通 list_hover 对比度不足，改为基于前景色的半透明悬停底。
        let hover = if active_split {
            theme
                .foreground
                .opacity(if theme.mode.is_dark() { 0.14 } else { 0.09 })
        } else {
            theme.list_hover
        };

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
                    .px_1()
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
                                cx.stop_propagation();
                                this.visit(destination.clone(), window, cx);
                            }))
                    })
                    .when(
                        index == 0 && !(active && selected_icon.is_some()),
                        |segment| segment.child(Icon::new(icon).size(px(15.)).flex_shrink_0()),
                    )
                    .children(if active { selected_icon.take() } else { None })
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
                    .cursor_text()
                    .on_click(cx.listener(|this, _, window, cx| this.focus_search(window, cx)))
                    .w_full()
                    .h_7()
                    .overflow_hidden()
                    .overflow_x_scroll()
                    .track_scroll(&scroll)
                    .gap_0p5() // IconName::ChevronRight 的左侧间距
                    .children(segments)
                    // 拖拽仅绑定路径末尾的空白，单击仍由路径栏进入编辑模式。
                    .when(split, |strip| {
                        strip.child(
                            div()
                                .id("pane-drag-handle")
                                .flex_1()
                                .min_w(px(18.))
                                .h_full()
                                .cursor(CursorStyle::OpenHand)
                                .on_drag(
                                    PageDrag::Pane(pane_id),
                                    Self::page_drag_preview(tr!("search.split_pane").into(), cx),
                                ),
                        )
                    }),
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
        let options = browser.search_options.clone();

        let button = |id, label, title, enabled, next: SearchOptions| {
            Button::new(id)
                .ghost()
                .when(enabled, Button::outline)
                .compact()
                .xsmall()
                .label(label)
                .accessibility_label(title)
                .tooltip(title)
                .selected(enabled)
                .toggled(enabled)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.change_search_options(next.clone(), window, cx);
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
            .pl_1()
            .border_l_1()
            .border_color(cx.theme().border)
            .when_some(error, |suffix, error| {
                suffix.child(
                    div()
                        .id("search-regex-error")
                        .aria_label(tr!("search.invalid_regular_expression"))
                        .tooltip(move |window, cx| Tooltip::new(error.clone()).build(window, cx))
                        .child(div().px_1().text_color(cx.theme().danger).child("!")),
                )
            })
            .when(
                self.location().is_some() && !options.local_filter(),
                |bar| {
                    bar.child(button(
                        "search-ripgrep",
                        "rg",
                        tr!("search.search_file_contents_tab"),
                        options.content(),
                        options.clone().toggled(),
                    ))
                },
            )
            .child(button(
                "search-case-sensitive",
                "Aa",
                tr!("search.match_case"),
                options.case_sensitive,
                SearchOptions {
                    case_sensitive: !options.case_sensitive,
                    ..options.clone()
                },
            ))
            .child(button(
                "search-regex",
                ".*",
                tr!("search.use_regular_expressions"),
                options.regex,
                SearchOptions {
                    regex: !options.regex,
                    ..options.clone()
                },
            ))
    }
}
