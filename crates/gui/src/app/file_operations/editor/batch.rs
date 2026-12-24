use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

use super::{App, NameTarget};
use daemon::job::batch::{LetterCase, RenamePlan, RenameRule, RenameSources};
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{AppContext, Entity, Task, Window, div};
use vfs::EntryKind;

const PAGE_SIZE: usize = 6;

struct PreviewTask {
    _task: Task<()>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for PreviewTask {
    fn drop(&mut self) {
        self.cancelled.store(true, Relaxed);
    }
}

pub(super) struct Batch {
    pub origin: (uuid::Uuid, u64),
    page: usize,
    pub sources: Arc<[(PathBuf, bool)]>,
    pub fields: [Entity<InputState>; 4],
    regex: bool,
    case: LetterCase,
    pub plan: Option<RenamePlan>,
    snapshot: Option<Arc<RenameSources>>,
    pending: Option<PreviewTask>,
}

impl App {
    pub(super) fn edit_batch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let browser = &self.pane().browser;
        let sources: Vec<_> = browser
            .selected_entries_in_display_order()
            .filter(|e| e.kind != EntryKind::Missing)
            .map(|e| (e.path.clone(), e.kind == EntryKind::Directory))
            .collect();
        if sources.len() != browser.selection_len()
            || sources.iter().any(|(p, _)| p.parent() != self.location())
        {
            self.show_file_operation_notice(
                tr!("archive.select_available_items_in_the_same").into(),
                true,
                cx,
            );
            return;
        }
        let fields = [
            ("rename.find", ""),
            ("rename.replace_with", ""),
            ("rename.start_number", "1"),
            ("rename.step", "1"),
        ]
        .map(|(hint, value)| {
            cx.new(|cx| crate::i18n::input(hint, window, cx).default_value(value))
        });
        let sources: Arc<[_]> = sources.into();
        let paths = sources.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let capture = cx
            .background_executor()
            .spawn(async move { RenameSources::capture(&paths, &stop) });
        let sources_for_task = sources.clone();
        let task = cx.spawn(async move |owner, cx| {
            let result = capture.await;
            let _ = owner.update(cx, |app, cx| {
                if let Some(editor) = &mut app.file_name_editor
                    && let NameTarget::Batch(batch) = &mut editor.target
                    && Arc::ptr_eq(&batch.sources, &sources_for_task)
                {
                    match result {
                        Ok(snapshot) => {
                            batch.snapshot = Some(Arc::new(snapshot));
                            app.preview_batch(cx);
                        }
                        Err(error) => {
                            editor.error = Some(crate::i18n::file_error(&error));
                            cx.notify();
                        }
                    }
                }
            });
        });
        let batch = Batch {
            origin: (self.pane().id, self.pane().navigation_revision),
            page: 0,
            sources,
            fields,
            regex: false,
            case: LetterCase::Original,
            plan: None,
            snapshot: None,
            pending: Some(PreviewTask {
                _task: task,
                cancelled,
            }),
        };
        self.edit_file_name(
            NameTarget::Batch(Box::new(batch)),
            "{stem}_{num:03}",
            window,
            cx,
        );
    }

    pub(super) fn preview_batch(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.file_name_editor else {
            return;
        };
        let NameTarget::Batch(batch) = &mut editor.target else {
            return;
        };
        let Some(snapshot) = batch.snapshot.clone() else {
            return;
        };
        batch.page = 0;
        batch.plan = None;
        batch.pending = None;
        editor.error = None;
        let [find, replace, start, step] = batch
            .fields
            .each_ref()
            .map(|field| field.read(cx).value().to_string());
        let (Ok(start), Ok(step)) = (start.parse(), step.parse()) else {
            editor.error = Some(tr!("rename.enter_non_negative_integers_for_start").into());
            cx.notify();
            return;
        };
        let rule = RenameRule {
            template: editor.input.read(cx).value().to_string(),
            find,
            replace,
            start,
            step,
            regex: batch.regex,
            case: batch.case,
        };
        let cancelled = Arc::new(AtomicBool::new(false));
        let stop = cancelled.clone();
        let token = cancelled.clone();
        let executor = cx.background_executor().clone();
        // 修改任一字段时丢弃上次任务，避免旧预览覆盖新规则。
        let task = cx.spawn(async move |owner, cx| {
            executor.timer(Duration::from_millis(150)).await;
            let result = executor
                .spawn(async move { rule.preview_snapshot(&snapshot, &stop) })
                .await;
            let _ = owner.update(cx, |app, cx| {
                if let Some(editor) = &mut app.file_name_editor
                    && let NameTarget::Batch(batch) = &mut editor.target
                {
                    if !batch
                        .pending
                        .as_ref()
                        .is_some_and(|task| Arc::ptr_eq(&task.cancelled, &token))
                    {
                        return;
                    }
                    match result {
                        Ok(plan) => batch.plan = Some(plan),
                        Err(e) => editor.error = Some(crate::i18n::file_error(&e)),
                    }
                    cx.notify();
                }
            });
        });
        batch.pending = Some(PreviewTask {
            _task: task,
            cancelled,
        });
        cx.notify();
    }
}

impl Batch {
    pub fn panel(
        &self,
        input: Input,
        running: bool,
        cx: &mut Context<App>,
    ) -> impl IntoElement + use<> {
        let [find, replace, start, step] = self.fields.each_ref().map(|field| {
            div()
                .flex_1()
                .min_w_0()
                .child(Input::new(field).disabled(running))
        });
        let mut panel = v_flex()
            .gap_2()
            .text_sm()
            .child(tr!("rename.template_hint"))
            .child(input)
            .child(
                h_flex().gap_2().child(find).child(replace).child(
                    Button::new("batch-regex")
                        .label(tr!("rename.regex"))
                        .when(self.regex, ButtonVariants::primary)
                        .disabled(running)
                        .on_click(cx.listener(|app, _, _, cx| {
                            if let Some(editor) = &mut app.file_name_editor
                                && let NameTarget::Batch(batch) = &mut editor.target
                            {
                                batch.regex = !batch.regex;
                                app.preview_batch(cx);
                            }
                        })),
                ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(tr!("rename.start"))
                    .child(start)
                    .child(tr!("rename.step"))
                    .child(step)
                    .children(
                        [
                            (tr!("rename.keep"), LetterCase::Original),
                            (tr!("rename.uppercase"), LetterCase::Upper),
                            (tr!("rename.lowercase"), LetterCase::Lower),
                        ]
                        .into_iter()
                        .map(|(label, case)| {
                            Button::new(label)
                                .label(label)
                                .when(self.case == case, ButtonVariants::primary)
                                .disabled(running)
                                .on_click(cx.listener(move |app, _, _, cx| {
                                    if let Some(editor) = &mut app.file_name_editor
                                        && let NameTarget::Batch(batch) = &mut editor.target
                                    {
                                        batch.case = case;
                                        app.preview_batch(cx);
                                    }
                                }))
                        }),
                    ),
            );
        if let Some(plan) = &self.plan {
            let count = plan.changes().len();
            let pages = count.div_ceil(PAGE_SIZE);
            let page = self.page;
            let pager = h_flex()
                .gap_2()
                .child(div().flex_1().child(tr!(
                    "rename.preview_count",
                    count = count,
                    value = self.sources.len()
                )))
                .when(pages > 1, |row| {
                    row.child(
                        Button::new("batch-prev")
                            .label(tr!("rename.previous"))
                            .disabled(page == 0)
                            .on_click(cx.listener(|app, _, _, cx| {
                                if let Some(editor) = &mut app.file_name_editor
                                    && let NameTarget::Batch(batch) = &mut editor.target
                                {
                                    batch.page = batch.page.saturating_sub(1);
                                    cx.notify();
                                }
                            })),
                    )
                    .child(format!("{} / {pages}", page + 1))
                    .child(
                        Button::new("batch-next")
                            .label(tr!("rename.next"))
                            .disabled(page + 1 >= pages)
                            .on_click(cx.listener(|app, _, _, cx| {
                                if let Some(editor) = &mut app.file_name_editor
                                    && let NameTarget::Batch(batch) = &mut editor.target
                                    && let Some(plan) = &batch.plan
                                    && batch.page + 1 < plan.changes().len().div_ceil(PAGE_SIZE)
                                {
                                    batch.page += 1;
                                    cx.notify();
                                }
                            })),
                    )
                });
            panel = panel.child(pager).children(
                plan.changes()
                    .skip(page * PAGE_SIZE)
                    .take(PAGE_SIZE)
                    .map(|(from, to)| {
                        h_flex()
                            .gap_2()
                            .child(
                                div().flex_1().truncate().child(
                                    from.file_name()
                                        .unwrap_or_default()
                                        .to_string_lossy()
                                        .into_owned(),
                                ),
                            )
                            .child("→")
                            .child(
                                div().flex_1().truncate().child(
                                    to.file_name()
                                        .unwrap_or_default()
                                        .to_string_lossy()
                                        .into_owned(),
                                ),
                            )
                    }),
            );
        }
        panel
    }
}
