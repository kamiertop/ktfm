use daemon::job::FileJob;
use gpui_kit::base::Dialog;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{FocusHandle, FontWeight, Window, black, div, px, relative};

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

impl App {
    pub(super) fn can_empty_trash(&self) -> bool {
        self.at_trash_root()
            && self.file_job.is_none()
            && matches!(
                &self.pane().browser.state,
                DirectoryState::Ready(snapshot) if !snapshot.directory.entries.is_empty()
            )
    }

    pub(super) fn can_restore_trash(&self) -> bool {
        self.at_trash_root()
            && self.file_job.is_none()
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
        if !self.at_trash_root() || !self.pane_changes_allowed() || self.file_job.is_some() {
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
                && this.file_job.is_none()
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
