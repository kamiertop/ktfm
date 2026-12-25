//! 更新详情弹窗：展示版本变化、更新日志、对应系统的安装命令（可复制）及忽略此版本。

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{ClipboardItem, Context, FocusHandle, FontWeight, Window, div, px, relative, rgba};

use super::App;
use super::keymap::CancelWorkspace;
#[cfg(target_os = "linux")]
use super::view::desktop::{self, ReleaseInfo};
use crate::components::popup_surface;

pub(super) struct UpdateDialog {
    #[cfg(target_os = "linux")]
    info: ReleaseInfo,
    focus: FocusHandle,
    copied: bool,
}

impl App {
    #[cfg(target_os = "linux")]
    pub(super) fn open_update_dialog(
        &mut self,
        info: ReleaseInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.update_dialog = Some(UpdateDialog {
            info,
            focus,
            copied: false,
        });
        cx.notify();
    }

    fn close_update_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.update_dialog = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn update_dialog_view(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let dialog = self.update_dialog.as_ref()?;
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (dialog, cx);
            None::<gpui_kit::Div>
        }
        #[cfg(target_os = "linux")]
        {
            let info = &dialog.info;
            let border = cx.theme().border;
            let muted = cx.theme().muted_foreground;
            let fg = cx.theme().foreground;
            let surface = cx.theme().sidebar;
            let current = env!("CARGO_PKG_VERSION");
            let download_url = info
                .asset
                .as_ref()
                .map_or_else(|| info.html_url.clone(), |asset| asset.url.clone());
            let release_url = info.html_url.clone();
            let version_to_ignore = info.version.clone();

            let card = popup_surface("update-dialog", cx)
                .id("update-dialog-card")
                .on_click(|_, _, cx| cx.stop_propagation())
                .w(px(520.))
                .max_w(relative(0.9))
                .rounded(px(16.))
                .p_6()
                .occlude()
                .child(
                    v_flex()
                        .gap_4()
                        .child(
                            h_flex()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_2p5()
                                        .child(
                                            Icon::new(IconName::Download)
                                                .size(px(20.))
                                                .text_color(cx.theme().accent),
                                        )
                                        .child(
                                            div()
                                                .text_lg()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child(tr!(
                                                    "updates.dialog_title",
                                                    version = info.version
                                                )),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(muted)
                                        .child(format!("{current} → {}", info.version)),
                                ),
                        )
                        .when(!info.notes.is_empty(), |col| {
                            col.child(
                                div()
                                    .w_full()
                                    .rounded_lg()
                                    .border_1()
                                    .border_color(border)
                                    .bg(surface)
                                    .child(
                                        div()
                                            .id("update-notes-scroll")
                                            .max_h(px(200.))
                                            .p_3()
                                            .text_sm()
                                            .text_color(fg)
                                            .overflow_y_scrollbar()
                                            .child(info.notes.clone()),
                                    ),
                            )
                        })
                        .when_some(info.asset.as_ref(), |col, asset| {
                            let command = asset.install_command.clone();
                            col.child(
                                v_flex()
                                    .gap_1p5()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(muted)
                                            .child(tr!("updates.install_command_hint")),
                                    )
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .gap_2()
                                            .px_3()
                                            .py_2()
                                            .rounded_lg()
                                            .border_1()
                                            .border_color(border)
                                            .bg(surface)
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .flex_1()
                                                    .truncate()
                                                    .text_xs()
                                                    .font_family("monospace")
                                                    .child(command.clone()),
                                            )
                                            .child(
                                                Button::new("copy-update-command")
                                                    .ghost()
                                                    .label(if dialog.copied {
                                                        tr!("updates.copied")
                                                    } else {
                                                        tr!("updates.copy_command")
                                                    })
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            cx.write_to_clipboard(
                                                                ClipboardItem::new_string(
                                                                    command.clone(),
                                                                ),
                                                            );
                                                            if let Some(d) = &mut this.update_dialog
                                                            {
                                                                d.copied = true;
                                                                cx.notify();
                                                            }
                                                        },
                                                    )),
                                            ),
                                    ),
                            )
                        })
                        .child(
                            h_flex()
                                .justify_between()
                                .items_center()
                                .gap_2()
                                .pt_1()
                                .child(
                                    Button::new("ignore-update-version")
                                        .ghost()
                                        .label(tr!("updates.ignore_version"))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            desktop::ignore_update(version_to_ignore.clone(), cx);
                                            this.close_update_dialog(window, cx);
                                        })),
                                )
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .child(
                                            Button::new("update-later")
                                                .outline()
                                                .label(tr!("updates.later"))
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.close_update_dialog(window, cx);
                                                })),
                                        )
                                        .child(
                                            Button::new("open-update-page")
                                                .ghost()
                                                .label(tr!("updates.release_notes"))
                                                .on_click(move |_, _, cx| {
                                                    cx.open_url(&release_url);
                                                }),
                                        )
                                        .child(
                                            Button::new("download-update")
                                                .primary()
                                                .label(if info.asset.is_some() {
                                                    tr!("updates.download_package")
                                                } else {
                                                    tr!("updates.open_download")
                                                })
                                                .on_click(move |_, _, cx| {
                                                    cx.open_url(&download_url);
                                                }),
                                        ),
                                ),
                        ),
                );

            Some(
                div()
                    .id("update-dialog-backdrop")
                    .key_context("UpdateDialog")
                    .track_focus(&dialog.focus)
                    .on_action(cx.listener(|this, _: &CancelWorkspace, window, cx| {
                        this.close_update_dialog(window, cx);
                    }))
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgba(0x0000_0073))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_update_dialog(window, cx);
                    }))
                    .child(card),
            )
        }
    }
}
