use settings::config::bookmark::BookmarkKind;
use settings::config::general::ThemePreference;
use settings::config::tab::SplitLayout;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Input;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, Selectable, Sizable, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    Anchor, Context, InteractiveElement, IntoElement, ParentElement, Pixels, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use super::browser::SearchOptions;
use super::preferences::{ActivePreferences, save_theme_preference};
use crate::app::App;
use crate::components::{TitleBarLayout, icon_button, title_bar, with_tooltip};
use crate::style::{SEARCH_MAX_WIDTH, TITLE_ICON_SIZE};

impl App {
    pub(in crate::app) fn title_bar(
        &self,
        window: &mut Window,
        radius: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let home = self.home().map(ToOwned::to_owned);
        let home_disabled = home.as_deref() == self.location() || home.is_none();
        let bookmarked = self
            .location()
            .is_some_and(|path| self.bookmarks.read(cx).find(path).is_some());
        let bookmark_label = if bookmarked {
            "从书签移除"
        } else {
            "将当前目录添加到书签"
        };
        let navigation = h_flex()
            .w_full()
            .max_w(SEARCH_MAX_WIDTH + px(216.))
            .min_w_0()
            .gap_1()
            .child(with_tooltip(
                icon_button("back", IconName::ArrowLeft, "后退")
                    .disabled(!self.can_go_back())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.go_back(window, cx);
                    })),
                "后退",
            ))
            .child(with_tooltip(
                icon_button("forward", IconName::ArrowRight, "前进")
                    .disabled(!self.can_go_forward())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.go_forward(window, cx);
                    })),
                "前进",
            ))
            .child(with_tooltip(
                icon_button("home", IconName::House, "返回主文件夹")
                    .disabled(home_disabled)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(home) = &home {
                            this.navigate(home.clone(), window, cx);
                        }
                    })),
                "返回主文件夹",
            ))
            .child(with_tooltip(
                icon_button("refresh", IconName::RefreshCw, "刷新")
                    .disabled(self.current_location().is_none())
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_directory(cx))),
                "刷新",
            ))
            .child(with_tooltip(
                icon_button("bookmark-directory", IconName::Bookmark, bookmark_label)
                    .toggled(bookmarked)
                    .disabled(self.location().is_none())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(path) = this.location().map(ToOwned::to_owned) {
                            this.set_bookmark(path, BookmarkKind::Directory, !bookmarked, cx);
                        }
                    })),
                bookmark_label,
            ))
            .child(self.new_tab_button(cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .max_w(SEARCH_MAX_WIDTH)
                    .ml_2()
                    .key_context("SearchField")
                    .child(
                        Input::new(&self.pane().search)
                            .prefix(Icon::new(IconName::Search).size(TITLE_ICON_SIZE))
                            .cleanable(true)
                            .suffix(self.search_options(cx)),
                    ),
            );

        let shortcuts = &cx.global::<ActivePreferences>().0.shortcuts;
        let split_button = |layout, id, icon, open_label: &'static str, shortcuts: &[String]| {
            let can_split = self.can_split(layout);
            let merge_label = match layout {
                SplitLayout::SideBySide if !can_split && self.can_merge_horizontal() => {
                    Some("合并左右分栏")
                }
                SplitLayout::Stacked if self.can_merge_vertical() => Some("合并当前列"),
                _ => None,
            };
            let merge = merge_label.is_some();
            let label = merge_label.unwrap_or(open_label);
            let tooltip = if merge {
                label.to_owned()
            } else {
                super::keymap::shortcut_tooltip(label, shortcuts)
            };
            with_tooltip(
                icon_button(id, icon, label)
                    .disabled(!can_split && !merge)
                    .toggled(merge)
                    .on_click(
                        cx.listener(move |this, _, window, cx| match (layout, merge) {
                            (SplitLayout::SideBySide, true) => this.merge_horizontal(window, cx),
                            (SplitLayout::Stacked, true) => this.merge_current_column(window, cx),
                            _ => this.open_split(layout, true, window, cx),
                        }),
                    ),
                tooltip,
            )
        };
        let split_controls = h_flex()
            .child(split_button(
                SplitLayout::SideBySide,
                "split-right",
                IconName::Columns3,
                "左右分栏",
                shortcuts.split_pane.as_slice(),
            ))
            .child(split_button(
                SplitLayout::Stacked,
                "split-down",
                IconName::Rows2,
                "上下分栏",
                shortcuts.split_down.as_slice(),
            ));

        // 两处拖拽区独立记录按下状态，区外点击只清除对应区域的状态。
        let title_drag = window.use_state(cx, |_, _| false);
        let toolbar_drag = window.use_state(cx, |_, _| false);
        title_bar(
            navigation,
            h_flex()
                .flex_shrink_0()
                .gap_2()
                .child(split_controls)
                .child(self.theme_menu(cx)),
            TitleBarLayout {
                radius,
                sidebar_width: self
                    .sidebar_resizable_state
                    .read(cx)
                    .sizes()
                    .first()
                    .copied()
                    .unwrap_or(self.sidebar_width),
            },
            cx.listener(|this, _, _, cx| this.open_preferences(cx)),
            window,
            [title_drag, toolbar_drag],
            cx,
        )
    }

    fn theme_menu(&self, cx: &Context<Self>) -> Popover {
        let selected = cx.global::<ActivePreferences>().0.general.theme;
        let (icon, label) = theme_appearance(selected);
        let owner = cx.weak_entity();
        Popover::new("theme-menu")
            .anchor(Anchor::TopCenter)
            .p_1()
            .trigger(icon_button("theme-trigger", icon, "主题").tooltip(format!("主题 · {label}")))
            .content(move |_, _, cx| {
                let selected = cx.global::<ActivePreferences>().0.general.theme;
                v_flex().items_center().gap_1().children(
                    [
                        ThemePreference::System,
                        ThemePreference::Light,
                        ThemePreference::Dark,
                    ]
                    .into_iter()
                    .map(|theme| {
                        let (icon, label) = theme_appearance(theme);
                        let owner = owner.clone();
                        icon_button(label, icon, label)
                            .small()
                            .tooltip(label)
                            .selected(selected == theme)
                            .toggled(selected == theme)
                            .on_click(cx.listener(move |popup, _, window, cx| {
                                popup.dismiss(window, cx);
                                let _ = owner.update(cx, |_, cx| {
                                    save_theme_preference(theme, cx);
                                    cx.notify();
                                });
                            }))
                    }),
                )
            })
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

fn theme_appearance(mode: ThemePreference) -> (IconName, &'static str) {
    match mode {
        ThemePreference::System => (IconName::Monitor, "系统"),
        ThemePreference::Light => (IconName::Sun, "明亮"),
        ThemePreference::Dark => (IconName::Moon, "黑暗"),
    }
}
