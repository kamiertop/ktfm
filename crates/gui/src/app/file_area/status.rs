use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::base::{Disableable as _, Selectable as _};
use gpui_kit::component::button::Button;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Anchor, ClipboardItem, Pixels, div, px};
use settings::config::terminal::TerminalMode;
use settings::config::view::ViewMode;

use super::{App, STATUS_COMPACT_WIDTH, STATUS_TIGHT_WIDTH};
use crate::app::file_operations::FileAction;
use crate::app::file_table::file_columns_controls;
use crate::app::preferences::ActivePreferences;
use crate::components::{icon_button, with_anchored_tooltip};

fn next_view_mode(mode: ViewMode) -> (ViewMode, IconName, &'static str) {
    match mode {
        ViewMode::List => (ViewMode::Grid, IconName::Rows3, "切换到网格视图"),
        ViewMode::Grid => (ViewMode::List, IconName::LayoutGrid, "切换到列表视图"),
    }
}

fn hidden_files_control(show_hidden: bool) -> (IconName, &'static str) {
    if show_hidden {
        (IconName::Eye, "隐藏隐藏文件")
    } else {
        (IconName::EyeOff, "显示隐藏文件")
    }
}

impl App {
    pub(in crate::app) fn copy_path_button(
        &self,
        path: Option<PathBuf>,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let label = "复制路径";
        with_anchored_tooltip(
            "copy-path",
            icon_button("copy-full-path", IconName::Copy, label)
                .small()
                .when(compact, |button| button.with_size(px(20.)))
                .disabled(path.is_none())
                .on_click(cx.listener(move |this, _, _, cx| {
                    let Some(path) = path.as_deref() else { return };
                    if let Some(text) = path.to_str() {
                        cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
                        this.panes[this.pane_target].browser.action_error = None;
                    } else {
                        this.panes[this.pane_target].browser.action_error =
                            Some("无法复制路径：文件名不是有效的 UTF-8 文本".into());
                    }
                    cx.notify();
                })),
            label,
        )
    }

    pub(super) fn file_status_tools(
        &self,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let pane = self.pane();
        let pane_id = pane.id;
        let list = pane.view_mode == ViewMode::List;
        let in_trash = self.in_trash();
        let at_trash_root = self.at_trash_root();
        let compact = width < STATUS_COMPACT_WIDTH;
        let tight = width < STATUS_TIGHT_WIDTH;
        let external = cx.global::<ActivePreferences>().0.terminal.mode == TerminalMode::External;
        let terminal_visible = !external && self.embedded_terminal_visible();
        let terminal_label = if external {
            "打开外部终端"
        } else if terminal_visible {
            "隐藏内嵌终端"
        } else {
            "打开内嵌终端"
        };
        let owner = cx.weak_entity();
        h_flex()
            .flex_shrink_0()
            .gap_1()
            .when(tight, |tools| tools.gap(px(1.)))
            .when(!in_trash, |tools| {
                tools.child(with_anchored_tooltip(
                    "file-status-terminal",
                    icon_button(
                        "file-status-terminal-trigger",
                        IconName::SquareTerminal,
                        terminal_label,
                    )
                    .small()
                    .when(tight, |button| button.with_size(px(16.)))
                    .selected(terminal_visible)
                    .toggled(terminal_visible)
                    .disabled(external && self.location().is_none())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.with_pane(pane_id, |this| this.toggle_terminal(window, cx));
                    })),
                    terminal_label,
                ))
            })
            .when(!compact, |tools| {
                tools
                    .child(self.view_switch_button(cx))
                    .when(!at_trash_root, |tools| {
                        tools.child(self.hidden_files_button(cx))
                    })
            })
            .when(at_trash_root, |tools| {
                tools.children(
                    [
                        (
                            FileAction::RestoreTrash,
                            IconName::RotateCcw,
                            "还原",
                            self.can_restore_trash(),
                        ),
                        (
                            FileAction::EmptyTrash,
                            IconName::Trash,
                            "清空回收站",
                            self.can_empty_trash(),
                        ),
                    ]
                    .into_iter()
                    .map(|(action, icon, label, enabled)| {
                        with_anchored_tooltip(
                            label,
                            icon_button(label, icon, label)
                                .small()
                                .when(tight, |button| button.with_size(px(16.)))
                                .disabled(!enabled)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.with_pane(pane_id, |this| {
                                        this.file_action(action, None, window, cx)
                                    });
                                })),
                            label,
                        )
                    }),
                )
            })
            .when(!in_trash, |tools| {
                tools.child(with_anchored_tooltip(
                    "file-status-properties",
                    icon_button("file-status-properties-trigger", IconName::Info, "属性")
                        .small()
                        .when(tight, |button| button.with_size(px(16.)))
                        .disabled(
                            pane.browser.single_selected_entry().is_none()
                                && self.location().is_none(),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.with_pane(pane_id, |this| this.open_status_properties(window, cx));
                        })),
                    "属性",
                ))
            })
            .when(compact || list, |tools| {
                tools.child(
                    Popover::new("file-status-more")
                        .anchor(Anchor::BottomRight)
                        .trigger(
                            icon_button(
                                "file-status-more-trigger",
                                IconName::Ellipsis,
                                if compact {
                                    "更多文件浏览操作"
                                } else {
                                    "列表列设置"
                                },
                            )
                            .small()
                            .when(tight, |button| button.with_size(px(16.))),
                        )
                        .content(move |_, _, cx| {
                            let app = owner.upgrade();
                            let status_actions = app.and_then(|app| {
                                let app = app.read(cx);
                                let pane = app.panes.iter().find(|pane| pane.id == pane_id)?;
                                Some((pane.view_mode, pane.browser.show_hidden))
                            });
                            let mut panel = v_flex().gap_2().min_w(px(174.));
                            if let Some((mode, show_hidden)) = status_actions.filter(|_| compact) {
                                let pane_owner = owner.clone();
                                let (next, _, label) = next_view_mode(mode);
                                panel = panel.child(
                                    Button::new("switch-view").small().label(label).on_click(
                                        move |_, _, cx| {
                                            let _ = pane_owner.update(cx, |app, cx| {
                                                app.with_pane(pane_id, |app| {
                                                    app.set_view_mode(next, cx)
                                                });
                                            });
                                        },
                                    ),
                                );
                                if !at_trash_root {
                                    let pane_owner = owner.clone();
                                    panel = panel.child(
                                        Button::new("toggle-hidden")
                                            .small()
                                            .label(hidden_files_control(show_hidden).1)
                                            .on_click(move |_, _, cx| {
                                                let _ = pane_owner.update(cx, |app, cx| {
                                                    app.with_pane(pane_id, |app| {
                                                        app.set_show_hidden_files(!show_hidden, cx)
                                                    });
                                                });
                                            }),
                                    );
                                }
                            }
                            panel.when(
                                status_actions.map_or(list, |(mode, _)| mode == ViewMode::List),
                                |panel| {
                                    panel
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(cx.theme().muted_foreground)
                                                .child("列表列设置"),
                                        )
                                        .child(
                                            div()
                                                .max_h(px(230.))
                                                .child(file_columns_controls(cx))
                                                .overflow_y_scrollbar(),
                                        )
                                },
                            )
                        }),
                )
            })
    }

    pub(super) fn hidden_files_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let show_hidden = self.panes[self.pane_target].browser.show_hidden;
        let (icon, label) = hidden_files_control(show_hidden);
        with_anchored_tooltip(
            "hidden-files",
            icon_button("toggle-hidden-files", icon, label)
                .small()
                .selected(show_hidden)
                .toggled(show_hidden)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.set_show_hidden_files(
                        !this.panes[this.pane_target].browser.show_hidden,
                        cx,
                    );
                })),
            label,
        )
    }

    pub(super) fn view_switch_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (mode, icon, label) = next_view_mode(self.pane().view_mode);

        with_anchored_tooltip(
            "file-view-mode",
            icon_button("switch-file-view", icon, label)
                .small()
                .on_click(cx.listener(move |this, _, _, cx| this.set_view_mode(mode, cx))),
            label,
        )
    }
}
