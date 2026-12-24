//! 命名工作区仅在显式保存时更新，不随窗口会话自动覆盖。
use std::collections::BTreeMap;

use crate::app::App;
use crate::app::io_queue::IoQueue;
use crate::app::keymap::CancelWorkspace;
use crate::app::tabs::restore_named_tabs;
use crate::components::popup_surface;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Disableable, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{AppContext, Entity, Window, div, px, relative, rgba};
use settings::config::tab::Session;
use settings::config::workspace::Workspace;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Save,
    Delete,
    Switch,
}

pub(in crate::app) struct WorkspaceDialog {
    input: Entity<InputState>,
    saved: BTreeMap<String, Session>,
    busy: bool,
    message: String,
    confirm: Option<(Operation, String)>,
}

impl App {
    pub(in crate::app) fn open_workspaces(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.pane_changes_allowed() {
            return;
        }
        let input = cx.new(|cx| crate::i18n::input("workspace.workspace_name", window, cx));
        input.update(cx, |input, cx| input.focus(window, cx));
        self.workspace_dialog = Some(WorkspaceDialog {
            input,
            saved: BTreeMap::new(),
            busy: true,
            message: tr!("preferences.reading").into(),
            confirm: None,
        });
        self.load_workspaces(Workspace::load, cx);
        cx.notify();
    }

    fn load_workspaces(
        &self,
        work: impl FnOnce() -> settings::Result<Workspace> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let owner = cx.weak_entity();
        let Some(dialog) = &self.workspace_dialog else {
            return;
        };
        let input = dialog.input.clone();
        IoQueue::submit(cx, work, move |result, cx| {
            let _ = owner.update(cx, |app, cx| {
                if let Some(dialog) = &mut app.workspace_dialog
                    && dialog.input == input
                {
                    dialog.busy = false;
                    match result {
                        Ok(workspace) => {
                            dialog.saved = workspace.workspaces;
                            dialog.message = tr!("workspace.save_hint").into();
                        }
                        Err(e) => dialog.message = e.to_string(),
                    }
                    cx.notify();
                }
            });
        });
    }

    fn close_workspaces(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace_dialog = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn workspace_action(
        &mut self,
        action: Operation,
        name: &str,
        confirmed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = &mut self.workspace_dialog else {
            return;
        };
        if dialog.busy {
            return;
        }
        cx.notify();
        dialog.confirm = None;
        let name = name.trim().to_owned();
        if name.is_empty() || name.chars().count() > 64 || name.contains(char::is_control) {
            dialog.message = tr!("workspace.enter_a_name_with_1_64").into();
            return;
        }
        let existing = dialog.saved.get(&name).cloned();
        if existing.is_some() && !confirmed {
            dialog.message = match action {
                Operation::Switch => {
                    tr!("workspace.switch_confirm", name = name)
                }
                Operation::Delete => tr!("workspace.delete_layout_files_on_disk_will", name = name),
                Operation::Save => tr!("workspace.overwrite_with_the_current_layout", name = name),
            };
            dialog.confirm = Some((action, name));
            return;
        }
        if action == Operation::Switch {
            let Some(session) = existing else { return };
            let Some(handle) = window.window_handle().downcast::<Self>() else {
                return;
            };
            let input = dialog.input.clone();
            dialog.busy = true;
            dialog.message = tr!("workspace.checking_workspace").into();
            IoQueue::submit(cx, Workspace::load, move |result, cx| {
                let _ = handle.update(cx, |app, window, cx| {
                    let Some(dialog) = app
                        .workspace_dialog
                        .as_mut()
                        .filter(|dialog| dialog.input == input)
                    else {
                        return;
                    };
                    dialog.busy = false;
                    cx.notify();
                    match result {
                        Ok(workspace) => {
                            dialog.saved = workspace.workspaces;
                            if dialog.saved.get(&name) != Some(&session) {
                                dialog.message =
                                    tr!("workspace.workspace_changed_or_deleted_list_refreshed")
                                        .into();
                                return;
                            }
                            app.apply_workspace(&session, window, cx);
                        }
                        Err(error) => dialog.message = error.to_string(),
                    }
                });
            });
            return;
        }
        let replacement = (action == Operation::Save).then(|| self.session_snapshot());
        let Some(dialog) = &mut self.workspace_dialog else {
            return;
        };
        if replacement
            .as_ref()
            .is_some_and(|s| s.tabs.len() != self.tabs.len())
        {
            dialog.message = tr!("workspace.cannot_save_layout_until_all_panes").into();
            return;
        }
        dialog.busy = true;
        dialog.message = tr!("tag.saving").into();
        self.load_workspaces(
            move || {
                Workspace::try_update(|workspace| {
                    if workspace.workspaces.get(&name) != existing.as_ref() {
                        return Err(std::io::Error::other(tr!(
                            "workspace.workspace_changed_in_another_window_reopen"
                        ))
                        .into());
                    }
                    if let Some(session) = replacement {
                        workspace.workspaces.insert(name, session);
                    } else {
                        workspace.workspaces.remove(&name);
                    }
                    Ok(())
                })
            },
            cx,
        );
    }

    fn apply_workspace(&mut self, session: &Session, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.workspace_dialog else {
            return;
        };
        if !self.file_jobs.is_empty()
            || self
                .tabs
                .iter()
                .flat_map(|tab| &tab.panes)
                .any(|pane| pane.terminal.is_running(cx))
        {
            dialog.message = tr!("workspace.busy").into();
            return;
        }
        let Some((seeds, active)) = restore_named_tabs(
            session,
            self.tag_state.read(cx).loaded_tags(),
            self.home.clone(),
        ) else {
            dialog.message = tr!("workspace.cannot_switch_to_an_incomplete_workspace").into();
            return;
        };
        self.close_workspaces(window, cx);
        self.tab_hover = None;
        self.page_drag = None;
        for pane in self.tabs.iter().flat_map(|tab| &tab.panes) {
            self.thumbnails.release_pane(pane.id);
        }
        self.tabs = seeds
            .into_iter()
            .map(|seed| seed.build(window, cx))
            .collect();
        self.active_tab = active;
        self.activate_tab(window, cx);
    }

    pub(in crate::app) fn workspace_dialog(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let dialog = self.workspace_dialog.as_ref()?;
        let input = dialog.input.clone();
        let mut list = v_flex().gap_2();
        for (i, (name, session)) in dialog.saved.iter().enumerate() {
            let switch = name.clone();
            let delete = name.clone();
            list = list.child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().truncate().child(name.clone()))
                    .child(tr_count!(
                        "workspace.tabs",
                        "workspace.tabs_one",
                        value = session.tabs.len()
                    ))
                    .child(
                        Button::new(("switch-workspace", i))
                            .label(tr!("workspace.switch"))
                            .disabled(dialog.busy)
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.workspace_action(Operation::Switch, &switch, false, window, cx)
                            })),
                    )
                    .child(
                        Button::new(("delete-workspace", i))
                            .label(tr!("trash.delete"))
                            .disabled(dialog.busy)
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.workspace_action(Operation::Delete, &delete, false, window, cx)
                            })),
                    ),
            );
        }
        let panel = popup_surface("workspace-dialog", cx)
            .w(px(490.))
            .max_w(relative(0.9))
            .p_4()
            .key_context("WorkspaceDialog")
            .on_action(
                cx.listener(|app, _: &CancelWorkspace, window, cx| {
                    app.close_workspaces(window, cx)
                }),
            )
            .child(
                v_flex()
                    .gap_3()
                    .child(tr!("toolbar.workspace"))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().min_w_0().child(Input::new(&input)))
                            .child(
                                Button::new("save-workspace")
                                    .label(tr!("workspace.save_current_layout"))
                                    .primary()
                                    .disabled(dialog.busy)
                                    .on_click(cx.listener(move |app, _, window, cx| {
                                        let name = input.read(cx).value();
                                        app.workspace_action(
                                            Operation::Save,
                                            &name,
                                            false,
                                            window,
                                            cx,
                                        );
                                    })),
                            ),
                    )
                    .child(div().max_h(px(240.)).child(list).overflow_y_scrollbar())
                    .child(div().text_sm().child(dialog.message.clone()))
                    .child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("close-workspaces")
                                    .label(tr!("common.close"))
                                    .on_click(cx.listener(|app, _, window, cx| {
                                        app.close_workspaces(window, cx)
                                    })),
                            )
                            .when_some(dialog.confirm.clone(), |row, (action, name)| {
                                row.child(
                                    Button::new("confirm-workspace")
                                        .label(tr!("workspace.confirm"))
                                        .primary()
                                        .on_click(cx.listener(move |app, _, window, cx| {
                                            app.workspace_action(action, &name, true, window, cx)
                                        })),
                                )
                            }),
                    ),
            );
        Some(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x00000040))
                .child(panel),
        )
    }
}
