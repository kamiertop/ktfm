//! 脚本编辑期间保留独立草稿，只有显式保存后才更新右键菜单。
use gpui_kit::assets::IconName;
use gpui_kit::base::{Disableable as _, StyledExt as _};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{AppContext, Entity, PathPromptOptions, Window, div};
use settings::config::scripts::{CustomAction, Target};

use super::{Preferences, preference_choice, preference_segments};
use crate::components::icon_button;
use uuid::Uuid;

pub(super) enum EditRequest {
    Add,
    Edit(Uuid),
}

pub(super) struct Editor {
    original: Option<CustomAction>,
    name: Entity<InputState>,
    command: Entity<InputState>,
    extensions: Entity<InputState>,
    args: Vec<Entity<InputState>>,
    target: Target,
    confirm_delete: bool,
}

fn field(
    value: String,
    hint: &'static str,
    window: &mut Window,
    cx: &mut Context<Preferences>,
) -> Entity<InputState> {
    let input = cx.new(|cx| crate::i18n::input(hint, window, cx).default_value(value));
    cx.subscribe(&input, |this, _, event, cx| {
        if matches!(event, InputEvent::Change)
            && let Some(editor) = &mut this.script_editor
            && editor.confirm_delete
        {
            editor.confirm_delete = false;
            cx.notify();
        }
    })
    .detach();
    input
}

fn parse_extensions(input: &str) -> Vec<String> {
    let mut result = Vec::new();
    for item in input.split(|c: char| c.is_whitespace() || matches!(c, ',' | '，' | ';' | '；')) {
        let name = item.trim_start_matches('.').to_ascii_lowercase();
        if !name.is_empty() && !result.contains(&name) {
            result.push(name);
        }
    }
    result
}

fn target_label(target: Target) -> &'static str {
    match target {
        Target::Any => tr!("preferences.all"),
        Target::File => tr!("properties.file"),
        Target::Directory => tr!("properties.folder"),
    }
}

impl Editor {
    fn new(
        original: Option<CustomAction>,
        window: &mut Window,
        cx: &mut Context<Preferences>,
    ) -> Self {
        let action = original.clone().unwrap_or_else(|| CustomAction {
            args: vec!["{path}".into()],
            ..CustomAction::default()
        });
        let name = field(action.name.clone(), "script.name_hint", window, cx);
        name.update(cx, |input, cx| input.focus(window, cx));
        Self {
            original,
            name,
            command: field(
                action.command,
                "script.program_name_or_absolute_script_path",
                window,
                cx,
            ),
            extensions: field(
                action.extensions.join(", "),
                "script.extensions_hint",
                window,
                cx,
            ),
            args: action
                .args
                .into_iter()
                .map(|arg| field(arg, "script.one_argument", window, cx))
                .collect(),
            target: action.target,
            confirm_delete: false,
        }
    }
    pub(super) fn rebase(&mut self, latest: &[CustomAction]) {
        self.original = self
            .original
            .as_ref()
            .and_then(|old| latest.iter().find(|a| a.id == old.id))
            .cloned();
        self.confirm_delete = false;
    }
    fn to_action(&self, cx: &Context<Preferences>) -> Result<CustomAction, String> {
        let name = self.name.read(cx).value().trim().to_owned();
        let command = self.command.read(cx).value().trim().to_owned();
        if name.is_empty() || command.is_empty() {
            return Err(tr!("script.missing_name_or_program").into());
        }
        let extensions = if self.target == Target::Directory {
            Vec::new()
        } else {
            parse_extensions(&self.extensions.read(cx).value())
        };
        let action = CustomAction {
            id: self.original.as_ref().map_or_else(Uuid::new_v4, |a| a.id),
            name,
            command,
            target: self.target,
            extensions,
            enabled: self.original.as_ref().is_none_or(|action| action.enabled),
            args: self
                .args
                .iter()
                .map(|input| input.read(cx).value().to_string())
                .collect(),
        };
        Ok(action)
    }
}
impl Preferences {
    pub(super) fn edit_script(
        &mut self,
        request: EditRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 保存开关或排序时仍接受点击，等保存或回滚后再按 ID 读取最新脚本。
        if self.saving {
            self.pending_script_edit = Some(request);
            return;
        }
        if self.choosing_path {
            return;
        }
        let original = match request {
            EditRequest::Add => None,
            EditRequest::Edit(id) => {
                let Some(action) = self.draft.custom_actions.iter().find(|a| a.id == id) else {
                    return;
                };
                Some(action.clone())
            }
        };
        self.error = None;
        self.script_editor = Some(Editor::new(original, window, cx));
        cx.notify();
    }
    fn pick_script(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.choosing_path = true;
        cx.notify();
        let request = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr!("script.choose_program_or_script").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.choosing_path = false;
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(editor) = &this.script_editor {
                            if let Some(path) = paths.first().and_then(|path| path.to_str()) {
                                editor.command.update(cx, |input, cx| {
                                    input.set_value(path.to_owned(), window, cx)
                                });
                            } else {
                                this.error =
                                    Some(tr!("script.program_path_is_not_valid_text").into());
                            }
                        }
                    }
                    Ok(Ok(None)) => {}
                    Ok(Err(error)) => this.error = Some(error.to_string()),
                    Err(error) => this.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn submit_script(&mut self, delete: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        let Some(editor) = &self.script_editor else {
            return;
        };
        let mut scripts = self.draft.custom_actions.clone();
        let index = editor
            .original
            .as_ref()
            .and_then(|old| scripts.iter().position(|a| a == old));
        if editor.original.is_some() && index.is_none() {
            self.error = Some(tr!("script.script_changed_cancel_and_edit_again").into());
            cx.notify();
            return;
        }
        if delete {
            let Some(i) = index.filter(|_| editor.confirm_delete) else {
                return;
            };
            scripts.remove(i);
        } else {
            match editor.to_action(cx) {
                Ok(action) => {
                    if let Some(i) = index {
                        scripts[i] = action;
                    } else {
                        scripts.push(action);
                    }
                }
                Err(error) => {
                    self.error = Some(error);
                    cx.notify();
                    return;
                }
            }
        }
        self.error = None;
        window.focus(&self.focus, cx);
        if scripts == self.draft.custom_actions {
            self.script_editor = None;
            cx.notify();
            return;
        }
        self.change(window, cx, |draft| draft.custom_actions = scripts);
    }

    pub(super) fn scripts_page(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        if let Some(editor) = &self.script_editor {
            return self.script_form(editor, cx).into_any_element();
        }
        let muted = cx.theme().muted_foreground;
        let scripts = &self.draft.custom_actions;
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .justify_between()
                    .child(div().font_semibold().child(tr!("file.custom_scripts")))
                    .child(
                        Button::new("add-script")
                            .primary()
                            .small()
                            .label(tr!("script.add_script"))
                            .disabled(self.choosing_path)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.edit_script(EditRequest::Add, window, cx)
                            })),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child(tr!("script.usage_hint")),
            )
            .when(scripts.is_empty(), |panel| {
                panel.child(
                    div()
                        .py_6()
                        .text_center()
                        .text_color(muted)
                        .child(tr!("script.no_scripts_yet")),
                )
            })
            .children(
                scripts
                    .iter()
                    .enumerate()
                    .map(|(index, script)| self.script_row(index, script, cx)),
            )
            .into_any_element()
    }
    fn script_row(
        &self,
        index: usize,
        script: &CustomAction,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let script_id = script.id;
        let scripts = &self.draft.custom_actions;
        let muted = cx.theme().muted_foreground;
        let busy = self.busy();
        let scope = if script.extensions.is_empty() {
            target_label(script.target).to_owned()
        } else {
            script.extensions.join(" · ")
        };
        h_flex()
            .id(("script", index))
            .gap_2()
            .py_2()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                Switch::new("enabled")
                    .checked(script.enabled)
                    .disabled(busy)
                    .accessibility_label(tr!("script.enable_script"))
                    .on_change(cx.listener(move |this, value: &bool, window, cx| {
                        this.change(window, cx, |draft| {
                            if let Some(a) =
                                draft.custom_actions.iter_mut().find(|a| a.id == script_id)
                            {
                                a.enabled = *value;
                            }
                        })
                    })),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_1()
                    .child(div().truncate().text_sm().child(script.name.clone()))
                    .child(
                        div()
                            .truncate()
                            .text_xs()
                            .text_color(muted)
                            .child(format!("{scope} · {}", script.command)),
                    ),
            )
            .children(
                [
                    (false, "up", IconName::ArrowUp, tr!("script.move_up")),
                    (true, "down", IconName::ArrowDown, tr!("script.move_down")),
                ]
                .map(|(down, id, icon, label)| {
                    icon_button(id, icon, label)
                        .small()
                        .tooltip(label)
                        .disabled(
                            busy || if down {
                                index + 1 == scripts.len()
                            } else {
                                index == 0
                            },
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.change(window, cx, |draft| {
                                let Some(index) =
                                    draft.custom_actions.iter().position(|a| a.id == script_id)
                                else {
                                    return;
                                };
                                let other = if down {
                                    index + 1
                                } else {
                                    index.saturating_sub(1)
                                };
                                if other < draft.custom_actions.len() {
                                    draft.custom_actions.swap(index, other);
                                }
                            })
                        }))
                }),
            )
            .child(
                Button::new("edit")
                    .small()
                    .label(tr!("script.edit"))
                    .disabled(self.choosing_path)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.edit_script(EditRequest::Edit(script_id), window, cx)
                    })),
            )
    }

    fn script_form(&self, editor: &Editor, cx: &Context<Self>) -> impl IntoElement + use<> {
        let busy = self.busy();
        let title = if editor.original.is_some() {
            tr!("script.edit_script")
        } else {
            tr!("script.add_script")
        };
        let label = |title: &'static str| div().text_sm().child(title);
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().font_semibold().child(title))
                    .child(
                        Button::new("cancel")
                            .small()
                            .label(tr!("task.cancel"))
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.script_editor = None;
                                this.error = None;
                                window.focus(&this.focus, cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("save")
                            .small()
                            .primary()
                            .label(tr!("script.save"))
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit_script(false, window, cx)
                            })),
                    ),
            )
            .child(label(tr!("script.menu_name")))
            .child(Input::new(&editor.name).disabled(busy))
            .child(label(tr!("script.program_or_script")))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&editor.command).disabled(busy)),
                    )
                    .child(
                        Button::new("pick")
                            .small()
                            .label(tr!("archive.browse"))
                            .disabled(busy)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.pick_script(window, cx)),
                            ),
                    ),
            )
            .child(self.script_target_selector(editor, cx))
            .child(self.script_arguments(editor, cx))
            .when(editor.original.is_some(), |panel| {
                panel.child(self.script_delete_confirmation(editor, cx))
            })
    }
    fn script_target_selector(
        &self,
        editor: &Editor,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let busy = self.busy();
        let label = |title: &'static str| div().text_sm().child(title);
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .justify_between()
                    .child(label(tr!("script.applies_to")))
                    .child(preference_segments(
                        cx,
                        [
                            (Target::Any, "any"),
                            (Target::File, "files"),
                            (Target::Directory, "folders"),
                        ]
                        .map(|(target, id)| {
                            preference_choice(id, target_label(target), editor.target == target, cx)
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(editor) = &mut this.script_editor {
                                        editor.confirm_delete = false;
                                        editor.target = target;
                                        cx.notify();
                                    }
                                }))
                        }),
                    )),
            )
            .when(editor.target != Target::Directory, |panel| {
                panel
                    .child(label(tr!("script.extensions_files_only")))
                    .child(Input::new(&editor.extensions).disabled(busy))
            })
    }
    fn script_arguments(&self, editor: &Editor, cx: &Context<Self>) -> impl IntoElement + use<> {
        let busy = self.busy();
        let muted = cx.theme().muted_foreground;
        let label = |title: &'static str| div().text_sm().child(title);
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .justify_between()
                    .child(label(tr!("script.arguments_one_per_line_spaces_preserved")))
                    .child(
                        Button::new("add-arg")
                            .small()
                            .label(tr!("script.add_argument"))
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(editor) = &mut this.script_editor {
                                    let arg =
                                        field(String::new(), "script.one_argument", window, cx);
                                    arg.update(cx, |input, cx| input.focus(window, cx));
                                    editor.confirm_delete = false;
                                    editor.args.push(arg);
                                    cx.notify();
                                }
                            })),
                    ),
            )
            .children(
                editor
                    .args
                    .iter()
                    .enumerate()
                    .map(|(i, arg)| self.script_argument_row(i, arg, cx)),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(tr!("script.full_path_parent_folder_filename_name")),
            )
    }
    fn script_argument_row(
        &self,
        i: usize,
        arg: &Entity<InputState>,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let busy = self.busy();
        let id = arg.entity_id();
        h_flex()
            .gap_2()
            .id(("argument", i))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(arg).disabled(busy)),
            )
            .child(
                icon_button("remove", IconName::X, tr!("script.remove_argument"))
                    .small()
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(editor) = &mut this.script_editor
                            && let Some(index) =
                                editor.args.iter().position(|field| field.entity_id() == id)
                        {
                            editor.confirm_delete = false;
                            editor.args.remove(index);
                            cx.notify();
                        }
                    })),
            )
    }
    fn script_delete_confirmation(
        &self,
        editor: &Editor,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let busy = self.busy();
        let muted = cx.theme().muted_foreground;

        h_flex()
            .gap_2()
            .child(
                Button::new("delete-script")
                    .small()
                    .danger()
                    .label(if editor.confirm_delete {
                        tr!("script.confirm_deletion")
                    } else {
                        tr!("script.delete_script")
                    })
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(editor) = &mut this.script_editor
                            && !editor.confirm_delete
                        {
                            editor.confirm_delete = true;
                            cx.notify();
                            return;
                        }
                        this.submit_script(true, window, cx);
                    })),
            )
            .when(editor.confirm_delete, |row| {
                row.child(
                    Button::new("cancel-delete")
                        .small()
                        .label(tr!("script.cancel_deletion"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(editor) = &mut this.script_editor {
                                editor.confirm_delete = false;
                                cx.notify();
                            }
                        })),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(tr!("script.remove_hint")),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::parse_extensions;
    #[test]
    fn extensions_accept_mixed_separators() {
        assert_eq!(
            parse_extensions(".PNG，jpg; png  .WebP"),
            ["png", "jpg", "webp"]
        );
        assert_eq!(parse_extensions(" , . "), Vec::<String>::new());
    }
}
