use settings::config::bookmark::BookmarkKind;
use settings::config::general::ThemePreference;
use settings::config::tab::SplitLayout;

use gpui_kit::assets::IconName;
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::button::{ButtonCustomVariant, ButtonVariants};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::scroll::{Scrollbar, ScrollbarMode};
use gpui_kit::component::{ActiveTheme, Disableable, Selectable, h_flex, v_flex};
use gpui_kit::{Anchor, Context, IntoElement, ParentElement, Styled, Window, div, px};

use super::preferences::{ActivePreferences, save_theme_preference};
use crate::app::App;
use crate::components::{button_group, title_bar, title_icon_button, with_tooltip};
use crate::style::toolbar_border_color;

impl App {
    pub(in crate::app) fn title_bar(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let home = self.home().map(ToOwned::to_owned);
        let home_disabled = home.as_deref() == self.location() || home.is_none();
        let bookmarked = self
            .location()
            .is_some_and(|path| self.bookmarks.read(cx).find(path).is_some());
        let bookmark_label = if bookmarked {
            tr!("file.remove_bookmark")
        } else {
            tr!("toolbar.bookmark_current_folder")
        };
        let navigation = h_flex()
            .flex_shrink_0()
            .gap_1()
            .child(
                button_group(toolbar_border_color(cx.theme()))
                    .bg(cx.theme().background)
                    .child(with_tooltip(
                        title_icon_button(
                            "back",
                            IconName::ArrowLeft,
                            tr!("command.navigate_back"),
                        )
                        .rounded(px(0.))
                        .disabled(!self.can_go_back())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.go_back(window, cx);
                        })),
                        tr!("command.navigate_back"),
                    ))
                    .child(with_tooltip(
                        title_icon_button(
                            "forward",
                            IconName::ArrowRight,
                            tr!("command.navigate_forward"),
                        )
                        .rounded(px(0.))
                        .disabled(!self.can_go_forward())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.go_forward(window, cx);
                        })),
                        tr!("command.navigate_forward"),
                    ))
                    .child(with_tooltip(
                        title_icon_button("go-up", IconName::ArrowUp, tr!("toolbar.parent_folder"))
                            .rounded(px(0.))
                            .disabled(self.parent_location().is_none())
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(parent) = this.parent_location() {
                                    this.visit(parent, window, cx);
                                }
                            })),
                        tr!("toolbar.parent_folder"),
                    )),
            )
            .child(with_tooltip(
                title_icon_button("home", IconName::House, tr!("toolbar.go_home"))
                    .disabled(home_disabled)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(home) = &home {
                            this.navigate(home.clone(), window, cx);
                        }
                    })),
                tr!("toolbar.go_home"),
            ))
            .child(with_tooltip(
                title_icon_button("refresh", IconName::RefreshCw, tr!("preferences.refresh"))
                    .disabled(self.current_location().is_none())
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_directory(cx))),
                tr!("preferences.refresh"),
            ))
            .child(with_tooltip(
                title_icon_button("bookmark-directory", IconName::Bookmark, bookmark_label)
                    .toggled(bookmarked)
                    .disabled(self.location().is_none())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(path) = this.location().map(ToOwned::to_owned) {
                            this.set_bookmark(path, BookmarkKind::Directory, !bookmarked, cx);
                        }
                    })),
                bookmark_label,
            ))
            .child(self.new_tab_button(cx));

        let shortcuts = &cx.global::<ActivePreferences>().0.shortcuts;
        let split_button = |layout, id, icon, open_label: &'static str, shortcuts: &[String]| {
            let can_split = self.can_split(layout);
            let merge_label = match layout {
                SplitLayout::SideBySide if !can_split && self.can_merge_horizontal() => {
                    Some(tr!("toolbar.merge_horizontal_panes"))
                }
                SplitLayout::Stacked if self.can_merge_vertical() => {
                    Some(tr!("toolbar.merge_current_column"))
                }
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
                title_icon_button(id, icon, label)
                    .rounded(px(0.))
                    .disabled(!can_split && !merge)
                    .selected(merge)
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
        let split_controls = button_group(toolbar_border_color(cx.theme()))
            .bg(cx.theme().background)
            .child(split_button(
                SplitLayout::SideBySide,
                "split-right",
                IconName::Columns3,
                tr!("toolbar.split_horizontally"),
                shortcuts.split_pane.as_slice(),
            ))
            .child(split_button(
                SplitLayout::Stacked,
                "split-down",
                IconName::Rows2,
                tr!("toolbar.split_vertically"),
                shortcuts.split_down.as_slice(),
            ));
        let show_hidden = self.pane().browser.show_hidden;
        let (hidden_icon, hidden_label) = if show_hidden {
            (IconName::Eye, tr!("toolbar.hide_hidden_files_in_this_pane"))
        } else {
            (
                IconName::EyeOff,
                tr!("toolbar.show_hidden_files_in_this_pane"),
            )
        };
        let hidden_files = with_tooltip(
            title_icon_button("toggle-hidden-files", hidden_icon, hidden_label)
                .disabled(self.at_trash_root())
                .custom(ButtonCustomVariant::new(cx))
                .toggled(show_hidden)
                .on_click(cx.listener(|this, _, _, cx| {
                    if !this.at_trash_root() && this.pane_changes_allowed() {
                        this.set_show_hidden_files(!this.pane().browser.show_hidden, cx);
                    }
                })),
            super::keymap::shortcut_tooltip(hidden_label, &shortcuts.toggle_hidden),
        );

        let tabs = self.show_tab_bar().then(|| {
            let scroll = self.tab_scroll.clone();
            let active = self.active_tab;
            // 仅在可用宽度变化时重新定位，避免重绘打断手动滚动。
            div()
                .relative()
                .flex_1()
                .min_w(px(112.))
                .h_7()
                .on_prepaint(move |bounds, _, _| {
                    if bounds.size.width != scroll.bounds().size.width {
                        scroll.scroll_to_item(active);
                    }
                })
                .child(self.tab_bar(cx).absolute().inset_0().rounded_md())
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(5.))
                        .child(
                            Scrollbar::horizontal(&self.tab_scroll)
                                .id("tabs-scrollbar")
                                .viewport_from_layout()
                                .mode(ScrollbarMode::Hover)
                                .styles(|styles| {
                                    styles
                                        .track(|track| track.width(px(5.)))
                                        .thumb(|thumb| thumb.width(px(2.)).inset(px(1.5)))
                                        .thumb_active(|thumb| thumb.width(px(3.)).inset(px(1.)))
                                }),
                        ),
                )
        });
        title_bar(
            navigation,
            tabs,
            h_flex()
                .flex_shrink_0()
                .gap_1()
                .child(hidden_files)
                .child(split_controls)
                .child(with_tooltip(
                    title_icon_button(
                        "workspaces",
                        IconName::PanelsTopLeft,
                        tr!("toolbar.workspace"),
                    )
                    .on_click(cx.listener(|app, _, window, cx| app.open_workspaces(window, cx))),
                    tr!("toolbar.workspace"),
                ))
                .child(self.theme_menu(cx)),
            self.sidebar_resizable_state
                .read(cx)
                .sizes()
                .first()
                .copied()
                .unwrap_or(self.sidebar_width),
            cx.listener(|this, _, _, cx| this.open_preferences(cx)),
            window,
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
            .trigger(
                title_icon_button("theme-trigger", icon, tr!("preferences.theme"))
                    .tooltip(tr!("toolbar.theme", label = label)),
            )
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
                        title_icon_button(label, icon, label)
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
}

fn theme_appearance(mode: ThemePreference) -> (IconName, &'static str) {
    match mode {
        ThemePreference::System => (IconName::Monitor, tr!("preferences.system")),
        ThemePreference::Light => (IconName::Sun, tr!("preferences.light")),
        ThemePreference::Dark => (IconName::Moon, tr!("preferences.dark")),
    }
}
