//! 文件任务和逐项执行结果。

use crate::files::FileError;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};

use crate::files;
use crate::files::{CreateKind, TransferAction, TransferMode, TransferProgress};
use sys::trash::Trash;
use vfs::FileIdentity;
use zeroize::Zeroizing;

pub mod batch;
mod copy_conflict;
mod trash;
mod undo;
pub use copy_conflict::{CopyConflict, CopyDecision, CopyResponse, copy_with_conflicts};
pub use trash::{PermanentDeleteTarget, TrashFailure, TrashItem};
use trash::{TRASH_JOBS, delete_local_item};
pub use undo::{TrashUndoBatch, UndoStep};

/// 可交给后台工作线程执行的文件操作。
pub enum FileJob {
    LocalEdit {
        path: PathBuf,
        edit: files::LocalEdit,
    },
    Fill {
        sources: Arc<[(PathBuf, FileIdentity)]>,
        directory: PathBuf,
        destination: FileIdentity,
    },
    Create {
        path: PathBuf,
        kind: CreateKind,
    },
    BatchRename(batch::RenamePlan),
    Rename {
        source: PathBuf,
        target: PathBuf,
    },
    Transfer {
        sources: Arc<[PathBuf]>,
        directory: PathBuf,
        mode: TransferMode,
        duplicate_on_same_directory_paste: bool,
    },
    ExtractArchive {
        source: PathBuf,
        options: archive::ExtractOptions,
        password: Option<Zeroizing<String>>,
    },
    Compress {
        sources: Vec<PathBuf>,
        name: OsString,
        format: archive::CompressionFormat,
        password: Option<Zeroizing<String>>,
    },
    Trash(Vec<PathBuf>),
    DeletePermanently(Vec<PermanentDeleteTarget>),
    TransferFromTrash {
        sources: Arc<[TrashItem]>,
        directory: PathBuf,
        mode: TransferMode,
    },
    RestoreTrash(Vec<TrashItem>),
    DeleteFromTrash(Vec<TrashItem>),
    EmptyTrash(Vec<TrashItem>),
    Undo(Vec<UndoStep>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// 供界面显示进度和处理完成结果的任务类别。
pub enum JobKind {
    LocalEdit,
    Create,
    Rename,
    Transfer { mode: TransferMode },
    ExtractArchive,
    Compress,
    Trash,
    DeletePermanently,
    TransferFromTrash { mode: TransferMode },
    RestoreTrash,
    DeleteFromTrash,
    EmptyTrash,
    Undo,
}

impl JobKind {
    #[must_use]
    pub fn can_cancel(self) -> bool {
        self.is_archive()
            || matches!(
                self,
                Self::Transfer { .. }
                    | Self::TransferFromTrash { .. }
                    | Self::Trash
                    | Self::DeletePermanently
                    | Self::RestoreTrash
                    | Self::DeleteFromTrash
                    | Self::EmptyTrash
                    | Self::Undo
            )
    }

    #[must_use]
    pub fn is_archive(self) -> bool {
        matches!(self, Self::ExtractArchive | Self::Compress)
    }
}

/// 单个项目的路径及执行结果。批量任务允许部分成功。
pub struct ItemResult {
    pub source: Option<PathBuf>,
    pub target: Option<PathBuf>,
    pub result: io::Result<()>,
}

/// 文件任务的逐项结果，按输入顺序排列。
pub struct JobResult {
    pub kind: JobKind,
    pub items: Vec<ItemResult>,
    /// 成功项目的撤销记录，撤销任务则返回可重试的剩余项目。
    pub undo: Vec<UndoStep>,
}

impl JobResult {
    /// 仅包含实际完成的更改，排除失败、跳过、原地移动和同名重命名。
    pub fn changed_items(&self) -> impl Iterator<Item = &ItemResult> {
        self.items.iter().filter(|item| {
            item.result.is_ok()
                && match self.kind {
                    JobKind::Rename
                    | JobKind::Transfer { .. }
                    | JobKind::TransferFromTrash { .. } => {
                        item.target.is_some() && item.target != item.source
                    }
                    _ => true,
                }
        })
    }
}

impl FileJob {
    /// 执行前可读取此类别以显示进度。
    #[must_use]
    pub fn kind(&self) -> JobKind {
        match self {
            Self::LocalEdit { .. } => JobKind::LocalEdit,
            Self::Fill { .. } => JobKind::Transfer {
                mode: TransferMode::Copy,
            },
            Self::Create { .. } => JobKind::Create,
            Self::Rename { .. } | Self::BatchRename(_) => JobKind::Rename,
            Self::Transfer { mode, .. } => JobKind::Transfer { mode: *mode },
            Self::ExtractArchive { .. } => JobKind::ExtractArchive,
            Self::Compress { .. } => JobKind::Compress,
            Self::Trash(_) => JobKind::Trash,
            Self::DeletePermanently(_) => JobKind::DeletePermanently,
            Self::TransferFromTrash { mode, .. } => JobKind::TransferFromTrash { mode: *mode },
            Self::RestoreTrash(_) => JobKind::RestoreTrash,
            Self::DeleteFromTrash(_) => JobKind::DeleteFromTrash,
            Self::EmptyTrash(_) => JobKind::EmptyTrash,
            Self::Undo(_) => JobKind::Undo,
        }
    }

    /// 同步执行任务，并继续处理部分失败的批量任务。
    #[must_use = "应检查逐项结果，文件任务可能部分失败"]
    pub fn run(self) -> JobResult {
        self.run_with_control(&archive::JobControl::default())
    }

    /// 执行任务，支持的操作在读写检查点响应取消。
    #[must_use = "应检查逐项结果，文件任务可能部分失败"]
    pub fn run_with_control(self, control: &archive::JobControl) -> JobResult {
        let kind = self.kind();
        let _trash_guard = matches!(
            kind,
            JobKind::Trash
                | JobKind::RestoreTrash
                | JobKind::DeleteFromTrash
                | JobKind::EmptyTrash
                | JobKind::TransferFromTrash { .. }
                | JobKind::Undo
        )
        .then(|| TRASH_JOBS.lock().unwrap_or_else(PoisonError::into_inner));
        let mut undo = Vec::new();
        let items = match self {
            Self::LocalEdit { path, edit } => {
                let target = edit.target(&path);
                let result = edit.apply(&path);
                vec![ItemResult {
                    source: Some(path),
                    target: Some(target),
                    result,
                }]
            }
            Self::Fill {
                sources,
                directory,
                destination,
            } => {
                #[cfg(target_os = "linux")]
                if let Err(error) =
                    control.estimating(|| check_fill_space(&sources, &directory, control))
                {
                    return JobResult {
                        kind,
                        undo,
                        items: vec![ItemResult {
                            source: None,
                            target: Some(directory),
                            result: Err(error),
                        }],
                    };
                }
                transfer_items(&sources, control, |(source, identity), progress| {
                    let mut fingerprint = None;
                    let result = files::transfer_with_progress(
                        source,
                        &directory,
                        source.file_name().unwrap_or_default(),
                        TransferAction::Fill(*identity, destination),
                        progress,
                        |staged| {
                            fingerprint = undo::fingerprint_with_cancel(staged, true, || {
                                control.is_cancelled()
                            })
                            .ok();
                        },
                    );
                    let mut target = None;
                    let result = result.map(|published| {
                        if let Some(path) = &published {
                            undo.extend(UndoStep::copy(path, fingerprint));
                        }
                        target = published;
                    });
                    ItemResult {
                        source: Some(source.clone()),
                        target,
                        result,
                    }
                })
            }
            Self::Create { path, kind } => vec![ItemResult {
                result: files::create(&path, kind),
                source: None,
                target: Some(path),
            }],
            Self::Rename { source, target } => vec![batch::rename_item(source, target, &mut undo)],
            Self::BatchRename(plan) => plan.run(&mut undo),
            Self::Transfer {
                sources,
                directory,
                mode: TransferMode::Copy,
                duplicate_on_same_directory_paste,
            } => {
                return copy_conflict::copy_batch(
                    &sources,
                    &directory,
                    duplicate_on_same_directory_paste,
                    control,
                    None,
                );
            }
            Self::Transfer {
                sources,
                directory,
                mode: TransferMode::Move,
                ..
            } => transfer_items(&sources, control, |source, progress| {
                let original = undo::destination(source).ok();
                let mut fingerprint = None;
                let result = source
                    .file_name()
                    .ok_or(io::ErrorKind::InvalidInput.into())
                    .and_then(|name| {
                        files::transfer_with_progress(
                            source,
                            &directory,
                            name,
                            TransferAction::Move,
                            progress,
                            |staged| {
                                fingerprint = undo::fingerprint_with_cancel(staged, false, || {
                                    control.is_cancelled()
                                })
                                .ok();
                            },
                        )
                    });
                let (result, target) = match result {
                    Ok(target) => {
                        if let (Some(original), Some(path)) = (original, &target) {
                            undo.extend(UndoStep::moved(original, path, fingerprint));
                        }
                        (Ok(()), target)
                    }
                    Err(error) => (
                        Err(error),
                        source.file_name().map(|name| directory.join(name)),
                    ),
                };
                ItemResult {
                    result,
                    source: Some(source.clone()),
                    target,
                }
            }),
            Self::ExtractArchive {
                source,
                options,
                password,
            } => {
                let (target, result) = match archive::extract_to(
                    &source,
                    &options,
                    password.as_ref().map(|value| value.as_str()),
                    control,
                ) {
                    Ok(target) => (Some(target), Ok(())),
                    Err(error) => (None, Err(error)),
                };
                vec![ItemResult {
                    source: Some(source),
                    target,
                    result,
                }]
            }
            Self::Compress {
                sources,
                name,
                format,
                password,
            } => match archive::compress_controlled(
                &sources,
                &name,
                format,
                password.as_ref().map(|value| value.as_str()),
                control,
            ) {
                Ok(target) => vec![ItemResult {
                    source: None,
                    target: Some(target),
                    result: Ok(()),
                }],
                Err(error) => vec![ItemResult {
                    source: sources.into_iter().next(),
                    target: None,
                    result: Err(error),
                }],
            },
            Self::Trash(paths) => {
                let mut batch = TrashUndoBatch::default();
                let items = run_item_batch(paths, control, |path| ItemResult {
                    result: batch.put(&path, control),
                    source: Some(path),
                    target: None,
                });
                undo = batch.finish();
                items
            }
            Self::DeletePermanently(targets) => run_item_batch(targets, control, |target| {
                delete_local_item(target.path, target.identity)
            }),
            Self::TransferFromTrash {
                sources,
                directory,
                mode,
            } => {
                let trash = Trash::open().and_then(|trash| Ok((trash, directory.canonicalize()?)));
                transfer_items(&sources, control, |source, progress| {
                    let mut fingerprint = None;
                    let (target, result) = match &trash {
                        Ok((trash, resolved)) => {
                            transfer_from_trash(trash, source, resolved, mode, progress, |staged| {
                                fingerprint = undo::fingerprint_with_cancel(staged, true, || {
                                    control.is_cancelled()
                                })
                                .ok();
                            })
                        }
                        Err(error) => (None, Err(io::Error::new(error.kind(), error.to_string()))),
                    };
                    if mode == TransferMode::Copy
                        && result.is_ok()
                        && let Some(target) = &target
                    {
                        undo.extend(UndoStep::copy(target, fingerprint));
                    }
                    // 文件系统校验使用解析后的目录，界面仍按用户打开的路径匹配条目。
                    let target = target.map(|path| match path.file_name() {
                        Some(name) => directory.join(name),
                        None => path,
                    });
                    ItemResult {
                        source: Some(source.path.clone()),
                        target,
                        result,
                    }
                })
            }
            Self::RestoreTrash(items) => run_trash_job(items, control, |trash, item| {
                let original = item.original_path.as_deref().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, FileError::InvalidTrashPath)
                })?;
                trash.restore_expected(&item.path, original).map(Some)
            }),
            Self::DeleteFromTrash(items) | Self::EmptyTrash(items) => {
                run_trash_job(items, control, |trash, item| {
                    trash.remove(&item.path).map(|()| None)
                })
            }
            Self::Undo(steps) => {
                let (items, remaining) = undo::run(steps, control);
                undo = remaining;
                items
            }
        };
        JobResult { kind, items, undo }
    }
}

// 补齐只估算预览中的普通文件，避免同名目录替换后触发递归扫描。
#[cfg(target_os = "linux")]
fn check_fill_space(
    sources: &[(PathBuf, FileIdentity)],
    directory: &Path,
    control: &archive::JobControl,
) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt as _;
    let mut required = 0_u64;
    for (path, expected) in sources {
        if control.is_cancelled() {
            return Ok(());
        }
        if let Ok(meta) = path.symlink_metadata()
            && meta.is_file()
            && FileIdentity::from_metadata(&meta)? == *expected
            && let Some(name) = path.file_name()
            && directory
                .join(name)
                .symlink_metadata()
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
        {
            required = required.saturating_add(meta.blocks().saturating_mul(512));
        }
    }
    vfs::check_space(directory, required)
}

fn transfer_items<T>(
    sources: &[T],
    control: &archive::JobControl,
    mut transfer: impl FnMut(&T, TransferProgress<'_>) -> ItemResult,
) -> Vec<ItemResult> {
    TransferProgress::prepare(control, sources.len());
    let mut items = Vec::with_capacity(sources.len());
    for (index, source) in sources.iter().enumerate() {
        if control.is_cancelled() {
            break;
        }
        let progress = TransferProgress::new(control, index);
        let result = transfer(source, progress);
        if control.is_cancelled()
            && result
                .result
                .as_ref()
                .is_err_and(|error| error.kind() == io::ErrorKind::Interrupted)
        {
            break;
        }
        progress.finish();
        items.push(result);
    }
    items
}

fn transfer_from_trash(
    trash: &Trash,
    source: &TrashItem,
    directory: &Path,
    mode: TransferMode,
    progress: TransferProgress<'_>,
    mut before_publish: impl FnMut(&Path),
) -> (Option<PathBuf>, io::Result<()>) {
    let mut transfer = || -> io::Result<_> {
        let top_level = trash.validate_export(&source.path, directory)?;
        source.validate()?;
        let target = files::transfer_with_progress(
            &source.path,
            directory,
            source.name(),
            TransferAction::new(mode, false),
            progress,
            |path| {
                if mode == TransferMode::Copy {
                    before_publish(path);
                }
            },
        )?;
        let result = if target.is_some() && top_level && mode == TransferMode::Move {
            trash.finish_export(&source.path).map_err(|error| {
                io::Error::other(format!("项目已移出，无法清理回收站记录：{error}"))
            })
        } else {
            Ok(())
        };
        Ok((target, result))
    };
    match transfer() {
        Ok(outcome) => outcome,
        Err(error) => {
            let error = if error.kind() == io::ErrorKind::AlreadyExists {
                io::Error::new(
                    error.kind(),
                    format!(
                        "目标已存在同名项目：{}",
                        directory.join(source.name()).display()
                    ),
                )
            } else {
                error
            };
            (None, Err(error))
        }
    }
}

fn run_trash_job(
    items: Vec<TrashItem>,
    control: &archive::JobControl,
    operation: impl Fn(&Trash, &TrashItem) -> io::Result<Option<PathBuf>>,
) -> Vec<ItemResult> {
    let trash = match Trash::open() {
        Ok(trash) => trash,
        Err(error) => {
            return vec![ItemResult {
                source: None,
                target: None,
                result: Err(error),
            }];
        }
    };
    run_item_batch(items, control, |item| {
        let (target, result) = match item.validate().and_then(|()| operation(&trash, &item)) {
            Ok(target) => (target, Ok(())),
            Err(error) => (None, Err(error)),
        };
        ItemResult {
            source: Some(item.path),
            target,
            result,
        }
    })
}

/// 删除和还原只在项目之间响应取消，已完成的操作始终保留结果。
fn run_item_batch<T>(
    items: Vec<T>,
    control: &archive::JobControl,
    mut operation: impl FnMut(T) -> ItemResult,
) -> Vec<ItemResult> {
    control.set_total(items.len() as u64);
    let mut results = Vec::with_capacity(items.len());
    for item in items {
        if control.is_cancelled() {
            break;
        }
        let result = operation(item);
        if control.is_cancelled()
            && result
                .result
                .as_ref()
                .is_err_and(|e| e.kind() == io::ErrorKind::Interrupted)
        {
            break;
        }
        results.push(result);
        control.set_completed(results.len() as u64);
    }
    results
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
