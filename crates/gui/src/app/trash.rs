use std::path::PathBuf;
use std::sync::Arc;

use daemon::job::{
    FileJob, ItemResult, JobKind, JobResult, PermanentDeleteTarget, TrashFailure, TrashItem,
    TrashUndoBatch,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::Dialog;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme, FocusableExt as _, Icon, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AsyncWindowContext, Div, FocusHandle, FontWeight, SharedString, WeakEntity, Window, black, div,
    px, relative, rgb, white,
};
use vfs::{EntryKind, EntryOrigin};

use super::App;
use super::browser::DirectoryState;
use super::file_operations::FileAction;
use super::keymap::{FocusTrashCancel, FocusTrashDelete, SwitchTrashConfirmationButton};
use super::preferences::ActivePreferences;
use crate::components::popup_surface;

pub(super) struct TrashConfirmation {
    job: FileJob,
    names: Vec<SharedString>,
    focus: FocusHandle,
    cancel_focus: FocusHandle,
    delete_focus: FocusHandle,
    pane: uuid::Uuid,
    navigation_revision: u64,
}

#[derive(Clone, Copy)]
enum TrashDecision {
    Cancel,
    Skip,
    Delete,
}

pub(super) struct TrashFailurePrompt {
    name: String,
    path: String,
    detail: String,
    details_visible: bool,
    response: async_channel::Sender<TrashDecision>,
    focus: FocusHandle,
}

impl App {
    fn answer_trash_failure(
        &mut self,
        decision: TrashDecision,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(prompt) = self.trash_failure_prompt.take() {
            let _ = prompt.response.try_send(decision);
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    pub(super) fn trash_failure_dialog(&self, cx: &mut Context<Self>) -> Option<Dialog> {
        let prompt = self.trash_failure_prompt.as_ref()?;
        let owner = cx.weak_entity();
        let skip = owner.clone();
        let theme = cx.theme();
        let danger = theme.danger;
        let muted = theme.muted_foreground;
        let border = theme.border;
        let surface = theme.muted;
        Some(
            Dialog::new(cx)
                .focus_handle(prompt.focus.clone())
                .accessibility_label(tr!("trash.could_not_move_to_trash"))
                .on_ok(move |_, window, cx| {
                    let _ = skip.update(cx, |this, cx| {
                        this.answer_trash_failure(TrashDecision::Skip, window, cx);
                    });
                    false
                })
                .on_open_change(move |open, _, window, cx| {
                    if !open {
                        let _ = owner.update(cx, |this, cx| {
                            this.answer_trash_failure(TrashDecision::Cancel, window, cx);
                        });
                    }
                })
                .backdrop(div().size_full().bg(black().opacity(0.32)).occlude())
                .popup(
                    popup_surface("trash-failure", cx)
                        .w(px(468.))
                        .max_w(relative(0.9))
                        .occlude()
                        .child(
                            v_flex()
                                .gap_4()
                                .p_5()
                                .child(
                                    h_flex()
                                        .items_start()
                                        .gap_3()
                                        .child(
                                            div()
                                                .size(px(36.))
                                                .flex_shrink_0()
                                                .rounded_md()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .bg(danger.opacity(0.12))
                                                .text_color(danger)
                                                .child(
                                                    Icon::new(IconName::TriangleAlert)
                                                        .size(px(20.)),
                                                ),
                                        )
                                        .child(
                                            v_flex()
                                                .min_w_0()
                                                .gap_1()
                                                .child(
                                                    div()
                                                        .text_lg()
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .child(tr!(
                                                            "trash.could_not_move_to_trash"
                                                        )),
                                                )
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .truncate()
                                                        .child(prompt.name.clone()),
                                                ),
                                        ),
                                )
                                .child(
                                    v_flex()
                                        .gap_2()
                                        .child(
                                            div()
                                                .text_sm()
                                                .text_color(muted)
                                                .truncate()
                                                .child(prompt.path.clone()),
                                        )
                                        .child(
                                            Button::new("trash-failure-details")
                                                .label(if prompt.details_visible {
                                                    tr!("trash.hide_error_details")
                                                } else {
                                                    tr!("trash.show_error_details")
                                                })
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    if let Some(prompt) =
                                                        &mut this.trash_failure_prompt
                                                    {
                                                        prompt.details_visible =
                                                            !prompt.details_visible;
                                                        cx.notify();
                                                    }
                                                })),
                                        )
                                        .when(prompt.details_visible, |panel| {
                                            panel.child(
                                                div()
                                                    .text_xs()
                                                    .p_3()
                                                    .rounded_md()
                                                    .bg(surface)
                                                    .text_color(muted)
                                                    .child(prompt.detail.clone()),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(muted)
                                        .child(tr!("trash.this_item_will_be_permanently_deleted")),
                                ),
                        )
                        .child(
                            h_flex()
                                .justify_end()
                                .gap_2()
                                .px_5()
                                .py_3()
                                .border_t_1()
                                .border_color(border)
                                .child(
                                    Button::new("trash-failure-cancel")
                                        .label(tr!("task.cancel"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.answer_trash_failure(
                                                TrashDecision::Cancel,
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                                .child(
                                    Button::new("trash-failure-skip")
                                        .label(tr!("task.skip"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.answer_trash_failure(
                                                TrashDecision::Skip,
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                                .child(
                                    Button::new("trash-failure-delete")
                                        .danger()
                                        .label(tr!("trash.delete"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.answer_trash_failure(
                                                TrashDecision::Delete,
                                                window,
                                                cx,
                                            );
                                        })),
                                ),
                        ),
                ),
        )
    }
}

impl App {
    pub(super) fn selected_trash_sources(&self) -> Vec<TrashItem> {
        self.pane()
            .browser
            .selected_entries_in_display_order()
            .filter_map(TrashItem::from_entry)
            .collect()
    }

    pub(super) fn can_empty_trash(&self) -> bool {
        self.at_trash_root()
            && !self.has_regular_file_job()
            && matches!(
                &self.pane().browser.state,
                DirectoryState::Ready(snapshot) if !snapshot.directory.entries.is_empty()
            )
    }

    pub(super) fn can_restore_trash(&self) -> bool {
        self.at_trash_root()
            && !self.has_regular_file_job()
            && self
                .pane()
                .browser
                .selected_entries()
                .any(|entry| entry.display_path().is_some())
    }

    pub(super) fn trash_action(
        &mut self,
        action: FileAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.at_trash_root() || !self.pane_changes_allowed() || self.has_regular_file_job() {
            return;
        }
        let settings = &cx.global::<ActivePreferences>().0.operations;
        let (job, confirm, names) = match action {
            FileAction::EmptyTrash if self.can_empty_trash() => {
                let DirectoryState::Ready(snapshot) = &self.pane().browser.state else {
                    return;
                };
                // 包含筛选隐藏的条目，但不删除确认框打开之后新放入回收站的文件。
                let items = snapshot
                    .directory
                    .entries
                    .iter()
                    .filter_map(TrashItem::from_entry)
                    .collect();
                (
                    FileJob::EmptyTrash(items),
                    settings.confirm_empty_trash,
                    Vec::new(),
                )
            }
            FileAction::RestoreTrash
            | FileAction::Trash
            | FileAction::DeleteFromTrash
            | FileAction::DeletePermanently => {
                let items = self.selected_trash_sources();
                if items.is_empty() {
                    return;
                }
                if action == FileAction::RestoreTrash {
                    (FileJob::RestoreTrash(items), false, Vec::new())
                } else {
                    let names = items
                        .iter()
                        .map(|item| item.name().to_string_lossy().into_owned().into())
                        .collect();
                    (
                        FileJob::DeleteFromTrash(items),
                        settings.confirm_permanent_delete,
                        names,
                    )
                }
            }
            _ => return,
        };
        self.confirm_or_run_trash_job(job, confirm, names, window, cx);
    }

    pub(super) fn delete_selected_permanently(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.pane_changes_allowed() {
            return;
        }
        let (targets, names): (Vec<_>, Vec<_>) = self
            .pane()
            .browser
            .selected_entries()
            .filter(|entry| entry.kind != EntryKind::Missing && entry.origin == EntryOrigin::Local)
            .map(|entry| {
                (
                    PermanentDeleteTarget::capture(entry.path.clone()),
                    entry.name.to_string_lossy().into_owned().into(),
                )
            })
            .unzip();
        if targets.is_empty() {
            return;
        }
        let confirm = cx
            .global::<ActivePreferences>()
            .0
            .operations
            .confirm_permanent_delete;
        self.confirm_or_run_trash_job(
            FileJob::DeletePermanently(targets),
            confirm,
            names,
            window,
            cx,
        );
    }

    fn confirm_or_run_trash_job(
        &mut self,
        job: FileJob,
        confirm: bool,
        names: Vec<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if confirm {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            self.trash_confirmation = Some(TrashConfirmation {
                job,
                names,
                focus,
                cancel_focus: cx.focus_handle(),
                delete_focus: cx.focus_handle(),
                pane: self.pane().id,
                navigation_revision: self.pane().navigation_revision,
            });
            cx.notify();
        } else {
            self.run_file_job(job, window, cx);
        }
    }

    fn close_trash_confirmation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.trash_confirmation = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn submit_trash_confirmation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if cx.global::<super::FileJobs>().undo_running {
            return;
        }
        let Some(confirmation) = self.trash_confirmation.take() else {
            return;
        };
        self.close_trash_confirmation(window, cx);
        self.with_pane(confirmation.pane, |this| {
            if (this.at_trash_root() || matches!(confirmation.job, FileJob::DeletePermanently(_)))
                && this.pane().navigation_revision == confirmation.navigation_revision
                && !this.has_regular_file_job()
            {
                this.run_file_job(confirmation.job, window, cx);
            }
        });
    }

    pub(super) fn trash_confirmation_dialog(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let confirmation = self.trash_confirmation.as_ref()?;
        let (title, button_label, message) = match &confirmation.job {
            FileJob::EmptyTrash(items) => (
                tr!("file.empty_trash"),
                tr!("trash.empty"),
                tr!(
                    "trash.permanently_delete_all_items_in_trash",
                    value = items.len()
                ),
            ),
            FileJob::DeleteFromTrash(_) | FileJob::DeletePermanently(_) => (
                tr!("command.permanent_delete"),
                tr!("trash.delete"),
                tr!(
                    "trash.permanently_delete_the_following_items_this",
                    value = confirmation.names.len()
                ),
            ),
            _ => return None,
        };
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let list_background = theme.muted;
        let border = theme.border;
        let button_border = theme.popover_foreground.opacity(0.35);
        let button_text = theme.foreground;
        let cancel_fill = black();
        let cancel_style = ButtonCustomVariant::new(cx)
            .foreground(white())
            .hover(cancel_fill)
            .active(cancel_fill);
        let delete_fill = rgb(0xb4_23_36);
        let delete_style = ButtonCustomVariant::new(cx)
            .foreground(white())
            .hover(rgb(0xa3_1f_31).into())
            .active(rgb(0x8f_1b_2b).into());
        let list_height = (window.viewport_size().height - px(214.)).clamp(px(100.), px(208.));
        let header = v_flex()
            .gap_2()
            .child(
                div()
                    .text_xl()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(div().text_sm().text_color(muted).child(message));

        let buttons = h_flex()
            .justify_center()
            .gap_3()
            .child(
                Button::new("cancel-trash")
                    .label(tr!("task.cancel"))
                    .outline()
                    .focus_ring(false)
                    .track_focus(&confirmation.cancel_focus)
                    .min_w(px(124.))
                    .min_h(px(42.))
                    .rounded(px(9.))
                    .border_1()
                    .border_color(button_border)
                    .when(confirmation.cancel_focus.is_focused(window), |button| {
                        button.custom(cancel_style).bg(cancel_fill)
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_trash_confirmation(window, cx);
                    })),
            )
            .child(
                Button::new("confirm-trash")
                    .label(button_label)
                    .outline()
                    .custom(delete_style)
                    .focus_ring(false)
                    .track_focus(&confirmation.delete_focus)
                    .min_w(px(124.))
                    .min_h(px(42.))
                    .rounded(px(9.))
                    .border_1()
                    .border_color(button_border)
                    .when_else(
                        confirmation.delete_focus.is_focused(window),
                        |button| button.bg(delete_fill),
                        |button| button.text_color(button_text),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.submit_trash_confirmation(window, cx);
                    })),
            );

        let card = popup_surface("trash-confirmation", cx)
            .w(px(520.))
            .max_w(relative(0.9))
            .rounded(px(18.))
            .p_6()
            .occlude()
            .child(
                v_flex()
                    .gap_5()
                    .child(header)
                    .when(!confirmation.names.is_empty(), |content| {
                        content.child(
                            div()
                                .w_full()
                                .rounded_lg()
                                .border_1()
                                .border_color(border)
                                .bg(list_background)
                                .overflow_hidden()
                                .child(
                                    v_flex()
                                        .id("trash-confirmation-names")
                                        .w_full()
                                        .max_h(list_height)
                                        .px_4()
                                        .py_2()
                                        .gap_1()
                                        .children(confirmation.names.iter().cloned().map(|name| {
                                            div().py_1().text_sm().whitespace_normal().child(name)
                                        }))
                                        .overflow_y_scrollbar(),
                                ),
                        )
                    })
                    .child(buttons),
            );

        let owner = cx.weak_entity();
        let submit = owner.clone();
        let cancel_focus = confirmation.cancel_focus.clone();
        let delete_focus = confirmation.delete_focus.clone();
        let dialog = Dialog::new(cx)
            .focus_handle(confirmation.focus.clone())
            .accessibility_label(title)
            .on_ok(move |_, window, cx| {
                if cancel_focus.is_focused(window) {
                    return true;
                }
                if delete_focus.is_focused(window) {
                    let _ = submit.update(cx, |this, cx| {
                        this.submit_trash_confirmation(window, cx);
                    });
                }
                false
            })
            .on_open_change(move |open, _, window, cx| {
                if !open {
                    let _ = owner.update(cx, |this, cx| this.close_trash_confirmation(window, cx));
                }
            })
            .backdrop(div().size_full().bg(black().opacity(0.35)).occlude())
            .popup(card);
        let cancel_focus = confirmation.cancel_focus.clone();
        let delete_focus = confirmation.delete_focus.clone();
        Some(
            div()
                .absolute()
                .key_context("TrashConfirmation")
                .on_action(move |_: &FocusTrashCancel, window, cx| {
                    window.focus(&cancel_focus, cx);
                })
                .on_action(move |_: &FocusTrashDelete, window, cx| {
                    window.focus(&delete_focus, cx);
                })
                .on_action(
                    cx.listener(|this, _: &SwitchTrashConfirmationButton, window, cx| {
                        if let Some(confirmation) = &this.trash_confirmation {
                            let next = if confirmation.delete_focus.is_focused(window) {
                                &confirmation.cancel_focus
                            } else {
                                &confirmation.delete_focus
                            };
                            window.focus(next, cx);
                        }
                    }),
                )
                .child(dialog),
        )
    }
}

/// 失败后由用户选择的处理结果，永久删除的项目不能计入可恢复数量。
#[derive(Default)]
pub(super) struct TrashSummary {
    pub(super) permanently_deleted: usize,
    pub(super) skipped: usize,
}

/// 逐项放入回收站，失败时暂停，等用户决定当前项目的处理方式。
pub(super) async fn run_trash_with_prompt(
    paths: Vec<PathBuf>,
    control: &Arc<archive::JobControl>,
    owner: &WeakEntity<App>,
    cx: &mut AsyncWindowContext,
) -> (JobResult, TrashSummary) {
    let executor = cx.background_executor().clone();
    let mut items = Vec::with_capacity(paths.len());
    let mut summary = TrashSummary::default();
    control.set_total(paths.len() as u64);
    let mut batch = TrashUndoBatch::default();
    for (index, path) in paths.into_iter().enumerate() {
        if control.is_cancelled() {
            break;
        }
        let worker_control = control.clone();
        let (updated, result) = executor
            .spawn(async move {
                let result = TrashFailure::attempt(path, &mut batch, &worker_control);
                (batch, result)
            })
            .await;
        batch = updated;
        match result {
            Ok(path) => items.push(ItemResult {
                source: Some(path),
                target: None,
                result: Ok(()),
            }),
            Err(_) if control.is_cancelled() => break,
            Err(failure) => {
                let (response, decision) = async_channel::bounded(1);
                let shown = owner.update_in(cx, |this, window, cx| {
                    let focus = cx.focus_handle();
                    window.focus(&focus, cx);
                    this.trash_failure_prompt = Some(TrashFailurePrompt {
                        name: failure
                            .path
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned(),
                        path: failure.path.display().to_string(),
                        detail: failure.error.to_string(),
                        details_visible: false,
                        response,
                        focus,
                    });
                    cx.notify();
                });
                if shown.is_err() {
                    control.cancel();
                    break;
                }
                match decision.recv().await {
                    _ if control.is_cancelled() => break,
                    Ok(TrashDecision::Skip) => summary.skipped += 1,
                    Ok(TrashDecision::Delete) => {
                        let worker_control = control.clone();
                        let Some(item) = executor
                            .spawn(async move { failure.delete(&worker_control) })
                            .await
                        else {
                            break;
                        };
                        summary.permanently_deleted += usize::from(item.result.is_ok());
                        items.push(item);
                    }
                    Ok(TrashDecision::Cancel) | Err(_) => {
                        control.cancel();
                        break;
                    }
                }
            }
        }
        control.set_completed(index as u64 + 1);
    }
    (
        JobResult {
            kind: JobKind::Trash,
            items,
            undo: executor.spawn(async move { batch.finish() }).await,
        },
        summary,
    )
}
