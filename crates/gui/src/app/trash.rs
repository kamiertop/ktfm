use std::path::PathBuf;

use daemon::job::{FileJob, ItemResult, JobKind, JobResult, TrashFailure};
use gpui_kit::assets::IconName;
use gpui_kit::base::Dialog;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme, Icon, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AsyncWindowContext, FocusHandle, FontWeight, WeakEntity, Window, black, div, px, relative,
};

use super::App;
use super::browser::DirectoryState;
use super::file_operations::FileAction;
use super::preferences::ActivePreferences;
use crate::components::popup_surface;

pub(super) struct TrashConfirmation {
    job: FileJob,
    focus: FocusHandle,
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
                .accessibility_label("无法移到回收站")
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
                                                        .child("无法移到回收站"),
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
                                                    "隐藏错误详情"
                                                } else {
                                                    "显示错误详情"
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
                                        .child("永久删除会立即移除这个项目，且无法撤销。"),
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
                                .child(Button::new("trash-failure-cancel").label("取消").on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.answer_trash_failure(
                                            TrashDecision::Cancel,
                                            window,
                                            cx,
                                        );
                                    }),
                                ))
                                .child(Button::new("trash-failure-skip").label("跳过").on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.answer_trash_failure(TrashDecision::Skip, window, cx);
                                    }),
                                ))
                                .child(
                                    Button::new("trash-failure-delete")
                                        .danger()
                                        .label("删除")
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
        let (job, confirm) = match action {
            FileAction::EmptyTrash if self.can_empty_trash() => {
                (FileJob::EmptyTrash, settings.confirm_empty_trash)
            }
            FileAction::RestoreTrash | FileAction::Trash | FileAction::DeleteFromTrash => {
                let paths: Vec<_> = self
                    .pane()
                    .browser
                    .selected_entries()
                    .map(|entry| entry.path.clone())
                    .collect();
                if paths.is_empty() {
                    return;
                }
                if action == FileAction::RestoreTrash {
                    (FileJob::RestoreTrash(paths), false)
                } else {
                    (
                        FileJob::DeleteFromTrash(paths),
                        settings.confirm_permanent_delete,
                    )
                }
            }
            _ => return,
        };
        if confirm {
            let focus = cx.focus_handle();
            window.focus(&focus, cx);
            self.trash_confirmation = Some(TrashConfirmation {
                job,
                focus,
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
        let Some(confirmation) = self.trash_confirmation.take() else {
            return;
        };
        self.close_trash_confirmation(window, cx);
        self.with_pane(confirmation.pane, |this| {
            if this.at_trash_root()
                && this.pane().navigation_revision == confirmation.navigation_revision
                && !this.has_regular_file_job()
            {
                this.run_file_job(confirmation.job, window, cx);
            }
        });
    }

    pub(super) fn trash_confirmation_dialog(&self, cx: &mut Context<Self>) -> Option<Dialog> {
        let confirmation = self.trash_confirmation.as_ref()?;
        let (title, message) = match &confirmation.job {
            FileJob::EmptyTrash => (
                "清空回收站",
                "回收站中的所有项目将被彻底删除，无法还原。".to_owned(),
            ),
            FileJob::DeleteFromTrash(paths) => (
                "彻底删除",
                format!("选中的 {} 个项目将被彻底删除，无法还原。", paths.len()),
            ),
            _ => return None,
        };
        let owner = cx.weak_entity();
        Some(
            Dialog::new(cx)
                .focus_handle(confirmation.focus.clone())
                .accessibility_label(title)
                .on_open_change(move |open, _, window, cx| {
                    if !open {
                        let _ =
                            owner.update(cx, |this, cx| this.close_trash_confirmation(window, cx));
                    }
                })
                .backdrop(div().size_full().bg(black().opacity(0.35)).occlude())
                .popup(
                    popup_surface("trash-confirmation", cx)
                        .w(px(380.))
                        .max_w(relative(0.9))
                        .p_5()
                        .occlude()
                        .child(
                            v_flex()
                                .gap_3()
                                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                                .child(div().text_sm().child(message))
                                .child(
                                    h_flex()
                                        .justify_end()
                                        .gap_2()
                                        .child(Button::new("cancel-trash").label("取消").on_click(
                                            cx.listener(|this, _, window, cx| {
                                                this.close_trash_confirmation(window, cx);
                                            }),
                                        ))
                                        .child(
                                            Button::new("confirm-trash")
                                                .danger()
                                                .label(title)
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.submit_trash_confirmation(window, cx);
                                                })),
                                        ),
                                ),
                        ),
                ),
        )
    }
}

/// 逐项放入回收站，失败时暂停，等用户决定当前项目的处理方式。
pub(super) async fn run_trash_with_prompt(
    paths: Vec<PathBuf>,
    owner: &WeakEntity<App>,
    cx: &mut AsyncWindowContext,
) -> JobResult {
    let executor = cx.background_executor().clone();
    let mut items = Vec::with_capacity(paths.len());
    for path in paths {
        match executor
            .spawn(async move { TrashFailure::attempt(path) })
            .await
        {
            Ok(path) => items.push(ItemResult {
                source: Some(path),
                target: None,
                result: Ok(()),
            }),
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
                    break;
                }
                match decision.recv().await {
                    Ok(TrashDecision::Skip) => {}
                    Ok(TrashDecision::Delete) => {
                        items.push(executor.spawn(async move { failure.delete() }).await);
                    }
                    Ok(TrashDecision::Cancel) | Err(_) => break,
                }
            }
        }
    }
    JobResult {
        kind: JobKind::Trash,
        items,
    }
}
