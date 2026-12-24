//! 文件区内的任务卡片，显示任务状态并提供取消入口。

use daemon::files::TransferMode;
use daemon::job::{CopyDecision, CopyResponse, JobKind};
use gpui_kit::assets::IconName;
use gpui_kit::base::{Dialog, Disableable as _};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{FontWeight, Pixels, Window, black, div, px, relative};

use super::App;
use crate::app::file_operations::{PendingCopyConflict, RunningFileJob};
use crate::components::popup_surface;

impl App {
    pub(in crate::app) fn copy_conflict_dialog(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let (id, pending) = self.file_jobs.iter().find_map(|task| {
            task.copy_conflict
                .as_ref()
                .map(|pending| (task.id, pending))
        })?;
        let owner = cx.weak_entity();
        Some(
            Dialog::new(cx)
                .focus_handle(pending.focus.clone())
                .accessibility_label(tr!("task.copy_conflict"))
                .close_on_backdrop_press(false)
                .on_ok(|_, _, _| false)
                .on_open_change(move |open, _, window, cx| {
                    if !open {
                        let _ = owner.update(cx, |app, cx| {
                            app.answer_copy_conflict(id, CopyDecision::Cancel, window, cx);
                        });
                    }
                })
                .backdrop(div().size_full().bg(black().opacity(0.32)).occlude())
                .popup(
                    popup_surface("copy-conflict-dialog", cx)
                        .w(px(480.))
                        .max_w(relative(0.9))
                        .occlude()
                        .child(copy_conflict_content(id, pending, cx)),
                ),
        )
    }

    fn answer_copy_conflict(
        &mut self,
        id: u64,
        decision: CopyDecision,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(task) = self.file_jobs.iter_mut().find(|task| task.id == id)
            && let Some(pending) = task.copy_conflict.take()
        {
            window.focus(pending.previous_focus.as_ref().unwrap_or(&self.focus), cx);
            let _ = pending.reply.try_send(CopyResponse {
                decision,
                apply_to_all: pending.apply_to_all,
            });
            cx.notify();
        }
    }

    pub(super) fn file_task_widget(
        &self,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let pane_id = self.pane().id;
        let active_pane = self.pane_target == self.tab().active_pane;
        let mut tasks = self
            .file_jobs
            .iter()
            .filter(|task| {
                task.show_progress
                    && task.copy_conflict.is_none()
                    && !(task.kind == JobKind::Trash && self.trash_failure_prompt.is_some())
            })
            .filter(|task| {
                task.pane_id == pane_id
                    || (active_pane && !self.tab().panes.iter().any(|pane| pane.id == task.pane_id))
            })
            .peekable();
        let notice = self.file_operation_notice.as_ref().filter(|_| active_pane);
        let show_tasks = tasks.peek().is_some();
        if !show_tasks && notice.is_none() {
            return None;
        }
        Some(
            v_flex()
                .absolute()
                .right(px(12.))
                .bottom(relative(1.))
                .mb_2()
                .w((width - px(24.)).clamp(px(0.), px(266.)))
                .items_end()
                .gap_2()
                .when(show_tasks, |stack| {
                    stack.child(
                        popup_surface("file-task-widget", cx)
                            .w_full()
                            .occlude()
                            .child(
                                v_flex()
                                    .max_h(px(256.))
                                    .gap_3()
                                    .p_3()
                                    .children(tasks.map(|task| task_row(task, cx)))
                                    .overflow_y_scrollbar(),
                            ),
                    )
                })
                .when_some(notice, |stack, notice| {
                    stack.child(
                        popup_surface("file-operation-notice", cx)
                            .max_w_full()
                            .px_3()
                            .py_2()
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .text_sm()
                                    .child(
                                        Icon::new(if notice.is_error {
                                            IconName::TriangleAlert
                                        } else {
                                            IconName::Check
                                        })
                                        .size(px(16.))
                                        .flex_shrink_0(),
                                    )
                                    .child(div().min_w_0().child(notice.message.clone())),
                            ),
                    )
                }),
        )
    }
}

fn task_row(task: &RunningFileJob, cx: &mut Context<App>) -> impl IntoElement + use<> {
    let cancelling = task.control.is_cancelled();
    let label = if cancelling {
        tr!("task.cancelling")
    } else if task.control.is_estimating() {
        tr!("task.calculating_space_required")
    } else {
        task_label(task.kind)
    };
    let elapsed = task.started.elapsed().as_secs_f64();
    let bytes = task.control.copied_bytes();
    // 速率与剩余时间只作近似显示，允许大整数转换时舍入。
    #[allow(clippy::cast_precision_loss)]
    let estimate = task.control.progress().and_then(|(done, total)| {
        if done == 0 || done >= total || elapsed < 1. || cancelling || task.control.is_estimating()
        {
            return None;
        }
        let remaining = elapsed * (total - done) as f64 / done as f64;
        let speed = if bytes > 0 {
            tr!(
                "task.average_speed",
                value = format!("{:.2}", bytes as f64 / 1048576. / elapsed)
            )
        } else {
            String::new()
        };
        Some(tr!(
            "task.remaining",
            speed = speed,
            value = format!("{:.0}", remaining.ceil())
        ))
    });
    let percent = task.control.progress().map(|(completed, total)| {
        // 只有发布完成才算成功，任务执行期间最多显示到 99%。
        u8::try_from((u128::from(completed) * 100 / u128::from(total)).min(99)).unwrap_or(99)
    });

    let control = task.control.clone();
    let muted = cx.theme().muted_foreground;
    v_flex()
        .id(("file-task-row", task.id))
        .flex_shrink_0()
        .gap_1()
        .child(
            h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label),
                )
                .when_some(percent.filter(|_| !cancelling), |row, value| {
                    row.child(div().text_xs().text_color(muted).child(format!("{value}%")))
                })
                .when(task.kind.can_cancel(), |row| {
                    row.child(
                        Button::new("cancel-file-task")
                            .small()
                            .label(tr!("task.cancel"))
                            .disabled(cancelling)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                control.cancel();
                                cx.notify();
                            })),
                    )
                }),
        )
        .when_some(estimate, |row, text| {
            row.child(div().text_xs().text_color(muted).child(text))
        })
        .when_some(task.name.clone(), |row, name| {
            row.child(div().truncate().text_xs().text_color(muted).child(name))
        })
        .child(
            Progress::new("file-task-progress")
                .xsmall()
                .accessibility_label(label)
                .loading(percent.is_none() || cancelling)
                .value(f32::from(percent.unwrap_or(0))),
        )
}

fn copy_conflict_content(
    id: u64,
    pending: &PendingCopyConflict,
    cx: &mut Context<App>,
) -> impl IntoElement + use<> {
    let can_merge = pending.conflict.can_merge;
    let name = pending
        .conflict
        .target
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let path = pending.conflict.target.display().to_string();
    let button = |decision, key, label, cx: &mut Context<App>| {
        Button::new(key)
            .small()
            .label(label)
            .on_click(cx.listener(move |app, _, window, cx| {
                app.answer_copy_conflict(id, decision, window, cx);
            }))
    };
    v_flex()
        .id(("copy-conflict", id))
        .p_5()
        .gap_4()
        .child(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(if can_merge {
                            tr!("task.folder_exists")
                        } else {
                            tr!("task.item_exists")
                        }),
                )
                .child(
                    div()
                        .min_w_0()
                        .text_sm()
                        .child(crate::components::truncated_text(
                            name.into(),
                            path.clone().into(),
                        )),
                )
                .child(
                    div()
                        .min_w_0()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(crate::components::truncated_text(
                            path.clone().into(),
                            path.into(),
                        )),
                ),
        )
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .text_sm()
                .child(
                    Switch::new("copy-conflict-all")
                        .accessibility_label(tr!("task.apply_to_similar_conflicts"))
                        .checked(pending.apply_to_all)
                        .on_change(cx.listener(move |app, checked: &bool, _, cx| {
                            if let Some(task) = app.file_jobs.iter_mut().find(|task| task.id == id)
                                && let Some(pending) = &mut task.copy_conflict
                            {
                                pending.apply_to_all = *checked;
                                cx.notify();
                            }
                        })),
                )
                .child(tr!("task.apply_to_similar_conflicts")),
        )
        .child(
            h_flex()
                .gap_2()
                .justify_end()
                .flex_wrap()
                .child(button(
                    CopyDecision::Cancel,
                    "copy-conflict-cancel",
                    tr!("task.cancel_copy"),
                    cx,
                ))
                .child(button(
                    CopyDecision::Skip,
                    "copy-conflict-skip",
                    tr!("task.skip"),
                    cx,
                ))
                .child(button(
                    CopyDecision::KeepBoth,
                    "copy-conflict-keep",
                    tr!("task.keep_both"),
                    cx,
                ))
                .when(can_merge, |row| {
                    row.child(
                        button(
                            CopyDecision::Merge,
                            "copy-conflict-merge",
                            tr!("task.merge"),
                            cx,
                        )
                        .primary(),
                    )
                }),
        )
}

pub(in crate::app) fn task_label(kind: JobKind) -> &'static str {
    match kind {
        JobKind::ExtractArchive => tr!("task.extracting"),
        JobKind::Compress => tr!("task.compressing"),
        JobKind::LocalEdit => tr!("task.processing_files"),
        JobKind::Create => tr!("task.creating"),
        JobKind::Rename => tr!("task.renaming"),
        JobKind::Transfer {
            mode: TransferMode::Copy,
        }
        | JobKind::TransferFromTrash {
            mode: TransferMode::Copy,
        } => tr!("task.copying"),
        JobKind::Transfer {
            mode: TransferMode::Move,
        }
        | JobKind::TransferFromTrash {
            mode: TransferMode::Move,
        } => tr!("task.moving"),
        JobKind::Trash => tr!("task.moving_to_trash"),
        JobKind::RestoreTrash => tr!("task.restoring"),
        JobKind::DeleteFromTrash | JobKind::DeletePermanently => tr!("task.permanently_deleting"),
        JobKind::EmptyTrash => tr!("task.emptying_trash"),
        JobKind::Undo => tr!("task.undoing_file_operation"),
    }
}
