//! 将同步文件任务交给后台执行，复制冲突通过通道在窗口中确认。

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use archive::{ArchivePasswordError, JobControl};
use daemon::files::TransferMode;
use daemon::job::{
    CopyDecision, CopyResponse, FileJob, ItemResult, JobKind, JobResult, copy_with_conflicts,
};
use gpui_kit::{AsyncWindowContext, WeakEntity};

use super::{App, PendingCopyConflict};
use crate::app::trash::{TrashSummary, run_trash_with_prompt};

pub(super) async fn run_job(
    job: FileJob,
    job_id: u64,
    control: Arc<JobControl>,
    owner: &WeakEntity<App>,
    cx: &mut AsyncWindowContext,
) -> (JobResult, TrashSummary) {
    let kind = job.kind();
    tracing::debug!(job_id, ?kind, "开始文件任务");
    let started = Instant::now();
    let (outcome, trash) = match job {
        FileJob::Trash(paths) => run_trash_with_prompt(paths, &control, owner, cx).await,
        FileJob::Transfer {
            sources,
            directory,
            mode: TransferMode::Copy,
            duplicate_on_same_directory_paste,
        } => {
            let result = run_copy_job(
                sources,
                directory,
                duplicate_on_same_directory_paste,
                job_id,
                control.clone(),
                owner,
                cx,
            )
            .await;
            (result, TrashSummary::default())
        }
        job => {
            let worker_control = control.clone();
            let result = cx
                .background_executor()
                .spawn(async move { job.run_with_control(&worker_control) })
                .await;
            (result, TrashSummary::default())
        }
    };
    let mut errors = outcome
        .items
        .iter()
        .filter_map(|item| item.result.as_ref().err())
        .filter(|error| {
            !control.is_cancelled()
                && error
                    .get_ref()
                    .and_then(|source| source.downcast_ref::<ArchivePasswordError>())
                    .is_none()
        });
    if let Some(error) = errors.next() {
        let failures = 1 + errors.count();
        tracing::warn!(job_id, ?kind, failures, %error, "文件任务存在失败项");
    }
    tracing::debug!(
        job_id,
        ?kind,
        items = outcome.items.len(),
        elapsed_ms = started.elapsed().as_secs_f64() * 1_000.0,
        "结束文件任务"
    );
    (outcome, trash)
}

async fn run_copy_job(
    sources: Arc<[PathBuf]>,
    directory: PathBuf,
    duplicate: bool,
    job_id: u64,
    control: Arc<JobControl>,
    owner: &WeakEntity<App>,
    cx: &mut AsyncWindowContext,
) -> JobResult {
    let failed = |error| JobResult {
        kind: JobKind::Transfer {
            mode: TransferMode::Copy,
        },
        items: vec![ItemResult {
            source: None,
            target: None,
            result: Err(error),
        }],
        undo: Vec::new(),
    };
    let (requests, conflicts) = async_channel::bounded(1);
    let (done, result) = async_channel::bounded(1);
    // 等待用户选择时不占用后台线程池，其他任务仍可运行。
    if let Err(error) = std::thread::Builder::new()
        .name("ktfm-copy".into())
        .spawn(move || {
            let outcome =
                copy_with_conflicts(&sources, &directory, duplicate, &control, |conflict| {
                    let (reply, response) = async_channel::bounded(1);
                    if requests.send_blocking((conflict, reply)).is_ok()
                        && let Ok(choice) = response.recv_blocking()
                    {
                        return choice;
                    }
                    CopyResponse {
                        decision: CopyDecision::Cancel,
                        apply_to_all: false,
                    }
                });
            let _ = done.try_send(outcome);
        })
    {
        return failed(error);
    }
    while let Ok((conflict, reply)) = conflicts.recv().await {
        if owner
            .update_in(cx, |app, window, cx| {
                if let Some(task) = app.file_jobs.iter_mut().find(|task| task.id == job_id)
                    && !task.control.is_cancelled()
                {
                    let focus = cx.focus_handle();
                    let previous_focus = window.focused(cx);
                    window.focus(&focus, cx);
                    task.copy_conflict = Some(PendingCopyConflict {
                        conflict,
                        reply,
                        focus,
                        previous_focus,
                        apply_to_all: false,
                    });
                    cx.notify();
                }
            })
            .is_err()
        {
            break;
        }
    }
    drop(conflicts);
    result.recv().await.unwrap_or_else(|_| {
        failed(io::Error::other(tr!(
            "task.copy_worker_exited_unexpectedly"
        )))
    })
}
