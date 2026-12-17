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
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("工作区名称"));
        input.update(cx, |input, cx| input.focus(window, cx));
        self.workspace_dialog = Some(WorkspaceDialog {
            input,
            saved: BTreeMap::new(),
            busy: true,
            message: "正在读取…".into(),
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
                            dialog.message = "保存当前窗口的全部标签页、窗格布局和视图设置".into();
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
            dialog.message = "请输入 1–64 个字符的名称".into();
            return;
        }
        let existing = dialog.saved.get(&name).cloned();
        if existing.is_some() && !confirmed {
            dialog.message = match action {
                Operation::Switch => {
                    format!("切换到「{name}」将替换当前窗口的所有标签页，未保存的布局会丢失。")
                }
                Operation::Delete => format!("删除「{name}」的布局记录？磁盘文件会保留。"),
                Operation::Save => format!("使用当前布局覆盖「{name}」？"),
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
            dialog.message = "正在核对工作区…".into();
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
                                    "此工作区已更改或删除，列表已刷新，请重新选择".into();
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
            dialog.message = "有窗格尚未打开目录，无法保存完整布局".into();
            return;
        }
        dialog.busy = true;
        dialog.message = "正在保存…".into();
        self.load_workspaces(
            move || {
                Workspace::try_update(|workspace| {
                    if workspace.workspaces.get(&name) != existing.as_ref() {
                        return Err(std::io::Error::other(
                            "工作区已被其他窗口修改，请重新打开工作区",
                        )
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
            dialog.message = "请先关闭运行中的终端，等待文件操作完成后再切换".into();
            return;
        }
        let Some((seeds, active)) = restore_named_tabs(
            session,
            self.tag_state.read(cx).loaded_tags(),
            self.home.clone(),
        ) else {
            dialog.message = "工作区布局不完整，无法切换".into();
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
                    .child(format!("{} 个标签页", session.tabs.len()))
                    .child(
                        Button::new(("switch-workspace", i))
                            .label("切换")
                            .disabled(dialog.busy)
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.workspace_action(Operation::Switch, &switch, false, window, cx)
                            })),
                    )
                    .child(
                        Button::new(("delete-workspace", i))
                            .label("删除")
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
                    .child("工作区")
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().min_w_0().child(Input::new(&input)))
                            .child(
                                Button::new("save-workspace")
                                    .label("保存当前布局")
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
                            .child(Button::new("close-workspaces").label("关闭").on_click(
                                cx.listener(|app, _, window, cx| app.close_workspaces(window, cx)),
                            ))
                            .when_some(dialog.confirm.clone(), |row, (action, name)| {
                                row.child(
                                    Button::new("confirm-workspace")
                                        .label("确认")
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
