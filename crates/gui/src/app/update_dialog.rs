//! 更新详情弹窗：支持自动下载、SHA-256 校验、pkexec 安装并重启应用，同时保留手动命令作为回退。

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{ClipboardItem, Context, FocusHandle, FontWeight, Window, div, px, relative, rgba};

use super::App;
use super::keymap::CancelWorkspace;
#[cfg(target_os = "linux")]
use super::view::updates::{self, ReleaseInfo, TempUpdateDir};
use crate::components::popup_surface;

/// 将 Release notes 按标题、无序列表和普通段落做轻量排版，避免原始 Markdown 标记直接暴露。
#[cfg(target_os = "linux")]
fn render_release_notes(
    notes: &str,
    fg: gpui_kit::Hsla,
    muted: gpui_kit::Hsla,
) -> impl IntoElement {
    let mut rows = Vec::new();
    for raw in notes.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(heading) = line
            .strip_prefix("### ")
            .or_else(|| line.strip_prefix("## "))
            .or_else(|| line.strip_prefix("# "))
        {
            rows.push(
                div()
                    .pt(if rows.is_empty() { px(0.) } else { px(6.) })
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(muted)
                    .child(heading.replace('`', ""))
                    .into_any_element(),
            );
        } else if let Some(item) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            rows.push(
                h_flex()
                    .items_start()
                    .gap_2()
                    .pl_1()
                    .text_sm()
                    .text_color(fg)
                    .child(div().flex_shrink_0().text_color(muted).child("•"))
                    .child(div().min_w_0().flex_1().child(item.replace('`', "")))
                    .into_any_element(),
            );
        } else {
            rows.push(
                div()
                    .text_sm()
                    .text_color(fg)
                    .child(line.replace('`', ""))
                    .into_any_element(),
            );
        }
    }
    v_flex().gap_1p5().children(rows)
}

#[cfg(target_os = "linux")]
#[derive(Clone, Debug, PartialEq, Eq)]
enum UpdateState {
    Idle,
    Downloading,
    Verifying,
    Installing,
    Succeeded,
    Failed(String),
}

pub(super) struct UpdateDialog {
    #[cfg(target_os = "linux")]
    info: ReleaseInfo,
    #[cfg(target_os = "linux")]
    state: UpdateState,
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
            state: UpdateState::Idle,
            focus,
            copied: false,
        });
        cx.notify();
    }

    fn close_update_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        #[cfg(target_os = "linux")]
        if self.update_dialog.as_ref().is_some_and(|d| {
            matches!(
                d.state,
                UpdateState::Downloading | UpdateState::Verifying | UpdateState::Installing
            )
        }) {
            return;
        }
        self.update_dialog = None;
        #[cfg(target_os = "linux")]
        updates::dismiss(cx);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    #[cfg(target_os = "linux")]
    fn start_self_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.update_dialog.as_mut() else {
            return;
        };
        if matches!(
            dialog.state,
            UpdateState::Downloading | UpdateState::Verifying | UpdateState::Installing
        ) {
            return;
        }
        let Some(asset) = dialog.info.asset.clone() else {
            let url = dialog.info.html_url.clone();
            cx.open_url(&url);
            return;
        };
        dialog.state = UpdateState::Downloading;
        cx.notify();

        cx.spawn_in(window, async move |this, cx| {
            let temp = match TempUpdateDir::create() {
                Ok(dir) => dir,
                Err(error) => {
                    let _ = this.update(cx, |app, cx| {
                        if let Some(d) = &mut app.update_dialog {
                            d.state = UpdateState::Failed(error);
                            cx.notify();
                        }
                    });
                    return;
                }
            };
            let pkg_path = temp.path().join(&asset.name);
            let pkg_url = asset.url.clone();
            let dl_pkg_path = pkg_path.clone();
            let download = cx
                .background_spawn(async move {
                    updates::download_file(&pkg_url, &dl_pkg_path, "104857600", "180")
                })
                .await;
            if let Err(error) = download {
                let _ = this.update(cx, |app, cx| {
                    if let Some(d) = &mut app.update_dialog {
                        d.state = UpdateState::Failed(error);
                        cx.notify();
                    }
                });
                return;
            }

            if let Some(checksums_url) = asset.checksums_url.clone() {
                let _ = this.update(cx, |app, cx| {
                    if let Some(d) = &mut app.update_dialog {
                        d.state = UpdateState::Verifying;
                        cx.notify();
                    }
                });
                let sums_path = temp.path().join("SHA256SUMS");
                let dl_sums_path = sums_path.clone();
                let sums_pkg_path = pkg_path.clone();
                let name = asset.name.clone();
                let verified = cx
                    .background_spawn(async move {
                        updates::download_file(&checksums_url, &dl_sums_path, "65536", "30")?;
                        updates::verify_sha256(&sums_pkg_path, &dl_sums_path, &name)
                    })
                    .await;
                if let Err(error) = verified {
                    let _ = this.update(cx, |app, cx| {
                        if let Some(d) = &mut app.update_dialog {
                            d.state = UpdateState::Failed(error);
                            cx.notify();
                        }
                    });
                    return;
                }
            }

            let _ = this.update(cx, |app, cx| {
                if let Some(d) = &mut app.update_dialog {
                    d.state = UpdateState::Installing;
                    cx.notify();
                }
            });
            let distro = asset.distro;
            let install = cx
                .background_spawn(async move {
                    let result = updates::install_package(distro, &pkg_path);
                    drop(temp);
                    result
                })
                .await;
            let _ = this.update(cx, |app, cx| {
                if let Some(d) = &mut app.update_dialog {
                    d.state = match install {
                        Ok(()) => UpdateState::Succeeded,
                        Err(error) => UpdateState::Failed(error),
                    };
                    cx.notify();
                }
            });
        })
        .detach();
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
            let state = &dialog.state;
            let busy = matches!(
                state,
                UpdateState::Downloading | UpdateState::Verifying | UpdateState::Installing
            );
            let border = cx.theme().border;
            let muted = cx.theme().muted_foreground;
            let fg = cx.theme().foreground;
            let surface = cx.theme().sidebar;
            let danger = cx.theme().danger;
            let accent = cx.theme().accent;
            let current = updates::current_version();
            let download_url = info
                .asset
                .as_ref()
                .map_or_else(|| info.html_url.clone(), |asset| asset.url.clone());
            let release_url = info.html_url.clone();
            let version_to_ignore = info.version.clone();
            let status_message = match state {
                UpdateState::Idle => None,
                UpdateState::Downloading => Some((
                    IconName::Download,
                    tr!("updates.downloading").to_owned(),
                    muted,
                )),
                UpdateState::Verifying => {
                    Some((IconName::Info, tr!("updates.verifying").to_owned(), muted))
                }
                UpdateState::Installing => Some((
                    IconName::Download,
                    tr!("updates.installing").to_owned(),
                    muted,
                )),
                UpdateState::Succeeded => Some((
                    IconName::Check,
                    tr!("updates.installed_restart", version = info.version),
                    accent,
                )),
                UpdateState::Failed(error) => {
                    Some((IconName::TriangleAlert, error.clone(), danger))
                }
            };
            let show_fallback_command = matches!(state, UpdateState::Failed(_));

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
                                                .text_color(accent),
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
                                            .child(render_release_notes(&info.notes, fg, muted)),
                                    ),
                            )
                        })
                        .when_some(status_message, |col, (icon, text, color)| {
                            col.child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .gap_2()
                                    .rounded_lg()
                                    .border_1()
                                    .border_color(border)
                                    .bg(surface)
                                    .px_3()
                                    .py_2()
                                    .text_sm()
                                    .text_color(color)
                                    .child(Icon::new(icon).size(px(15.)).text_color(color))
                                    .child(div().min_w_0().flex_1().child(text)),
                            )
                        })
                        .when(show_fallback_command, |col| {
                            col.when_some(info.asset.as_ref(), |col, asset| {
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
                                                                if let Some(d) =
                                                                    &mut this.update_dialog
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
                                        .disabled(busy || matches!(state, UpdateState::Succeeded))
                                        .label(tr!("updates.ignore_version"))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            updates::ignore_update(version_to_ignore.clone(), cx);
                                            this.close_update_dialog(window, cx);
                                        })),
                                )
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .child(
                                            Button::new("update-later")
                                                .outline()
                                                .disabled(busy)
                                                .label(tr!("updates.later"))
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.close_update_dialog(window, cx);
                                                })),
                                        )
                                        .when(matches!(state, UpdateState::Failed(_)), |row| {
                                            let url = download_url.clone();
                                            row.child(
                                                Button::new("manual-download-update")
                                                    .ghost()
                                                    .label(tr!("updates.download_package"))
                                                    .on_click(move |_, _, cx| {
                                                        cx.open_url(&url);
                                                    }),
                                            )
                                        })
                                        .when(!matches!(state, UpdateState::Failed(_)), |row| {
                                            let url = release_url.clone();
                                            row.child(
                                                Button::new("open-update-page")
                                                    .ghost()
                                                    .disabled(busy)
                                                    .label(tr!("updates.release_notes"))
                                                    .on_click(move |_, _, cx| {
                                                        cx.open_url(&url);
                                                    }),
                                            )
                                        })
                                        .child(match state {
                                            UpdateState::Succeeded => {
                                                Button::new("restart-updated")
                                                    .primary()
                                                    .label(tr!("updates.restart_now"))
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        match updates::launch_updated_app() {
                                                            Ok(()) => cx.quit(),
                                                            Err(error) => {
                                                                if let Some(d) =
                                                                    &mut this.update_dialog
                                                                {
                                                                    d.state =
                                                                        UpdateState::Failed(error);
                                                                    cx.notify();
                                                                }
                                                            }
                                                        }
                                                    }))
                                            }
                                            _ => Button::new("install-update")
                                                .primary()
                                                .disabled(busy)
                                                .label(match state {
                                                    UpdateState::Downloading => {
                                                        tr!("updates.downloading")
                                                    }
                                                    UpdateState::Verifying => {
                                                        tr!("updates.verifying")
                                                    }
                                                    UpdateState::Installing => {
                                                        tr!("updates.installing")
                                                    }
                                                    UpdateState::Failed(_) => tr!("updates.retry"),
                                                    UpdateState::Idle | UpdateState::Succeeded => {
                                                        if info.asset.is_some() {
                                                            tr!("updates.install_now")
                                                        } else {
                                                            tr!("updates.open_download")
                                                        }
                                                    }
                                                })
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.start_self_update(window, cx);
                                                })),
                                        }),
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
