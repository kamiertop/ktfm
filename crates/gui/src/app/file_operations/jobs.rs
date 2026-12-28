//! 任务生命周期、撤销记录和完成后的视图更新。

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use archive::{ArchivePasswordError, ExtractOptions, JobControl};
use daemon::files::TransferMode;
use daemon::job::{CopyConflict, CopyResponse, FileJob, JobKind, JobResult, UndoStep};
#[cfg(target_os = "linux")]
use gpui_kit::AppContext;
use gpui_kit::{Context, EntityId, FocusHandle, Global, Task, Window};
use settings::config::tab::Location;
use uuid::Uuid;

use super::{App, FileClipboard, worker};
use crate::app::browser::{PendingSelection, job_affects_directory};
use crate::app::trash::TrashSummary;
use crate::app::volumes::SharedStorage;

#[derive(Default)]
pub struct FileJobs {
    running: usize,
    pending_quit: Option<Task<()>>,
    next_id: u64,
    undo: Vec<UndoStep>,
    pub(in crate::app) undo_running: bool,
}

impl Global for FileJobs {}

impl FileJobs {
    pub(super) fn take_undo(&mut self) -> Vec<UndoStep> {
        std::mem::take(&mut self.undo)
    }

    fn remember_undo(&mut self, outcome: &mut JobResult) {
        // 失败或跳过不影响已有记录；不可撤销的实际变更会清空旧记录。
        if outcome.kind == JobKind::Undo || outcome.changed_items().next().is_some() {
            self.undo = std::mem::take(&mut outcome.undo);
        }
    }

    pub fn quit_if_idle(cx: &mut gpui_kit::App) {
        if !cx.windows().is_empty() || cx.global::<Self>().running != 0 {
            return;
        }
        if !cx.global::<FileClipboard>().published {
            cx.quit();
            return;
        }
        // 与 Nautilus 一样，空闲后再保留 12 秒，供其他应用请求文件列表。
        // 再次关窗时替换旧任务，避免上次的定时器提前结束新的等待期。
        let timeout = cx.background_executor().timer(Duration::from_secs(12));
        let task = cx.spawn(async move |cx| {
            timeout.await;
            cx.update(|cx| {
                if cx.windows().is_empty() && cx.global::<Self>().running == 0 {
                    cx.quit();
                }
            });
        });
        cx.global_mut::<Self>().pending_quit = Some(task);
    }
}

pub(in crate::app) struct PendingCopyConflict {
    pub(in crate::app) conflict: CopyConflict,
    pub(in crate::app) focus: FocusHandle,
    pub(in crate::app) previous_focus: Option<FocusHandle>,
    pub(in crate::app) apply_to_all: bool,
    pub(in crate::app) reply: async_channel::Sender<CopyResponse>,
}

pub(in crate::app) struct RunningFileJob {
    pub(in crate::app) id: u64,
    pub(in crate::app) name: Option<String>,
    pub(in crate::app) kind: JobKind,
    pub(in crate::app) pane_id: Uuid,
    pub(in crate::app) control: Arc<JobControl>,
    pub(in crate::app) started: std::time::Instant,
    pub(in crate::app) show_progress: bool,
    pub(in crate::app) copy_conflict: Option<PendingCopyConflict>,
}

pub(in crate::app) struct FileOperationNotice {
    pub(in crate::app) message: String,
    pub(in crate::app) is_error: bool,
    // 替换通知时一并取消旧定时器，防止提前关闭新的提示。
    _timeout: Task<()>,
}

struct JobOrigin {
    editor: Option<EntityId>,
    pane: Uuid,
    navigation_revision: u64,
    selection_revision: u64,
    deletion: Option<PendingSelection>,
    copy_directory: Option<PathBuf>,
    extract_options: Option<ExtractOptions>,
}

impl JobOrigin {
    fn capture(app: &App, job: &FileJob) -> Self {
        let pane = app.pane();
        let deletion = match job {
            FileJob::Trash(paths) => pane.browser.capture_deletion_selection(paths),
            FileJob::DeleteFromTrash(items) => pane
                .browser
                .capture_deletion_selection(items.iter().map(|item| &item.path)),
            FileJob::DeletePermanently(targets) => pane
                .browser
                .capture_deletion_selection(targets.iter().map(|target| &target.path)),
            _ => None,
        };
        Self {
            editor: match job {
                FileJob::Create { .. } | FileJob::Rename { .. } => {
                    app.file_name_editor.as_ref().map(super::FileNameEditor::id)
                }
                _ => None,
            },
            pane: pane.id,
            navigation_revision: pane.navigation_revision,
            selection_revision: pane.browser.selection_revision,
            deletion,
            copy_directory: match job {
                FileJob::Transfer {
                    directory,
                    mode: TransferMode::Copy,
                    ..
                } => Some(directory.clone()),
                _ => None,
            },
            extract_options: match job {
                FileJob::ExtractArchive { options, .. } => Some(options.clone()),
                _ => None,
            },
        }
    }

    fn is_current(&self, app: &App) -> bool {
        let pane = app.pane();
        pane.id == self.pane && pane.navigation_revision == self.navigation_revision
    }
}

fn output_paths(outcome: &JobResult, copy_directory: Option<&Path>) -> HashSet<PathBuf> {
    outcome
        .changed_items()
        .filter_map(|item| item.target.as_deref())
        .map(|target| {
            // 合并时撤销记录精确到新增子项，选区则指向粘贴目录下的顶层项目。
            if let Some(directory) = copy_directory
                && let Ok(relative) = target.strip_prefix(directory)
                && let Some(first) = relative.iter().next()
            {
                return directory.join(first);
            }
            target.to_owned()
        })
        .collect()
}

fn job_name(job: &FileJob) -> Option<String> {
    match job {
        FileJob::ExtractArchive { source, .. } => source
            .file_name()
            .map(|name| name.to_string_lossy().into_owned()),
        FileJob::Compress { name, format, .. } => {
            Some(format!("{}.{}", name.to_string_lossy(), format.extension()))
        }
        FileJob::Transfer { directory, .. } | FileJob::TransferFromTrash { directory, .. } => {
            Some(tr!("archive.destination", value = directory.display()))
        }
        _ => None,
    }
}

impl App {
    pub(in crate::app) fn show_file_operation_notice(
        &mut self,
        message: String,
        is_error: bool,
        cx: &mut Context<Self>,
    ) {
        let delay = if is_error { 6 } else { 3 };
        let timer = cx.background_executor().timer(Duration::from_secs(delay));
        let timeout = cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |this, cx| {
                this.file_operation_notice = None;
                cx.notify();
            });
        });
        self.file_operation_notice = Some(FileOperationNotice {
            message,
            is_error,
            _timeout: timeout,
        });
    }

    pub(in crate::app) fn can_undo_file_operation(&self, cx: &gpui_kit::App) -> bool {
        let jobs = cx.global::<FileJobs>();
        self.pane_changes_allowed() && jobs.running == 0 && !jobs.undo.is_empty()
    }

    pub(in crate::app) fn run_file_job(
        &mut self,
        job: FileJob,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run_file_job_inner(job, false, window, cx);
    }

    pub(super) fn run_file_job_inner(
        &mut self,
        job: FileJob,
        pasted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let kind = job.kind();
        if !can_submit(
            kind,
            self.has_regular_file_job(),
            cx.global::<FileJobs>().undo_running,
        ) {
            if pasted {
                cx.global_mut::<FileClipboard>().pasting = false;
            }
            self.show_file_operation_notice(
                tr!("task.wait_for_the_current_file_operation").into(),
                true,
                cx,
            );
            return;
        }
        let origin = JobOrigin::capture(self, &job);
        let name = job_name(&job);
        let jobs = cx.global_mut::<FileJobs>();
        jobs.running += 1;
        jobs.undo_running = kind == JobKind::Undo;
        let job_id = jobs.next_id;
        jobs.next_id += 1;

        let control = Arc::new(JobControl::default());
        let started = std::time::Instant::now();
        self.file_jobs.push(RunningFileJob {
            id: job_id,
            kind,
            pane_id: origin.pane,
            name,
            control: control.clone(),
            started,
            show_progress: false,
            copy_conflict: None,
        });
        self.watch_file_job(job_id, control.clone(), cx);
        let clipboard_revision = cx.global::<FileClipboard>().revision;
        self.pane_mut().browser.action_error = None;
        if origin.editor.is_some() {
            self.set_editor_error(None, window, cx);
        }
        let app_context = cx.to_async();
        cx.spawn_in(window, async move |this, cx| {
            let (mut outcome, trash) =
                worker::run_job(job, job_id, control.clone(), &this, cx).await;
            #[cfg(target_os = "linux")]
            if started.elapsed().as_secs() >= 10 {
                let status = if stopped_early(kind, &control) {
                    tr!("task.task_cancelled")
                } else if outcome.items.iter().any(|i| i.result.is_err()) {
                    tr!("task.some_operations_failed")
                } else {
                    tr!("task.task_finished")
                };
                cx.background_spawn(async move {
                    let _ = std::process::Command::new("notify-send")
                        .args(["-a", "ktfm", "ktfm", status])
                        .status();
                })
                .detach();
            }
            // 窗口关闭后仍需结算任务并释放应用内剪贴板。
            app_context.update(|cx| {
                let jobs = cx.global_mut::<FileJobs>();
                jobs.running -= 1;
                if kind == JobKind::Undo {
                    jobs.undo_running = false;
                }
                jobs.remember_undo(&mut outcome);
                cx.global_mut::<FileClipboard>()
                    .finish_job(&outcome, clipboard_revision, pasted);
                SharedStorage::request_usage_refresh(cx);
                FileJobs::quit_if_idle(cx);
            });
            let _ = this.update_in(cx, |this, window, cx| {
                this.file_jobs.retain(|task| task.id != job_id);
                this.finish_file_job(
                    origin,
                    &outcome,
                    trash,
                    stopped_early(kind, &control),
                    window,
                    cx,
                );
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn watch_file_job(&self, job_id: u64, watched: Arc<JobControl>, cx: &mut Context<Self>) {
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let mut previous = None;
            // 给快速操作留出完成时间，避免任务卡片闪动。
            let mut interval = Duration::from_millis(350);
            loop {
                executor.timer(interval).await;
                interval = Duration::from_millis(125);
                let current = watched.progress();
                let active = this
                    .update(cx, |this, cx| {
                        let Some(task) = this.file_jobs.iter_mut().find(|task| task.id == job_id)
                        else {
                            return false;
                        };
                        let was_visible = std::mem::replace(&mut task.show_progress, true);
                        if !was_visible || previous != current {
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !active {
                    break;
                }
                previous = current;
            }
        })
        .detach();
    }

    fn finish_file_job(
        &mut self,
        origin: JobOrigin,
        outcome: &JobResult,
        trash: TrashSummary,
        cancelled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let kind = outcome.kind;
        let summary = completion_notice(outcome, trash, cancelled);
        self.record_result(
            outcome,
            cancelled,
            summary.as_deref(),
            origin.copy_directory.as_deref(),
        );
        if let Some(message) = summary {
            self.show_file_operation_notice(message, false, cx);
        }
        if cancelled && kind.is_archive() {
            return;
        }

        let mut failures = outcome
            .items
            .iter()
            .filter_map(|item| Some((item, item.result.as_ref().err()?)));
        let failure = failures.next();
        let changed = outcome.changed_items().next().is_some();
        if changed || failure.is_some() {
            self.refresh_job_views(&origin, outcome, cx);
        }
        let pane = if self.pane_index(origin.pane).is_some() {
            origin.pane
        } else {
            self.tab().focused_pane().id
        };
        self.with_pane(pane, |app| {
            let still_here = origin.is_current(app);
            let owns_editor = origin.editor.is_some_and(|id| {
                app.file_name_editor
                    .as_ref()
                    .is_some_and(|editor| editor.id() == id)
            });
            if let Some((item, error)) = failure {
                if still_here
                    && app.pane_changes_allowed()
                    && let Some(source) = &item.source
                    && let Some(password_error) = error
                        .get_ref()
                        .and_then(|source| source.downcast_ref::<ArchivePasswordError>())
                {
                    app.edit_extraction(
                        source.clone(),
                        origin.extract_options.unwrap_or_default(),
                        Some(password_error),
                        window,
                        cx,
                    );
                    return;
                }
                let error = match item.target.as_ref().or(item.source.as_ref()) {
                    Some(path)
                        if error.kind() == io::ErrorKind::AlreadyExists
                            && kind != JobKind::RestoreTrash =>
                    {
                        tr!("task.an_item_already_exists", value = path.display())
                    }
                    Some(path) => tr!(
                        "operation.path_error",
                        path = path.display(),
                        error = crate::i18n::file_error(error)
                    ),
                    None => crate::i18n::file_error(error),
                };
                if owns_editor {
                    app.set_editor_error(Some(error), window, cx);
                    return;
                }
                let failure_count = 1 + failures.count();
                app.show_file_operation_notice(
                    tr!(
                        "task.failed_count",
                        failure_count = failure_count,
                        error = error
                    ),
                    true,
                    cx,
                );
            } else if owns_editor {
                app.close_file_name(window, cx);
            }
            if !still_here || (!changed && failure.is_none()) {
                return;
            }

            let browser = &mut app.pane_mut().browser;
            if changed && browser.selection_revision == origin.selection_revision {
                if let Some(deletion) = origin.deletion {
                    browser.pending_selection = Some(deletion);
                } else {
                    let paths = output_paths(outcome, origin.copy_directory.as_deref());
                    if !paths.is_empty() {
                        browser.pending_selection =
                            Some(PendingSelection::reveal(origin.selection_revision, paths));
                    }
                }
            }
            // 失败时也可能已发布部分项目，重新读取目录并定位成功的项目。
            let changes = failure.is_none().then(|| {
                outcome
                    .changed_items()
                    .flat_map(|item| item.source.iter().chain(&item.target))
                    .cloned()
                    .collect()
            });
            app.refresh_after_file_operation(changes, cx);
        });
    }

    fn refresh_job_views(
        &mut self,
        origin: &JobOrigin,
        outcome: &JobResult,
        cx: &mut Context<Self>,
    ) {
        // 离开的源目录也可能仍在缓存中，返回时不能先显示移动前的快照。
        self.recent_directories.invalidate_job(outcome);
        for index in 0..self.tab().panes.len() {
            let pane = &self.tab().panes[index];
            self.with_pane(pane.id, |this| {
                if origin.is_current(this) {
                    return;
                }

                let affected = match this.current_location() {
                    Some(Location::Directory { path }) => {
                        job_affects_directory(outcome, &path.0, this.recursive_search())
                    }
                    Some(Location::Recent | Location::Tag { .. }) => true,
                    Some(Location::Trash | Location::TrashFolder { .. }) => matches!(
                        outcome.kind,
                        JobKind::Trash
                            | JobKind::RestoreTrash
                            | JobKind::DeleteFromTrash
                            | JobKind::EmptyTrash
                            | JobKind::Undo
                            | JobKind::TransferFromTrash {
                                mode: TransferMode::Move
                            }
                    ),
                    None => false,
                };
                if affected {
                    this.refresh_directory(cx);
                }
            });
        }
    }
}

// 所有提交入口共用窗口内的互斥规则，撤销期间禁止新增任务。
fn can_submit(kind: JobKind, regular_running: bool, undo_running: bool) -> bool {
    !undo_running && (!regular_running || kind.is_archive())
}

fn stopped_early(kind: JobKind, control: &JobControl) -> bool {
    // 归档读完数据后仍可能取消发布；逐项任务则在提交后才计入完成数。
    control.is_cancelled()
        && (kind.is_archive() || control.progress().is_none_or(|(done, total)| done < total))
}

fn completion_notice(outcome: &JobResult, trash: TrashSummary, cancelled: bool) -> Option<String> {
    if outcome.items.iter().any(|item| item.result.is_err()) {
        // 取消归档以错误结束，其他失败由错误提示统一处理。
        return (cancelled && outcome.kind.is_archive())
            .then(|| tr!("task.operation_cancelled").into());
    }
    let count = outcome.changed_items().count();
    let skipped = match outcome.kind {
        JobKind::Transfer {
            mode: TransferMode::Copy,
        } => outcome.items.len() - count,
        JobKind::Trash => trash.skipped,
        _ => 0,
    };
    let mut message = completion_message(outcome.kind, count, trash.permanently_deleted);
    if skipped > 0 {
        message = Some(message.map_or_else(
            || tr!("task.skipped", skipped = skipped),
            |text| tr!("task.partial_skip", text = text, skipped = skipped),
        ));
    }
    if cancelled {
        return Some(message.map_or_else(
            || tr!("task.operation_cancelled").into(),
            |text| tr!("task.partial_cancel", text = text),
        ));
    }
    message
}

fn completion_message(kind: JobKind, count: usize, permanently_deleted: usize) -> Option<String> {
    if count == 0 {
        return None;
    }
    Some(match kind {
        JobKind::LocalEdit => tr!("task.file_operation_complete").into(),
        JobKind::Create => tr!("task.item_created").into(),
        JobKind::Rename => tr!("task.renamed").into(),
        JobKind::Transfer {
            mode: TransferMode::Copy,
        }
        | JobKind::TransferFromTrash {
            mode: TransferMode::Copy,
        } => tr!("task.copied", count = count),
        JobKind::Transfer {
            mode: TransferMode::Move,
        }
        | JobKind::TransferFromTrash {
            mode: TransferMode::Move,
        } => tr!("task.moved", count = count),
        JobKind::ExtractArchive => tr!("task.extracted").into(),
        JobKind::Compress => tr!("task.compressed").into(),
        JobKind::Trash if permanently_deleted == 0 => tr!("task.moved_to_trash", count = count),
        JobKind::Trash if permanently_deleted < count => tr!(
            "task.trash_and_delete",
            value = count - permanently_deleted,
            permanently_deleted = permanently_deleted
        ),
        JobKind::RestoreTrash => tr!("task.restored", count = count),
        JobKind::Trash
        | JobKind::DeletePermanently
        | JobKind::DeleteFromTrash
        | JobKind::EmptyTrash => tr!("task.permanently_deleted", count = count),
        JobKind::Undo => tr!("task.file_operation_undone").into(),
    })
}

#[cfg(test)]
mod tests {
    use std::io;
    use std::path::{Path, PathBuf};

    use super::{
        FileJobs, JobControl, JobKind, JobResult, TrashSummary, completion_notice, output_paths,
        stopped_early,
    };
    use daemon::files::TransferMode;
    use daemon::job::ItemResult;

    fn transfer_result(mode: TransferMode, items: Vec<ItemResult>) -> JobResult {
        JobResult {
            kind: JobKind::Transfer { mode },
            items,
            undo: Vec::new(),
        }
    }

    fn item(source: &str, target: Option<&str>) -> ItemResult {
        ItemResult {
            source: Some(source.into()),
            target: target.map(PathBuf::from),
            result: Ok(()),
        }
    }

    #[test]
    fn merged_children_select_one_folder_and_keep_both_selects_the_actual_name() {
        let outcome = transfer_result(
            TransferMode::Copy,
            vec![
                item("/src/f/a", Some("/dest/f/a")),
                item("/src/f/b/c", Some("/dest/f/b/c")),
                item("/src/a", Some("/dest/a（副本）")),
                item("/src/b", None),
            ],
        );
        assert_eq!(
            output_paths(&outcome, Some(Path::new("/dest"))),
            ["/dest/f".into(), "/dest/a（副本）".into()].into()
        );
        assert_eq!(
            completion_notice(&outcome, TrashSummary::default(), false).as_deref(),
            Some("Copied: 3, skipped: 1")
        );
    }

    #[test]
    fn failed_skipped_and_unchanged_targets_cannot_be_selected_or_replace_undo() {
        let mut failed = item("/src/failed", Some("/dest/failed"));
        failed.result = Err(io::ErrorKind::AlreadyExists.into());
        let mut outcome = transfer_result(
            TransferMode::Move,
            vec![
                failed,
                item("/dest/same", Some("/dest/same")),
                item("/src/skipped", None),
            ],
        );
        let mut jobs = FileJobs::default();
        jobs.remember_undo(&mut outcome);
        assert!(jobs.undo.is_empty());
        assert!(output_paths(&outcome, None).is_empty());
        outcome.items.push(item("/src/ok", Some("/dest/ok")));
        assert_eq!(output_paths(&outcome, None), ["/dest/ok".into()].into());
        assert!(completion_notice(&outcome, TrashSummary::default(), false).is_none());
    }

    #[test]
    fn ordinary_jobs_cannot_overlap_and_undo_blocks_archives() {
        for kind in [
            JobKind::LocalEdit,
            JobKind::Transfer {
                mode: TransferMode::Copy,
            },
            JobKind::Transfer {
                mode: TransferMode::Move,
            },
            JobKind::Undo,
        ] {
            assert!(super::can_submit(kind, false, false));
            assert!(!super::can_submit(kind, true, false));
            assert!(!super::can_submit(kind, false, true));
        }
        assert!(super::can_submit(JobKind::Compress, true, false));
        assert!(!super::can_submit(JobKind::Compress, false, true));
    }
    #[test]
    fn late_cancel_does_not_discard_a_completed_item_or_claim_the_trash_is_empty() {
        let control = JobControl::default();
        control.set_total(2);
        control.set_completed(1);
        control.cancel();
        assert!(stopped_early(JobKind::EmptyTrash, &control));
        control.set_completed(2);
        assert!(!stopped_early(JobKind::EmptyTrash, &control));
        assert!(stopped_early(JobKind::ExtractArchive, &control));
        let outcome = JobResult {
            kind: JobKind::EmptyTrash,
            items: vec![item("/trash/first", None)],
            undo: Vec::new(),
        };
        assert_eq!(
            completion_notice(&outcome, TrashSummary::default(), true).as_deref(),
            Some("Permanently deleted: 1, remaining operations cancelled")
        );
    }

    #[test]
    fn trash_notice_distinguishes_skipped_permanent_and_recoverable_items() {
        let outcome = JobResult {
            kind: JobKind::Trash,
            items: vec![item("/a", None), item("/b", None)],
            undo: Vec::new(),
        };
        let summary = TrashSummary {
            permanently_deleted: 1,
            skipped: 2,
        };
        assert_eq!(
            completion_notice(&outcome, summary, false).as_deref(),
            Some("Moved to Trash: 1, permanently deleted: 1, skipped: 2")
        );
    }

    #[test]
    fn completion_notice_matches_effective_operations() {
        let mut outcome = JobResult {
            kind: JobKind::Trash,
            items: vec![ItemResult {
                source: Some("/file".into()),
                target: None,
                result: Ok(()),
            }],
            undo: Vec::new(),
        };
        assert_eq!(
            completion_notice(&outcome, TrashSummary::default(), false).as_deref(),
            Some("Moved to Trash: 1")
        );
        assert_eq!(
            completion_notice(
                &outcome,
                TrashSummary {
                    permanently_deleted: 1,
                    skipped: 0
                },
                false
            )
            .as_deref(),
            Some("Permanently deleted: 1")
        );
        outcome.items[0].result = Err(io::ErrorKind::PermissionDenied.into());
        assert!(completion_notice(&outcome, TrashSummary::default(), false).is_none());
        outcome.items[0].result = Ok(());
        outcome.kind = JobKind::Transfer {
            mode: TransferMode::Copy,
        };
        assert_eq!(
            completion_notice(&outcome, TrashSummary::default(), false).as_deref(),
            Some("Skipped: 1")
        );
    }
}
