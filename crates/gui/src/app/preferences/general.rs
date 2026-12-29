use super::*;
#[cfg(target_os = "linux")]
use crate::app::view::updates;

#[cfg(target_os = "linux")]
pub(super) enum Handler {
    Loading,
    Known(Option<String>, bool),
    Failed(std::io::Error),
}

impl Preferences {
    #[cfg(target_os = "linux")]
    pub(super) fn query_handler(set: bool, cx: &mut Context<Self>) -> Handler {
        let work = cx.background_spawn(async move {
            sys::file_manager::directory_handler(&format!("{APP_ID}.desktop"), set)
        });
        cx.spawn(async move |preferences, cx| {
            let result = work.await;
            let _ = preferences.update(cx, |this, cx| {
                this.handler = match result {
                    Ok((name, active)) => Handler::Known(name, active),
                    Err(error) => Handler::Failed(error),
                };
                cx.notify();
            });
        })
        .detach();
        Handler::Loading
    }

    pub(super) fn general_page(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        use settings::config::general::LanguagePreference;
        let page = v_flex()
            .gap_3()
            .child(preference_row(
                tr!("preferences.language"),
                preference_segments(
                    cx,
                    [
                        (
                            LanguagePreference::System,
                            "language-system",
                            tr!("preferences.follow_system"),
                        ),
                        (
                            LanguagePreference::ChineseSimplified,
                            "language-zh",
                            "简体中文",
                        ),
                        (LanguagePreference::English, "language-en", "English"),
                    ]
                    .into_iter()
                    .map(|(language, id, label)| {
                        preference_choice(id, label, self.draft.general.language == language, cx)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.change(window, cx, |draft| draft.general.language = language);
                            }))
                    }),
                ),
            ))
            .child(self.startup_preferences(cx));
        #[cfg(target_os = "linux")]
        let page = {
            use settings::config::general::FileManagerMode;
            let desktop = cx.global::<Desktop>();
            let muted = cx.theme().muted_foreground;
            let note = |text: String| div().text_sm().text_color(muted).child(text);
            let handler = match &self.handler {
                Handler::Loading => tr!("preferences.checking").to_owned(),
                Handler::Known(name, _) => tr!(
                    "preferences.current_default",
                    name = name.as_deref().unwrap_or(tr!("preferences.unset"))
                ),
                Handler::Failed(error) => match error.kind() {
                    std::io::ErrorKind::NotFound => tr!("preferences.install_desktop_entry").into(),
                    std::io::ErrorKind::Unsupported => tr!("preferences.association_failed").into(),
                    _ => error.to_string(),
                },
            };
            let active = matches!(self.handler, Handler::Known(_, true));
            page.child(preference_row(
                tr!("preferences.default_file_manager"),
                Button::new("set-default-manager")
                    .label(if active {
                        tr!("preferences.already_default")
                    } else {
                        tr!("preferences.set_as_default")
                    })
                    .disabled(active || matches!(self.handler, Handler::Loading))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.handler = Self::query_handler(true, cx);
                        cx.notify();
                    })),
            ))
            .child(note(handler))
            .child(preference_row(
                tr!("preferences.handle_show_in_folder_requests"),
                preference_segments(
                    cx,
                    [
                        (
                            "fm-off",
                            tr!("preferences.file_manager_off"),
                            FileManagerMode::Off,
                        ),
                        (
                            "fm-running",
                            tr!("preferences.file_manager_running"),
                            FileManagerMode::WhileRunning,
                        ),
                        (
                            "fm-always",
                            tr!("preferences.file_manager_always"),
                            FileManagerMode::Always,
                        ),
                    ]
                    .into_iter()
                    .map(|(id, label, mode)| {
                        preference_choice(
                            id,
                            label,
                            self.draft.general.file_manager_mode == mode,
                            cx,
                        )
                        .disabled(self.busy())
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.change(window, cx, |draft| {
                                    draft.general.file_manager_mode = mode
                                });
                            },
                        ))
                    }),
                ),
            ))
            .child(note(desktop.service_label()))
            .child(note(tr!("preferences.file_manager_activation_hint").into()))
            .child(preference_row(
                tr!("chooser.preference"),
                Switch::new("file-chooser")
                    .accessibility_label(tr!("chooser.preference"))
                    .checked(self.draft.general.file_chooser)
                    .disabled(self.busy())
                    .on_change(cx.listener(|this, value: &bool, window, cx| {
                        this.change(window, cx, |draft| draft.general.file_chooser = *value)
                    })),
            ))
            .child(note(tr!("chooser.hint").into()))
            .child(preference_row(
                tr!("preferences.check_for_updates_at_startup"),
                Switch::new("auto-update")
                    .accessibility_label(tr!("preferences.check_for_updates_at_startup"))
                    .checked(self.draft.general.check_updates)
                    .disabled(self.busy())
                    .on_change(cx.listener(|this, value: &bool, window, cx| {
                        this.change(window, cx, |draft| draft.general.check_updates = *value)
                    })),
            ))
            .child(note(
                tr!("preferences.checks_github_for_stable_releases_updates").into(),
            ))
            .child(preference_row(
                tr!("preferences.current_version"),
                h_flex()
                    .gap_2()
                    .child(updates::current_version())
                    .child(
                        Button::new("check-updates")
                            .label(tr!("preferences.check_for_updates"))
                            .disabled(desktop.checking)
                            .on_click(|_, _, cx| updates::check_updates_manual(cx)),
                    )
                    .child(
                        Button::new("open-releases")
                            .ghost()
                            .label(tr!("preferences.releases"))
                            .on_click(|_, _, cx| {
                                cx.open_url("https://github.com/kamiertop/ktfm/releases")
                            }),
                    ),
            ))
            .when_some(
                cx.global::<ActivePreferences>()
                    .0
                    .general
                    .ignored_update_version
                    .clone(),
                |p, version| {
                    p.child(
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(note(tr!(
                                "updates.ignored_version_label",
                                version = version
                            )))
                            .child(
                                Button::new("clear-ignored-update")
                                    .ghost()
                                    .label(tr!("updates.clear_ignored_version"))
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        updates::clear_ignored_update(cx);
                                        cx.notify();
                                    })),
                            ),
                    )
                },
            )
            .when_some(desktop.update_label(), |p, message| p.child(note(message)))
        };
        page
    }
}
