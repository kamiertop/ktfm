//! 文件任务和逐项执行结果。

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use crate::files;
use crate::files::{CreateKind, MoveProgress, TransferMode};
use sys::trash::Trash;
use vfs::FileIdentity;
use zeroize::Zeroizing;

// 回收站的载荷和元数据分开保存，避免本进程的并发任务操作同一个条目。
static TRASH_JOBS: Mutex<()> = Mutex::new(());

#[derive(Clone)]
pub struct TrashTransferSource {
    pub path: PathBuf,
    pub name: OsString,
    pub identity: Option<FileIdentity>,
}

/// 放入回收站失败的项目，保存操作前的身份以便确认后删除。
pub struct TrashFailure {
    pub path: PathBuf,
    pub error: io::Error,
    identity: Option<FileIdentity>,
}

impl TrashFailure {
    /// 尝试移到回收站，失败时保留原始错误和项目身份。
    pub fn attempt(path: PathBuf) -> Result<PathBuf, Self> {
        let _guard = TRASH_JOBS.lock().unwrap_or_else(PoisonError::into_inner);
        let identity = FileIdentity::read(&path).ok();
        match sys::trash::put(&path) {
            Ok(()) => Ok(path),
            Err(error) => Err(Self {
                path,
                error,
                identity,
            }),
        }
    }

    /// 只在用户确认后执行，拒绝删除等待确认期间被替换的项目。
    pub fn delete(self) -> ItemResult {
        let _guard = TRASH_JOBS.lock().unwrap_or_else(PoisonError::into_inner);
        delete_local_item(self.path, self.identity)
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
            return Err(io::Error::other("项目已变化，请重新选中后再删除"));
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
    Create {
        path: PathBuf,
        kind: CreateKind,
    },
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
        sources: Arc<[TrashTransferSource]>,
        directory: PathBuf,
        mode: TransferMode,
    },
    RestoreTrash(Vec<PathBuf>),
    DeleteFromTrash(Vec<PathBuf>),
    EmptyTrash,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// 供界面显示进度和处理完成结果的任务类别。
pub enum JobKind {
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
}

impl JobKind {
    #[must_use]
    pub fn can_cancel(self) -> bool {
        self.is_archive() || self.is_move()
    }

    #[must_use]
    pub fn is_move(self) -> bool {
        matches!(
            self,
            Self::Transfer {
                mode: TransferMode::Move
            } | Self::TransferFromTrash {
                mode: TransferMode::Move
            }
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
}

impl FileJob {
    /// 执行前可读取此类别以显示进度。
    #[must_use]
    pub fn kind(&self) -> JobKind {
        match self {
            Self::Create { .. } => JobKind::Create,
            Self::Rename { .. } => JobKind::Rename,
            Self::Transfer { mode, .. } => JobKind::Transfer { mode: *mode },
            Self::ExtractArchive { .. } => JobKind::ExtractArchive,
            Self::Compress { .. } => JobKind::Compress,
            Self::Trash(_) => JobKind::Trash,
            Self::DeletePermanently(_) => JobKind::DeletePermanently,
            Self::TransferFromTrash { mode, .. } => JobKind::TransferFromTrash { mode: *mode },
            Self::RestoreTrash(_) => JobKind::RestoreTrash,
            Self::DeleteFromTrash(_) => JobKind::DeleteFromTrash,
            Self::EmptyTrash => JobKind::EmptyTrash,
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
        )
        .then(|| TRASH_JOBS.lock().unwrap_or_else(PoisonError::into_inner));
        let items = match self {
            Self::Create { path, kind } => vec![ItemResult {
                result: files::create(&path, kind),
                source: None,
                target: Some(path),
            }],
            Self::Rename { source, target } => vec![ItemResult {
                result: files::rename(&source, &target),
                source: Some(source),
                target: Some(target),
            }],
            Self::Transfer {
                sources,
                directory,
                mode,
                duplicate_on_same_directory_paste,
            } => transfer_items(&sources, mode, control, |source, progress| {
                let result = source
                    .file_name()
                    .ok_or(io::ErrorKind::InvalidInput.into())
                    .and_then(|name| {
                        files::transfer_with_progress(
                            source,
                            &directory,
                            name,
                            mode,
                            duplicate_on_same_directory_paste,
                            progress,
                        )
                    });
                let (result, target) = match result {
                    Ok(target) => (Ok(()), target),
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
            Self::Trash(paths) => paths
                .into_iter()
                .map(|path| ItemResult {
                    result: sys::trash::put(&path),
                    source: Some(path),
                    target: None,
                })
                .collect(),
            Self::DeletePermanently(targets) => targets
                .into_iter()
                .map(|target| delete_local_item(target.path, target.identity))
                .collect(),
            Self::TransferFromTrash {
                sources,
                directory,
                mode,
            } => {
                let trash = Trash::open().and_then(|trash| Ok((trash, directory.canonicalize()?)));
                transfer_items(&sources, mode, control, |source, progress| {
                    let (target, result) = match &trash {
                        Ok((trash, directory)) => {
                            transfer_from_trash(trash, source, directory, mode, progress)
                        }
                        Err(error) => (None, Err(io::Error::new(error.kind(), error.to_string()))),
                    };
                    ItemResult {
                        source: Some(source.path.clone()),
                        target,
                        result,
                    }
                })
            }
            Self::RestoreTrash(paths) => {
                run_trash_job(Some(paths), |trash, path| trash.restore(path).map(Some))
            }
            Self::DeleteFromTrash(paths) => {
                run_trash_job(Some(paths), |trash, path| trash.remove(path).map(|()| None))
            }
            Self::EmptyTrash => {
                run_trash_job(None, |trash, path| trash.remove(path).map(|()| None))
            }
        };
        JobResult { kind, items }
    }
}

fn transfer_items<T>(
    sources: &[T],
    mode: TransferMode,
    control: &archive::JobControl,
    mut transfer: impl FnMut(&T, Option<MoveProgress<'_>>) -> ItemResult,
) -> Vec<ItemResult> {
    let moving = mode == TransferMode::Move;
    if moving {
        MoveProgress::prepare(control, sources.len());
    }
    let mut items = Vec::with_capacity(sources.len());
    for (index, source) in sources.iter().enumerate() {
        if moving && control.is_cancelled() {
            break;
        }
        let progress = moving.then(|| MoveProgress::new(control, index));
        let result = transfer(source, progress);
        if moving
            && control.is_cancelled()
            && result
                .result
                .as_ref()
                .is_err_and(|error| error.kind() == io::ErrorKind::Interrupted)
        {
            break;
        }
        if let Some(progress) = progress {
            progress.finish();
        }
        items.push(result);
    }
    items
}

fn transfer_from_trash(
    trash: &Trash,
    source: &TrashTransferSource,
    directory: &Path,
    mode: TransferMode,
    progress: Option<MoveProgress<'_>>,
) -> (Option<PathBuf>, io::Result<()>) {
    let transfer = || {
        let top_level = trash.validate_export(&source.path, directory)?;
        if Some(FileIdentity::read(&source.path)?) != source.identity {
            return Err(io::Error::other("回收站项目已变化，请重新选中后再试"));
        }
        let target = files::transfer_with_progress(
            &source.path,
            directory,
            &source.name,
            mode,
            false,
            progress,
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
                        directory.join(&source.name).display()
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
    paths: Option<Vec<PathBuf>>,
    operation: impl Fn(&Trash, &Path) -> io::Result<Option<PathBuf>>,
) -> Vec<ItemResult> {
    let failed = |error| ItemResult {
        source: None,
        target: None,
        result: Err(error),
    };
    let trash = match Trash::open() {
        Ok(trash) => trash,
        Err(error) => return vec![failed(error)],
    };
    let paths = paths.map_or_else(
        || trash.paths(|| false),
        |paths| paths.into_iter().map(Ok).collect(),
    );
    paths
        .into_iter()
        .map(|path| match path {
            Ok(path) => {
                let (target, result) = match operation(&trash, &path) {
                    Ok(target) => (target, Ok(())),
                    Err(error) => (None, Err(error)),
                };
                ItemResult {
                    source: Some(path),
                    target,
                    result,
                }
            }
            Err(error) => failed(error),
        })
        .collect()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::process::Command;

    use super::*;

    #[test]
    fn cancelling_a_move_stops_before_the_next_item_and_records_completed_items() {
        let control = archive::JobControl::default();
        let entries = ["first", "second"];
        let items = transfer_items(&entries, TransferMode::Move, &control, |source, _| {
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
        attempt.delete().result?;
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
        assert!(attempt.delete().result.is_err());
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
        let source = |path: &Path, name: &str| -> io::Result<TrashTransferSource> {
            Ok(TrashTransferSource {
                path: path.to_owned(),
                name: name.into(),
                identity: Some(FileIdentity::read(path)?),
            })
        };
        let first_source = source(&first, "first.txt")?;
        let run = |sources: Vec<TrashTransferSource>, mode| {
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
        let stale = run(vec![first_source], TransferMode::Move);
        assert!(stale[0].result.is_err());
        assert_eq!(fs::read_to_string(first)?, "replacement");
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
