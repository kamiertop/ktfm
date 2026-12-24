//! 菜单与执行时都检查当前脚本，避免执行已经禁用或删除的旧配置。
use super::App;
use super::preferences::ActivePreferences;
use gpui_kit::prelude::*;
use settings::config::scripts::CustomAction;
use std::path::Path;
use uuid::Uuid;
use vfs::EntryKind;

pub(super) fn matches_target(action: &CustomAction, path: &Path, kind: EntryKind) -> bool {
    match kind {
        EntryKind::Directory => action.matches(path, true),
        EntryKind::File => action.matches(path, false),
        _ => false,
    }
}

impl App {
    pub(super) fn run_script(&mut self, id: Uuid, path: &Path, cx: &mut Context<Self>) {
        let Some(index) = self.pane().browser.visible_entry_index(path) else {
            return;
        };
        let Some((path, kind)) = self.entry_target(index) else {
            return;
        };
        let Some(action) = cx
            .global::<ActivePreferences>()
            .0
            .custom_actions
            .iter()
            .find(|item| item.id == id && matches_target(item, &path, kind))
            .cloned()
        else {
            return;
        };
        let task = cx.background_spawn(async move {
            let result = sys::scripts::run(&action.command, &action.args, &path).await;
            (action.name, result)
        });
        cx.spawn(async move |this, cx| {
            let (name, result) = task.await;
            if let Err(error) = result {
                let _ = this.update(cx, |app, cx| {
                    app.show_file_operation_notice(
                        tr!("file.could_not_run", name = name, error = error),
                        true,
                        cx,
                    )
                });
            }
        })
        .detach();
    }
}
