//! 文件任务和逐项执行结果。

use crate::files::FileError;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use crate::files;
use crate::files::{CreateKind, TransferAction, TransferMode, TransferProgress};
use sys::trash::Trash;
use vfs::{Entry, EntryKind, EntryOrigin, FileIdentity};
use zeroize::Zeroizing;

pub mod batch;
mod copy_conflict;
mod undo;
pub use copy_conflict::{CopyConflict, CopyDecision, CopyResponse, copy_with_conflicts};
pub use undo::{TrashUndoBatch, UndoStep};

// 回收站的载荷和元数据分开保存，避免本进程的并发任务操作同一个条目。
static TRASH_JOBS: Mutex<()> = Mutex::new(());

/// 从界面快照保留回收站项目的身份与原位置，避免操作等待期间被替换的项目。
#[derive(Clone)]
pub struct TrashItem {
    pub path: PathBuf,
    pub original_path: Option<PathBuf>,
    pub identity: Option<FileIdentity>,
}

impl TrashItem {
    #[must_use]
    pub fn from_entry(entry: &Entry) -> Option<Self> {
        let EntryOrigin::Trash {
            identity,
            original_path,
            ..
        } = &entry.origin
        else {
            return None;
        };
        (entry.kind != EntryKind::Missing).then(|| Self {
            path: entry.path.clone(),
            original_path: original_path.clone(),
            identity: *identity,
        })
    }

    #[must_use]
    pub fn name(&self) -> &OsStr {
        self.original_path
            .as_deref()
            .and_then(Path::file_name)
            .or_else(|| self.path.file_name())
            .unwrap_or(self.path.as_os_str())
    }

    fn validate(&self) -> io::Result<()> {
        if Some(FileIdentity::read(&self.path)?) != self.identity {
            return Err(io::Error::other(FileError::TrashChanged));
        }
        Ok(())
    }
}

/// 放入回收站失败的项目，保存操作前的身份以便确认后删除。
pub struct TrashFailure {
    pub path: PathBuf,
    pub error: io::Error,
    identity: Option<FileIdentity>,
}

impl TrashFailure {
    /// 尝试移到回收站，失败时保留原始错误和项目身份。
    pub fn attempt(
        path: PathBuf,
        batch: &mut TrashUndoBatch,
        control: &archive::JobControl,
    ) -> Result<PathBuf, Self> {
        let _guard = TRASH_JOBS.lock().unwrap_or_else(PoisonError::into_inner);
        let identity = FileIdentity::read(&path).ok();
        match batch.put(&path, control) {
            Ok(()) => Ok(path),
            Err(error) => Err(Self {
                path,
                error,
                identity,
            }),
        }
    }

    /// 只在用户确认后执行，拒绝删除等待确认期间被替换的项目。
    pub fn delete(self, control: &archive::JobControl) -> Option<ItemResult> {
        let _guard = TRASH_JOBS.lock().unwrap_or_else(PoisonError::into_inner);
        (!control.is_cancelled()).then(|| delete_local_item(self.path, self.identity))
    }
}

/// 等待确认期间保留路径和项目身份，防止删除同路径的替换项目。
pub struct PermanentDeleteTarget {
    pub path: PathBuf,
    identity: Option<FileIdentity>,
}

impl PermanentDeleteTarget {
    #[must_use]
    pub fn capture(path: PathBuf) -> Self {
        let identity = FileIdentity::read(&path).ok();
        Self { path, identity }
    }
}

fn delete_local_item(path: PathBuf, expected: Option<FileIdentity>) -> ItemResult {
    let result = FileIdentity::read(&path).and_then(|identity| {
        if Some(identity) != expected {
            return Err(io::Error::other(FileError::DeleteChanged));
        }
        sys::trash::delete_permanently(&path)
    });
    ItemResult {
        source: Some(path),
        target: None,
        result,
    }
}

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
mod tests {
    use std::process::Command;

    use super::*;

    #[test]
    fn fill_rechecks_sources_and_destination_and_never_overwrites() -> io::Result<()> {
        use std::fs;
        let root = tempfile::tempdir()?;
        let directory = root.path().join("out");
        fs::create_dir(&directory)?;
        let destination = FileIdentity::read(&directory)?;
        let mut sources = Vec::new();
        for name in ["changed", "already", "ok"] {
            let path = root.path().join(name);
            fs::write(&path, "source")?;
            let id = FileIdentity::read(&path)?;
            sources.push((path, id));
        }
        let job = || FileJob::Fill {
            sources: sources.clone().into(),
            directory: directory.clone(),
            destination,
        };
        fs::remove_file(&sources[0].0)?;
        fs::create_dir(&sources[0].0)?;
        fs::write(sources[0].0.join("child"), "child")?;
        fs::write(directory.join("already"), "existing")?;
        let outcome = job().run();
        assert_eq!(outcome.items.len(), 3);
        assert!(outcome.items[0].result.is_err());
        assert_eq!(
            outcome.items[1].result.as_ref().unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(outcome.changed_items().count(), 1);
        assert_eq!(outcome.undo.len(), 1);
        assert!(!directory.join("changed").exists());
        assert_eq!(fs::read_to_string(directory.join("already"))?, "existing");
        assert_eq!(fs::read_to_string(directory.join("ok"))?, "source");
        fs::rename(&directory, root.path().join("old"))?;
        fs::create_dir(&directory)?;
        let replaced = job().run();
        assert!(replaced.items.iter().all(|i| i.result.is_err()));
        assert_eq!(fs::read_dir(directory)?.count(), 0);
        Ok(())
    }
    #[test]
    fn cancelling_a_move_stops_before_the_next_item_and_records_completed_items() {
        let control = archive::JobControl::default();
        let entries = ["first", "second"];
        let items = transfer_items(&entries, &control, |source, _| {
            control.cancel();
            ItemResult {
                source: Some(PathBuf::from(source)),
                target: None,
                result: Ok(()),
            }
        });
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].source.as_deref(), Some(Path::new("first")));
        assert_eq!(control.progress(), Some((1_000, 2_000)));
    }

    #[test]
    fn item_batch_records_current_result_and_stops_before_next_item() {
        let control = archive::JobControl::default();
        let results = run_item_batch(vec!["first", "second"], &control, |path| {
            control.cancel();
            ItemResult {
                source: Some(path.into()),
                target: None,
                result: Ok(()),
            }
        });
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].source.as_deref(), Some(Path::new("first")));
        assert_eq!(control.progress(), Some((1, 2)));
    }

    #[test]
    fn cancelled_fallback_does_not_delete_the_confirmed_file() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("keep");
        std::fs::write(&path, "保留")?;
        let failure = TrashFailure {
            path: path.clone(),
            error: io::ErrorKind::Unsupported.into(),
            identity: Some(FileIdentity::read(&path)?),
        };
        let control = archive::JobControl::default();
        control.cancel();
        assert!(failure.delete(&control).is_none());
        assert_eq!(std::fs::read_to_string(path)?, "保留");
        Ok(())
    }

    #[test]
    fn trash_failure_can_delete_a_directory_without_following_links() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let folder = root.path().join("failed");
        let outside = root.path().join("keep");
        std::fs::create_dir(&folder)?;
        std::fs::write(&outside, "保留")?;
        std::fs::write(folder.join("child"), "删除")?;
        std::os::unix::fs::symlink(&outside, folder.join("link"))?;
        let attempt = TrashFailure {
            identity: Some(FileIdentity::read(&folder)?),
            path: folder.clone(),
            error: io::ErrorKind::Unsupported.into(),
        };
        attempt
            .delete(&archive::JobControl::default())
            .unwrap()
            .result?;
        assert!(!folder.exists());
        assert_eq!(std::fs::read_to_string(outside)?, "保留");
        Ok(())
    }

    #[test]
    fn trash_failure_cannot_delete_a_replacement_created_while_waiting() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("failed");
        std::fs::write(&path, "原文件")?;
        let attempt = TrashFailure {
            identity: Some(FileIdentity::read(&path)?),
            path: path.clone(),
            error: io::ErrorKind::Unsupported.into(),
        };
        std::fs::rename(&path, root.path().join("original"))?;
        std::fs::write(&path, "替换文件")?;
        assert!(
            attempt
                .delete(&archive::JobControl::default())
                .unwrap()
                .result
                .is_err()
        );
        assert_eq!(std::fs::read_to_string(path)?, "替换文件");
        Ok(())
    }

    #[test]
    fn permanent_delete_removes_only_targets_still_matching_the_confirmation() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let unchanged = root.path().join("unchanged");
        let replaced = root.path().join("replaced");
        std::fs::write(&unchanged, "删除")?;
        std::fs::write(&replaced, "原文件")?;
        let targets = vec![
            PermanentDeleteTarget::capture(unchanged.clone()),
            PermanentDeleteTarget::capture(replaced.clone()),
        ];
        std::fs::rename(&replaced, root.path().join("original"))?;
        std::fs::write(&replaced, "替换文件")?;

        let result = FileJob::DeletePermanently(targets).run();
        assert_eq!(result.kind, JobKind::DeletePermanently);
        assert!(result.items[0].result.is_ok());
        assert!(result.items[1].result.is_err());
        assert!(!unchanged.exists());
        assert_eq!(std::fs::read_to_string(replaced)?, "替换文件");
        Ok(())
    }

    #[test]
    fn trash_transfer_keeps_metadata_until_a_move_succeeds() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let output = Command::new(std::env::current_exe()?)
            .args(["--exact", "job::tests::trash_transfer_fixture"])
            .env("XDG_DATA_HOME", root.path())
            .env("KTFM_TRASH_TRANSFER_FIXTURE", root.path())
            .output()?;
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
        Ok(())
    }

    #[test]
    fn trash_transfer_fixture() -> io::Result<()> {
        use std::fs;

        let Some(root) = std::env::var_os("KTFM_TRASH_TRANSFER_FIXTURE").map(PathBuf::from) else {
            return Ok(());
        };
        let files = root.join("Trash/files");
        let info = root.join("Trash/info");
        let directory = root.join("destination");
        for path in [&files, &info, &directory] {
            fs::create_dir_all(path)?;
        }
        let first = files.join("stored-first");
        let second = files.join("stored-folder");
        let child = second.join("child.txt");
        fs::write(&first, "first")?;
        fs::create_dir(&second)?;
        fs::write(&child, "child")?;
        let first_info = info.join("stored-first.trashinfo");
        let second_info = info.join("stored-folder.trashinfo");
        fs::write(&first_info, "[Trash Info]\nPath=first.txt\n")?;
        fs::write(&second_info, "[Trash Info]\nPath=folder\n")?;
        let source = |path: &Path, name: &str| -> io::Result<TrashItem> {
            Ok(TrashItem {
                path: path.to_owned(),
                original_path: Some(root.join(name)),
                identity: Some(FileIdentity::read(path)?),
            })
        };
        let first_source = source(&first, "first.txt")?;
        let run = |sources: Vec<TrashItem>, mode| {
            FileJob::TransferFromTrash {
                sources: sources.into(),
                directory: directory.clone(),
                mode,
            }
            .run()
            .items
        };
        let mut copied = run(vec![first_source.clone()], TransferMode::Copy);
        copied.remove(0).result?;
        assert!(first.is_file() && first_info.is_file());
        assert_eq!(fs::read_to_string(directory.join("first.txt"))?, "first");

        let results = run(
            vec![first_source.clone(), source(&child, "child.txt")?],
            TransferMode::Move,
        );
        let [failed, moved] = results.as_slice() else {
            panic!("批量传输应返回两项结果");
        };
        assert_eq!(
            failed.result.as_ref().unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert!(moved.result.is_ok());
        assert!(first.is_file() && first_info.is_file());
        assert!(!child.exists() && second_info.is_file());

        let moved = run(vec![source(&first, "renamed.txt")?], TransferMode::Move);
        assert!(moved[0].result.is_ok());
        assert!(!first.exists() && !first_info.exists());
        fs::write(&first, "replacement")?;
        let stale = run(vec![first_source.clone()], TransferMode::Move);
        assert!(stale[0].result.is_err());
        fs::write(&first_info, "[Trash Info]\nPath=first.txt\n")?;
        for job in [
            FileJob::RestoreTrash(vec![first_source.clone()]),
            FileJob::DeleteFromTrash(vec![first_source.clone()]),
            FileJob::EmptyTrash(vec![first_source]),
        ] {
            let result = job.run();
            assert!(result.items[0].result.is_err());
            assert_eq!(fs::read_to_string(&first)?, "replacement");
            assert!(first_info.exists());
        }

        let confirmed = source(&first, "first.txt")?;
        fs::write(&first_info, "[Trash Info]\nPath=changed.txt\n")?;
        let restore = FileJob::RestoreTrash(vec![confirmed.clone()]).run();
        assert!(restore.items[0].result.is_err());
        assert!(!root.join("changed.txt").exists());
        assert!(first.exists());

        let later = files.join("later");
        fs::write(&later, "later")?;
        let removed = FileJob::EmptyTrash(vec![confirmed]).run();
        assert!(removed.items[0].result.is_ok());
        assert!(!first.exists() && !first_info.exists());
        assert_eq!(fs::read_to_string(later)?, "later");
        Ok(())
    }

    #[test]
    fn copy_in_place_keeps_the_extension_and_reports_each_duplicate() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let source = root.path().join("报告.txt");
        std::fs::write(&source, "原文件")?;

        for name in ["报告（副本）.txt", "报告（副本 2）.txt"] {
            let outcome = FileJob::Transfer {
                sources: [source.clone()].into(),
                directory: root.path().to_owned(),
                mode: TransferMode::Copy,
                duplicate_on_same_directory_paste: true,
            }
            .run();
            let item = outcome.items.into_iter().next().unwrap();
            item.result?;
            let target = root.path().join(name);
            assert_eq!(item.target.as_ref(), Some(&target));
            assert_eq!(std::fs::read_to_string(target)?, "原文件");
        }
        assert_eq!(std::fs::read_to_string(source)?, "原文件");
        Ok(())
    }

    #[test]
    fn copy_can_skip_items_already_in_the_destination() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let directory = root.path().join("destination");
        std::fs::create_dir(&directory)?;
        let already_there = directory.join("original.txt");
        let outside = root.path().join("outside.txt");
        std::fs::write(&already_there, "原文件")?;
        std::fs::write(&outside, "来自其他目录")?;

        let outcome = FileJob::Transfer {
            sources: [already_there.clone(), outside].into(),
            directory: directory.clone(),
            mode: TransferMode::Copy,
            duplicate_on_same_directory_paste: false,
        }
        .run();

        let [skipped, copied] = outcome.items.as_slice() else {
            panic!("每个源路径都应该有执行结果");
        };
        assert!(skipped.result.is_ok());
        assert!(skipped.target.is_none());
        assert_eq!(std::fs::read_to_string(already_there)?, "原文件");
        assert!(!directory.join("original（副本）.txt").exists());
        assert!(copied.result.is_ok());
        assert_eq!(
            std::fs::read_to_string(directory.join("outside.txt"))?,
            "来自其他目录"
        );
        Ok(())
    }

    #[test]
    fn cut_reports_each_source_and_preserves_existing_targets() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let directory = root.path().join("destination");
        std::fs::create_dir(&directory)?;
        let moved = root.path().join("moved");
        let blocked = root.path().join("blocked");
        let existing = directory.join("blocked");
        std::fs::write(&moved, "move me")?;
        std::fs::write(&blocked, "keep me")?;
        std::fs::write(&existing, "keep the destination too")?;

        let outcome = FileJob::Transfer {
            sources: [blocked.clone(), moved.clone()].into(),
            directory: directory.clone(),
            mode: TransferMode::Move,
            duplicate_on_same_directory_paste: true,
        }
        .run();

        let [failure, success] = outcome.items.as_slice() else {
            panic!("每个源路径都应该有执行结果");
        };
        assert_eq!(failure.source.as_ref(), Some(&blocked));
        assert_eq!(failure.target.as_ref(), Some(&existing));
        assert_eq!(
            failure.result.as_ref().unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(success.source.as_ref(), Some(&moved));
        assert!(success.result.is_ok());
        assert!(!moved.exists());
        assert_eq!(std::fs::read_to_string(directory.join("moved"))?, "move me");
        assert_eq!(std::fs::read_to_string(blocked)?, "keep me");
        assert_eq!(
            std::fs::read_to_string(existing)?,
            "keep the destination too"
        );
        Ok(())
    }
}
