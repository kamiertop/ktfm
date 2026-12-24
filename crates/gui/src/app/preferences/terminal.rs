use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::Input;
use gpui_kit::component::{ActiveTheme, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{PathPromptOptions, Window, div, px};
use settings::config::terminal::{
    DEFAULT_FONT_SIZE, FONT_SIZE_RANGE, TerminalCursorShape, TerminalMode,
};

use super::{Preferences, preference_choice, preference_row, preference_segments};
use crate::app::keymap::{SHORTCUTS, ShortcutScope};

impl Preferences {
    fn choose_terminal_program(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() || self.draft.terminal.mode != TerminalMode::External {
            return;
        }
        self.choosing_path = true;
        self.error = None;
        cx.notify();
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr!("preferences.choose_external_terminal").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = selection.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.choosing_path = false;
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.first() {
                            if let Some(path) = path.to_str() {
                                this.change(window, cx, |draft| {
                                    draft.terminal.external_program = quote_program_path(path)
                                });
                                return;
                            }
                            this.error = Some(tr!("script.program_path_is_not_valid_text").into());
                        }
                    }
                    Ok(Ok(None)) => {}
                    Ok(Err(error)) => {
                        this.error =
                            Some(tr!("preferences.could_not_open_file_picker", error = error))
                    }
                    Err(error) => {
                        this.error = Some(tr!("preferences.file_selection_failed", error = error))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn font_size_control(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let lower = *FONT_SIZE_RANGE.start();
        let upper = *FONT_SIZE_RANGE.end();
        let configured = self.draft.terminal.font_size;
        let displayed_size = if configured.is_finite() {
            configured.clamp(lower, upper)
        } else {
            DEFAULT_FONT_SIZE
        };
        h_flex()
            .gap_2()
            .items_center()
            .child(
                Button::new("terminal-font-decrease")
                    .outline()
                    .small()
                    .label("−")
                    .disabled(self.embedded_disabled() || displayed_size <= lower)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if !this.embedded_disabled() {
                            this.change(window, cx, |draft| {
                                draft.terminal.font_size = (displayed_size - 1.).max(lower)
                            });
                        }
                    })),
            )
            .child(
                div()
                    .min_w(px(60.))
                    .text_center()
                    .text_sm()
                    .child(format!("{displayed_size} px")),
            )
            .child(
                Button::new("terminal-font-increase")
                    .outline()
                    .small()
                    .label("+")
                    .disabled(self.embedded_disabled() || displayed_size >= upper)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if !this.embedded_disabled() {
                            this.change(window, cx, |draft| {
                                draft.terminal.font_size = (displayed_size + 1.).min(upper)
                            });
                        }
                    })),
            )
    }

    pub(super) fn terminal_page(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        v_flex()
            .gap_3()
            .child(preference_row(
                tr!("preferences.shortcut_opens"),
                preference_segments(
                    cx,
                    [
                        (
                            "embedded-terminal",
                            tr!("preferences.embedded_terminal"),
                            TerminalMode::Embedded,
                        ),
                        (
                            "external-terminal",
                            tr!("preferences.external_terminal"),
                            TerminalMode::External,
                        ),
                    ]
                    .into_iter()
                    .map(|(id, label, mode)| {
                        preference_choice(id, label, self.draft.terminal.mode == mode, cx)
                            .disabled(self.busy())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.change(window, cx, |draft| draft.terminal.mode = mode);
                            }))
                    }),
                ),
            ))
            .child(preference_row(
                tr!("preferences.cursor_shape"),
                preference_segments(
                    cx,
                    [
                        (
                            "terminal-cursor-block",
                            tr!("preferences.block"),
                            TerminalCursorShape::Block,
                        ),
                        (
                            "terminal-cursor-beam",
                            tr!("preferences.bar"),
                            TerminalCursorShape::Beam,
                        ),
                        (
                            "terminal-cursor-underline",
                            tr!("preferences.underline"),
                            TerminalCursorShape::Underline,
                        ),
                    ]
                    .into_iter()
                    .map(|(id, label, shape)| {
                        preference_choice(id, label, self.draft.terminal.cursor_shape == shape, cx)
                            .disabled(self.embedded_disabled())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if !this.embedded_disabled() {
                                    this.change(window, cx, |draft| {
                                        draft.terminal.cursor_shape = shape
                                    });
                                }
                            }))
                    }),
                ),
            ))
            .child(preference_row(
                tr!("preferences.background_color"),
                div().w(px(176.)).child(
                    Input::new(&self.terminal_background).disabled(self.embedded_disabled()),
                ),
            ))
            .child(preference_row(
                tr!("preferences.font_size"),
                self.font_size_control(cx),
            ))
            .children(
                SHORTCUTS
                    .iter()
                    .enumerate()
                    .filter(|(_, entry)| entry.scope == ShortcutScope::Terminal)
                    .map(|(index, _)| self.shortcut_row(index, cx)),
            )
            .child(self.external_program_row(cx))
    }

    fn external_program_row(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let program = &self.draft.terminal.external_program;
        let disabled = self.busy() || self.draft.terminal.mode != TerminalMode::External;
        let automatic = program.is_empty();
        let program_path = sys::opener::split_command(program).map(|(name, _)| name);
        let modes = preference_segments(
            cx,
            vec![
                preference_choice(
                    "automatic-terminal-program",
                    tr!("preferences.auto_detect"),
                    automatic,
                    cx,
                )
                .disabled(disabled)
                .on_click(cx.listener(|this, _, window, cx| {
                    if this.draft.terminal.mode == TerminalMode::External {
                        this.change(window, cx, |draft| draft.terminal.external_program.clear());
                    }
                })),
                preference_choice(
                    "browse-terminal-program",
                    tr!("preferences.choose_app"),
                    !automatic,
                    cx,
                )
                .disabled(disabled)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.choose_terminal_program(window, cx);
                })),
            ],
        );
        v_flex()
            .gap_1()
            .child(preference_row(
                tr!("preferences.external_terminal_program"),
                modes,
            ))
            .when_some(program_path, |row, path| {
                row.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_right()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(path),
                )
            })
    }

    pub(super) fn embedded_disabled(&self) -> bool {
        self.busy() || self.draft.terminal.mode != TerminalMode::Embedded
    }
}

fn quote_program_path(path: &str) -> String {
    format!("'{}'", path.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::quote_program_path;

    #[test]
    fn selected_program_paths_round_trip_through_command_parser() {
        let path = "/opt/Terminal's files/term\name";
        let command = quote_program_path(path);
        assert_eq!(
            sys::opener::split_command(&command),
            Some((path.to_owned(), vec![]))
        );
    }
}
