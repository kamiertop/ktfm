//! 极简压缩包免解压预览弹窗，支持关键词过滤与一键解压到当前目录。

use std::path::PathBuf;

use archive::ArchiveListing;
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Context, Entity, FocusHandle, Subscription, Window, div, px, relative, rgba};

use super::App;
use super::keymap::CancelWorkspace;

const MAX_ARCHIVE_ENTRIES: usize = 500;

enum ArchivePreviewState {
    Loading,
    Ready(ArchiveListing),
    Error(String),
}

pub(super) struct ArchivePreview {
    path: PathBuf,
    revision: u64,
    focus: FocusHandle,
    filter: Entity<InputState>,
    _filter_sub: Subscription,
    state: ArchivePreviewState,
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    #[allow(clippy::cast_precision_loss)]
    // 仅用于界面可读大小展示，保留一位小数时 f64 精度足够。
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

impl App {
    pub(super) fn open_archive_preview(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let revision = self
            .archive_preview
            .as_ref()
            .map_or(1, |preview| preview.revision.wrapping_add(1));
        let focus = cx.focus_handle();
        let filter = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr!("archive_preview.filter_placeholder"))
                .clean_on_escape()
        });
        let filter_sub = cx.subscribe(&filter, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        window.focus(&focus, cx);
        self.archive_preview = Some(ArchivePreview {
            path: path.clone(),
            revision,
            focus,
            filter,
            _filter_sub: filter_sub,
            state: ArchivePreviewState::Loading,
        });
        cx.notify();

        cx.spawn(async move |owner, cx| {
            let result = cx
                .background_spawn(async move { archive::list_entries(&path, MAX_ARCHIVE_ENTRIES) })
                .await;
            let _ = owner.update(cx, |this, cx| {
                if let Some(preview) = &mut this.archive_preview
                    && preview.revision == revision
                {
                    preview.state = match result {
                        Ok(listing) => ArchivePreviewState::Ready(listing),
                        Err(error) => ArchivePreviewState::Error(error.to_string()),
                    };
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn close_archive_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.archive_preview = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn archive_preview_dialog(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let preview = self.archive_preview.as_ref()?;
        let border = cx.theme().border;
        let bg = cx.theme().background;
        let sidebar_bg = cx.theme().sidebar;
        let muted = cx.theme().muted_foreground;
        let fg = cx.theme().foreground;
        let title = preview.path.file_name().map_or_else(
            || tr!("archive_preview.title").to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
        let query = preview.filter.read(cx).value().trim().to_lowercase();
        let subtitle = match &preview.state {
            ArchivePreviewState::Ready(listing) => {
                let count = if listing.truncated {
                    format!("{}+", listing.entries.len())
                } else {
                    listing.entries.len().to_string()
                };
                let size = if listing.truncated {
                    format!("≥ {}", format_bytes(listing.total_size))
                } else {
                    format_bytes(listing.total_size)
                };
                Some(tr!("archive_preview.summary", count = count, size = size))
            }
            _ => None,
        };
        let can_extract =
            matches!(preview.state, ArchivePreviewState::Ready(_)) && !self.in_trash();
        let extract_path = preview.path.clone();

        let body = match &preview.state {
            ArchivePreviewState::Loading => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(muted)
                .child(tr!("archive_preview.loading"))
                .into_any_element(),
            ArchivePreviewState::Error(error) => div()
                .size_full()
                .p_4()
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(muted)
                .child(tr!("archive_preview.failed", error = error))
                .into_any_element(),
            ArchivePreviewState::Ready(listing) => {
                let entries: Vec<_> = listing
                    .entries
                    .iter()
                    .filter(|entry| {
                        query.is_empty()
                            || entry.path.to_string_lossy().to_lowercase().contains(&query)
                    })
                    .collect();
                v_flex()
                    .size_full()
                    .child(
                        h_flex()
                            .px_4()
                            .py_2()
                            .gap_3()
                            .items_center()
                            .bg(sidebar_bg)
                            .border_b_1()
                            .border_color(border)
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        Icon::new(IconName::Search).size(px(14.)).text_color(muted),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .child(Input::new(&preview.filter).small()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(tr!("archive_preview.column_size")),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .px_4()
                            .py_2()
                            .child(if entries.is_empty() {
                                div()
                                    .w_full()
                                    .py_6()
                                    .flex()
                                    .justify_center()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(tr!("archive_preview.no_matches"))
                                    .into_any_element()
                            } else {
                                v_flex()
                                    .w_full()
                                    .children(entries.into_iter().map(|entry| {
                                        let icon = if entry.is_dir {
                                            IconName::Folder
                                        } else {
                                            IconName::File
                                        };
                                        let name = entry.path.to_string_lossy().into_owned();
                                        h_flex()
                                            .w_full()
                                            .py_1()
                                            .gap_2()
                                            .items_center()
                                            .justify_between()
                                            .border_b_1()
                                            .border_color(border.opacity(0.4))
                                            .text_xs()
                                            .child(
                                                h_flex()
                                                    .min_w_0()
                                                    .flex_1()
                                                    .gap_2()
                                                    .items_center()
                                                    .child(
                                                        Icon::new(icon)
                                                            .size(px(14.))
                                                            .text_color(muted),
                                                    )
                                                    .child(
                                                        div().truncate().text_color(fg).child(name),
                                                    ),
                                            )
                                            .when_some(entry.size, |row, size| {
                                                row.child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .text_color(muted)
                                                        .child(format_bytes(size)),
                                                )
                                            })
                                    }))
                                    .when(listing.truncated, |col| {
                                        col.child(
                                            div()
                                                .pt_3()
                                                .text_xs()
                                                .text_color(muted)
                                                .child(tr!("archive_preview.truncated")),
                                        )
                                    })
                                    .into_any_element()
                            }),
                    )
                    .into_any_element()
            }
        };

        Some(
            div()
                .id("archive-preview-backdrop")
                .key_context("ArchivePreviewDialog")
                .track_focus(&preview.focus)
                .on_action(cx.listener(|this, _: &CancelWorkspace, window, cx| {
                    this.close_archive_preview(window, cx);
                }))
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x0000_0073))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_archive_preview(window, cx);
                }))
                .child(
                    v_flex()
                        .id("archive-preview-modal")
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .w(relative(0.68))
                        .h(relative(0.72))
                        .max_w(px(720.))
                        .max_h(px(560.))
                        .rounded(px(12.))
                        .overflow_hidden()
                        .border_1()
                        .border_color(border)
                        .bg(bg)
                        .shadow_lg()
                        .child(
                            h_flex()
                                .h(px(46.))
                                .px_4()
                                .flex_shrink_0()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .border_b_1()
                                .border_color(border)
                                .child(
                                    h_flex()
                                        .min_w_0()
                                        .flex_1()
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            Icon::new(IconName::Archive)
                                                .size(px(16.))
                                                .text_color(muted),
                                        )
                                        .child(
                                            div().truncate().text_sm().text_color(fg).child(title),
                                        )
                                        .when_some(subtitle, |row, text| {
                                            row.child(
                                                div()
                                                    .flex_shrink_0()
                                                    .text_xs()
                                                    .text_color(muted)
                                                    .child(text),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .id("close-archive-preview")
                                        .p_1()
                                        .rounded(px(6.))
                                        .cursor_pointer()
                                        .text_color(muted)
                                        .hover(|s| s.text_color(fg).bg(sidebar_bg))
                                        .child(Icon::new(IconName::X).size(px(16.)))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.close_archive_preview(window, cx);
                                        })),
                                ),
                        )
                        .child(div().flex_1().min_h_0().w_full().child(body))
                        .when(can_extract, |modal| {
                            modal.child(
                                h_flex()
                                    .px_4()
                                    .py_2p5()
                                    .flex_shrink_0()
                                    .justify_end()
                                    .gap_2()
                                    .border_t_1()
                                    .border_color(border)
                                    .bg(sidebar_bg)
                                    .child(
                                        Button::new("extract-from-preview")
                                            .primary()
                                            .small()
                                            .label(tr!("archive_preview.extract_here"))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                let source = extract_path.clone();
                                                this.close_archive_preview(window, cx);
                                                this.run_file_job(
                                                    daemon::job::FileJob::ExtractArchive {
                                                        source,
                                                        options: archive::ExtractOptions::default(),
                                                        password: None,
                                                    },
                                                    window,
                                                    cx,
                                                );
                                            })),
                                    ),
                            )
                        }),
                ),
        )
    }
}
