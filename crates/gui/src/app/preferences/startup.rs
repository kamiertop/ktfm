use gpui_kit::base::Disableable as _;
use gpui_kit::component::{ActiveTheme, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{PathPromptOptions, SharedString, Window, div};
use settings::config::general::StartupBehavior;

use super::{Preferences, preference_choice, preference_row, preference_segments};
use crate::components::truncated_text;

impl Preferences {
    pub(super) fn startup_preferences(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let behavior = &self.draft.general.startup_behavior;
        let specified_path = match behavior {
            StartupBehavior::OpenSpecifiedDir(path) => Some(path.to_string_lossy().into_owned()),
            _ => None,
        };
        let busy = self.busy();
        let muted = cx.theme().muted_foreground;
        v_flex()
            .gap_3()
            .child(preference_row(
                tr!("preferences.on_startup"),
                preference_segments(
                    cx,
                    [
                        (
                            "restore-workspace",
                            tr!("preferences.restore_session"),
                            StartupBehavior::RestoreLastDir,
                        ),
                        (
                            "open-home",
                            tr!("preferences.open_home"),
                            StartupBehavior::HomeDir,
                        ),
                    ]
                    .into_iter()
                    .map(|(id, label, target)| {
                        preference_choice(id, label, *behavior == target, cx)
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.change(window, cx, |draft| {
                                    draft.general.startup_behavior = target.clone();
                                });
                            }))
                    })
                    .chain(std::iter::once(
                        preference_choice(
                            "choose-startup-directory",
                            tr!("preferences.choose_folder"),
                            specified_path.is_some(),
                            cx,
                        )
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.choose_startup_directory(window, cx);
                        })),
                    )),
                ),
            ))
            .when_some(specified_path, |page, path| {
                let text = SharedString::from(path);
                page.child(preference_row(
                    tr!("preferences.startup_folder"),
                    div()
                        .min_w_0()
                        .text_color(muted)
                        .truncate()
                        .child(truncated_text(text.clone(), text)),
                ))
            })
    }

    fn choose_startup_directory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() {
            return;
        }
        self.choosing_path = true;
        self.error = None;
        cx.notify();
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(tr!("preferences.choose_startup_folder").into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = selection.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.choosing_path = false;
                match result {
                    Ok(Ok(paths)) => {
                        if let Some(path) = paths.and_then(|paths| paths.into_iter().next()) {
                            this.change(window, cx, |draft| {
                                draft.general.startup_behavior =
                                    StartupBehavior::OpenSpecifiedDir(path);
                            });
                        }
                    }
                    Ok(Err(error)) => {
                        this.error = Some(tr!(
                            "preferences.could_not_open_folder_picker",
                            error = error
                        ))
                    }
                    Err(error) => {
                        this.error = Some(tr!("preferences.folder_selection_failed", error = error))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
