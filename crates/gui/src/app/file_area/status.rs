use std::path::PathBuf;

use gpui_kit::assets::IconName;
use gpui_kit::base::{Disableable as _, Selectable as _};
use gpui_kit::component::button::Button;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{ActiveTheme, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Anchor, ClipboardItem, Pixels, div, px};
use settings::config::terminal::TerminalMode;
use settings::config::view::ViewMode;

use super::{App, STATUS_TIGHT_WIDTH};
use crate::app::file_operations::FileAction;
use crate::app::file_table::file_columns_controls;
use crate::app::preferences::ActivePreferences;
use crate::components::{button_group, icon_button, with_anchored_tooltip};

fn view_modes() -> [(ViewMode, IconName, &'static str); 2] {
    [
        (ViewMode::List, IconName::Rows3, tr!("view.list_view")),
        (ViewMode::Grid, IconName::LayoutGrid, tr!("view.grid_view")),
    ]
}

impl App {
    pub(in crate::app) fn copy_path_button(
        &self,
        path: Option<PathBuf>,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let label = tr!("file.copy_path");
        let tooltip = path.as_ref().map_or_else(
            || label.to_owned(),
            |path| format!("{label}\n{}", path.display()),
        );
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
                        this.pane_mut().browser.action_error = None;
                    } else {
                        this.pane_mut().browser.action_error =
                            Some(tr!("view.invalid_path_encoding").into());
                    }
                    cx.notify();
                })),
            tooltip,
        )
    }

    pub(super) fn file_status_tools(
        &self,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let pane = self.pane();
        let pane_id = pane.id;
        let in_trash = self.in_trash();
        let at_trash_root = self.at_trash_root();
        let tight = width < STATUS_TIGHT_WIDTH;
        let external = cx.global::<ActivePreferences>().0.terminal.mode == TerminalMode::External;
        let terminal_visible = !external && self.embedded_terminal_visible();
        let terminal_label = if external {
            tr!("file.open_external_terminal")
        } else if terminal_visible {
            tr!("view.hide_embedded_terminal")
        } else {
            tr!("view.open_embedded_terminal")
        };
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
            .when(at_trash_root, |tools| {
                tools.children(
                    [
                        (
                            FileAction::RestoreTrash,
                            IconName::RotateCcw,
                            tr!("view.restore"),
                            self.can_restore_trash(),
                        ),
                        (
                            FileAction::EmptyTrash,
                            IconName::Trash,
                            tr!("file.empty_trash"),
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
                    icon_button(
                        "file-status-properties-trigger",
                        IconName::Info,
                        tr!("file.properties"),
                    )
                    .small()
                    .when(tight, |button| button.with_size(px(16.)))
                    .disabled(
                        pane.browser.single_selected_entry().is_none() && self.location().is_none(),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.with_pane(pane_id, |this| this.open_status_properties(window, cx));
                    })),
                    tr!("file.properties"),
                ))
            })
    }

    pub(in crate::app) fn browser_view_tools(
        &self,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let pane = self.pane();
        let pane_id = pane.id;
        let mode = pane.view_mode;
        let compact = width < px(260.);
        let tight = width < px(190.);
        let owner = cx.weak_entity();
        h_flex()
            .flex_shrink_0()
            .gap_1()
            .when(!compact, |tools| {
                tools.child(button_group(cx.theme().border).children(view_modes().map(
                    |(view, icon, label)| {
                        with_anchored_tooltip(
                            label,
                            icon_button(label, icon, label)
                                .small()
                                .rounded(px(0.))
                                .selected(mode == view)
                                .toggled(mode == view)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.with_pane(pane_id, |this| this.set_view_mode(view, cx));
                                })),
                            label,
                        )
                    },
                )))
            })
            .when(compact || mode == ViewMode::List, |tools| {
                let icon = if compact {
                    if mode == ViewMode::List {
                        IconName::Rows3
                    } else {
                        IconName::LayoutGrid
                    }
                } else {
                    IconName::Ellipsis
                };
                tools.child(
                    Popover::new("browser-view-menu")
                        .anchor(Anchor::TopRight)
                        .trigger(
                            icon_button("browser-view-trigger", icon, tr!("view.view_options"))
                                .small()
                                .when(tight, |button| button.with_size(px(20.))),
                        )
                        .content(move |_, _, cx| {
                            let Some(mode) = owner.upgrade().and_then(|app| {
                                let pane = app
                                    .read(cx)
                                    .tab()
                                    .panes
                                    .iter()
                                    .find(|pane| pane.id == pane_id)?;
                                Some(pane.view_mode)
                            }) else {
                                return v_flex();
                            };
                            v_flex()
                                .gap_2()
                                .min_w(px(174.))
                                .when(compact, |panel| {
                                    panel.children(view_modes().map(|(view, _, label)| {
                                        let owner = owner.clone();
                                        Button::new(label)
                                            .small()
                                            .label(label)
                                            .selected(mode == view)
                                            .on_click(cx.listener(move |popup, _, window, cx| {
                                                popup.dismiss(window, cx);
                                                let _ = owner.update(cx, |app, cx| {
                                                    app.with_pane(pane_id, |app| {
                                                        app.set_view_mode(view, cx)
                                                    });
                                                });
                                            }))
                                    }))
                                })
                                .when(mode == ViewMode::List, |panel| {
                                    panel
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(cx.theme().muted_foreground)
                                                .child(tr!("view.list_columns")),
                                        )
                                        .child(file_columns_controls(cx))
                                })
                        }),
                )
            })
    }
}
