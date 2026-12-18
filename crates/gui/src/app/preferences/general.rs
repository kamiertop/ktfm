use super::*;

#[cfg(target_os = "linux")]
pub(super) enum Handler {
    Loading,
    Known(String, bool),
    Failed(String),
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
                    Err(error) => Handler::Failed(error.to_string()),
                };
                cx.notify();
            });
        })
        .detach();
        Handler::Loading
    }

    pub(super) fn general_page(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let page = v_flex().gap_3().child(self.startup_preferences(cx));
        #[cfg(target_os = "linux")]
        let page = {
            let desktop = cx.global::<Desktop>();
            let muted = cx.theme().muted_foreground;
            let note = |text: String| div().text_sm().text_color(muted).child(text);
            let handler = match &self.handler {
                Handler::Loading => "正在查询…".to_owned(),
                Handler::Known(name, _) => format!("当前默认应用：{name}"),
                Handler::Failed(error) => error.clone(),
            };
            let active = matches!(self.handler, Handler::Known(_, true));
            page.child(preference_row(
                "默认文件管理器",
                Button::new("set-default-manager")
                    .label(if active {
                        "已设为默认"
                    } else {
                        "设为默认"
                    })
                    .disabled(active || matches!(self.handler, Handler::Loading))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.handler = Self::query_handler(true, cx);
                        cx.notify();
                    })),
            ))
            .child(note(handler))
            .child(preference_row(
                "接收「在文件夹中显示」请求",
                Switch::new("file-manager-service")
                    .accessibility_label("接收文件管理器请求")
                    .checked(self.draft.general.file_manager_service)
                    .disabled(self.busy())
                    .on_change(cx.listener(|this, value: &bool, window, cx| {
                        this.change(window, cx, |draft| {
                            draft.general.file_manager_service = *value
                        })
                    })),
            ))
            .child(note(if desktop.service.is_empty() {
                "使用 D-Bus FileManager1，仅在 ktfm 运行时生效。".into()
            } else {
                desktop.service.clone()
            }))
            .child(preference_row(
                "启动时自动检查更新",
                Switch::new("auto-update")
                    .accessibility_label("启动时自动检查更新")
                    .checked(self.draft.general.check_updates)
                    .disabled(self.busy())
                    .on_change(cx.listener(|this, value: &bool, window, cx| {
                        this.change(window, cx, |draft| draft.general.check_updates = *value)
                    })),
            ))
            .child(note(
                "从 GitHub 查询正式版本，仅提示，不会自动下载或安装。".into(),
            ))
            .child(preference_row(
                "当前版本",
                h_flex()
                    .gap_2()
                    .child(env!("CARGO_PKG_VERSION"))
                    .child(
                        Button::new("check-updates")
                            .label("检查更新")
                            .disabled(desktop.checking)
                            .on_click(|_, _, cx| desktop::check_updates(cx)),
                    )
                    .child(
                        Button::new("open-releases")
                            .ghost()
                            .label("发布页面 ↗")
                            .on_click(|_, _, cx| {
                                cx.open_url("https://github.com/kamiertop/ktfm/releases")
                            }),
                    ),
            ))
            .when(!desktop.update.is_empty(), |p| {
                p.child(note(desktop.update.clone()))
            })
        };
        page
    }
}
