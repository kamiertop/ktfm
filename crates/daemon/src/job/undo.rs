//! 文件任务成功后记录的逆操作。

use crate::files::FileError;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};

use sys::trash::Trash;

use super::{ItemResult, files};
use crate::files::{TransferAction, TransferProgress};

enum UndoAction {
    TrashCopy,
    RestoreTrash(Destination),
    RenameBack(Destination),
    MoveBack(Destination),
}

pub(super) struct Destination {
    path: PathBuf,
    parent: (u64, u64),
}

impl Destination {
    fn check_parent(&self) -> io::Result<()> {
        let parent = self.path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        if parent.canonicalize()? != parent || inode(parent)? != self.parent {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                FileError::UndoFolderChanged,
            ));
        }
        Ok(())
    }
}

impl UndoAction {
    fn destination(&self) -> Option<&Destination> {
        match self {
            Self::RestoreTrash(destination)
            | Self::RenameBack(destination)
            | Self::MoveBack(destination) => Some(destination),
            Self::TrashCopy => None,
        }
    }
}

/// 只在项目仍符合记录时执行，避免操作同路径的替换项目。
pub struct UndoStep {
    action: UndoAction,
    path: PathBuf,
    fingerprint: u64,
}

impl UndoStep {
    pub(super) fn copy(path: &Path, fingerprint: Option<u64>) -> Option<Self> {
        Self::capture(UndoAction::TrashCopy, path, fingerprint)
    }

    pub(super) fn rename(
        source: Destination,
        target: &Path,
        fingerprint: Option<u64>,
    ) -> Option<Self> {
        Self::relocation(source, target, fingerprint, UndoAction::RenameBack)
    }

    pub(super) fn moved(
        source: Destination,
        target: &Path,
        fingerprint: Option<u64>,
    ) -> Option<Self> {
        Self::relocation(source, target, fingerprint, UndoAction::MoveBack)
    }

    fn relocation(
        source: Destination,
        target: &Path,
        fingerprint: Option<u64>,
        action: impl FnOnce(Destination) -> UndoAction,
    ) -> Option<Self> {
        if !source
            .path
            .symlink_metadata()
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        {
            return None;
        }
        Self::capture(action(source), target, fingerprint)
    }

    fn capture(action: UndoAction, path: &Path, fingerprint: Option<u64>) -> Option<Self> {
        let path = entry_path(path).ok()?;
        let fingerprint = fingerprint?;
        Some(Self {
            action,
            path,
            fingerprint,
        })
    }

    fn validate(&self, control: &archive::JobControl) -> io::Result<()> {
        let actual = fingerprint_with_cancel(
            &self.path,
            matches!(self.action, UndoAction::TrashCopy),
            || control.is_cancelled(),
        )?;
        if actual != self.fingerprint {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                FileError::UndoItemChanged,
            ));
        }
        Ok(())
    }

    fn apply(&self, progress: TransferProgress<'_>) -> io::Result<()> {
        progress.check_cancelled()?;
        if let Some(destination) = self.action.destination() {
            destination.check_parent()?;
        }
        match &self.action {
            UndoAction::TrashCopy => sys::trash::put(&self.path),
            UndoAction::RestoreTrash(destination) => Trash::open()?
                .restore_expected(&self.path, &destination.path)
                .map(drop),
            UndoAction::RenameBack(destination) => files::rename(&self.path, &destination.path),
            UndoAction::MoveBack(destination) => {
                let original = &destination.path;
                let directory = original.parent().ok_or(io::ErrorKind::InvalidInput)?;
                let name = original.file_name().ok_or(io::ErrorKind::InvalidInput)?;
                files::transfer_with_progress(
                    &self.path,
                    directory,
                    name,
                    TransferAction::Move,
                    progress,
                    |_| {},
                )
                .map(drop)
            }
        }
    }
}

pub(super) fn destination(path: &Path) -> io::Result<Destination> {
    let path = entry_path(path)?;
    let parent = inode(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    Ok(Destination { path, parent })
}

fn entry_path(path: &Path) -> io::Result<PathBuf> {
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    Ok(parent.canonicalize()?.join(name))
}

/// 逆序撤销批量操作，保留因目标冲突等原因尚未撤销的项目。
pub(super) fn run(
    steps: Vec<UndoStep>,
    control: &archive::JobControl,
) -> (Vec<ItemResult>, Vec<UndoStep>) {
    TransferProgress::prepare(control, steps.len());
    let mut items = Vec::with_capacity(steps.len());
    let mut remaining = Vec::new();
    let mut steps = steps.into_iter().rev();
    while let Some(step) = steps.next() {
        if control.is_cancelled() {
            remaining.push(step);
            remaining.extend(steps);
            break;
        }
        let progress = TransferProgress::new(control, items.len());
        let (result, retry) = match step.validate(control) {
            Ok(()) => {
                let result = step.apply(progress);
                let retry = result
                    .as_ref()
                    .is_err_and(|error| error.kind() != io::ErrorKind::InvalidData);
                (result, retry)
            }
            Err(error) => {
                let retry = !matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::InvalidData
                );
                (Err(error), retry)
            }
        };
        if control.is_cancelled()
            && result
                .as_ref()
                .is_err_and(|error| error.kind() == io::ErrorKind::Interrupted)
        {
            remaining.push(step);
            remaining.extend(steps);
            break;
        }
        progress.finish();
        items.push(ItemResult {
            source: Some(step.path.clone()),
            target: step
                .action
                .destination()
                .map(|destination| destination.path.clone()),
            result,
        });
        if retry {
            remaining.push(step);
        }
    }
    remaining.reverse();
    (items, remaining)
}

/// 同一批次只在开始和完成时枚举回收站。
#[derive(Default)]
pub struct TrashUndoBatch {
    existing: Option<io::Result<HashSet<PathBuf>>>,
    pending: Vec<(Destination, (u64, u64))>,
}

impl TrashUndoBatch {
    pub(super) fn put(&mut self, path: &Path, control: &archive::JobControl) -> io::Result<()> {
        // 等待其他回收站任务和首次枚举都可能耗时，提交前再次检查取消请求。
        if control.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let existing = self.existing.get_or_insert_with(|| {
            Trash::open()?
                .paths(|| control.is_cancelled())
                .into_iter()
                .collect()
        });
        let tracking = existing
            .as_ref()
            .ok()
            .and_then(|_| Some((destination(path).ok()?, inode(path).ok()?)));
        let source = tracking
            .as_ref()
            .map_or(path, |(destination, _)| &destination.path);
        if control.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        sys::trash::put(source)?;
        self.pending.extend(tracking);
        Ok(())
    }

    /// 只记录具有唯一身份和原路径的本次新增条目。
    #[must_use]
    pub fn finish(self) -> Vec<UndoStep> {
        if self.pending.is_empty() {
            return Vec::new();
        }
        let (Some(Ok(existing)), Ok(trash)) = (self.existing, Trash::open()) else {
            return Vec::new();
        };
        let mut candidates = HashMap::new();
        let identities: HashSet<_> = self.pending.iter().map(|(_, identity)| *identity).collect();
        for path in trash.paths(|| false).into_iter().flatten() {
            if !existing.contains(&path)
                && let Ok(identity) = inode(&path)
                && identities.contains(&identity)
                && let Ok(info) = trash.info(&path)
                && let Some(original) = info.original_path
            {
                candidates
                    .entry((original, identity))
                    .or_insert_with(Vec::new)
                    .push(path);
            }
        }
        self.pending
            .into_iter()
            .filter_map(|(destination, identity)| {
                let paths = candidates.remove(&(destination.path.clone(), identity))?;
                let [path] = paths.as_slice() else {
                    return None;
                };
                let fingerprint = fingerprint(path, false).ok()?;
                (inode(path).ok()? == identity).then_some(())?;
                UndoStep::capture(
                    UndoAction::RestoreTrash(destination),
                    path,
                    Some(fingerprint),
                )
            })
            .collect()
    }
}

#[cfg(unix)]
pub(super) fn inode(path: &Path) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt as _;
    let metadata = fs::symlink_metadata(path)?;
    Ok((metadata.dev(), metadata.ino()))
}

#[cfg(not(unix))]
pub(super) fn inode(_: &Path) -> io::Result<(u64, u64)> {
    Err(io::ErrorKind::Unsupported.into())
}

pub(super) fn fingerprint(root: &Path, recursive: bool) -> io::Result<u64> {
    fingerprint_with_cancel(root, recursive, || false)
}

#[cfg(unix)]
pub(super) fn fingerprint_with_cancel(
    root: &Path,
    recursive: bool,
    cancelled: impl Fn() -> bool,
) -> io::Result<u64> {
    use std::os::unix::fs::MetadataExt as _;
    let mut hash = DefaultHasher::new();
    let mut pending = vec![PathBuf::new()];
    let mut directories = HashSet::new();
    while let Some(relative) = pending.pop() {
        if cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let path = if relative.as_os_str().is_empty() {
            root.to_owned()
        } else {
            root.join(&relative)
        };
        let metadata = fs::symlink_metadata(&path)?;
        // 重命名会改变 ctime，比较 inode 和内容相关元数据才能连续撤销。
        relative.hash(&mut hash);
        (
            metadata.dev(),
            metadata.ino(),
            metadata.mode(),
            metadata.uid(),
            metadata.gid(),
            metadata.len(),
            metadata.mtime(),
            metadata.mtime_nsec(),
        )
            .hash(&mut hash);
        if recursive && relative.as_os_str().is_empty() && metadata.is_file() {
            // 发布会改变根项目的 ctime，文件内容必须在发布前后直接比较。
            use std::io::Read as _;
            let mut file = fs::File::open(&path)?;
            let mut buffer = [0; 16 * 1024];
            loop {
                if cancelled() {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                let count = file.read(&mut buffer)?;
                if count == 0 {
                    break;
                }
                hash.write(&buffer[..count]);
            }
        } else if recursive && !relative.as_os_str().is_empty() {
            (metadata.ctime(), metadata.ctime_nsec()).hash(&mut hash);
        }
        if metadata.is_symlink() {
            fs::read_link(&path)?.hash(&mut hash);
        }
        if recursive && metadata.is_dir() {
            if !directories.insert((metadata.dev(), metadata.ino())) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    FileError::MountLoop,
                ));
            }
            let mut children = fs::read_dir(path)?
                .map(|entry| entry.map(|entry| entry.file_name()))
                .collect::<io::Result<Vec<_>>>()?;
            children.sort_unstable();
            pending.extend(children.into_iter().map(|name| relative.join(name)));
        }
    }
    Ok(hash.finish())
}

#[cfg(not(unix))]
pub(super) fn fingerprint_with_cancel(_: &Path, _: bool, _: impl Fn() -> bool) -> io::Result<u64> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::process::Command;

    use super::*;
    use crate::files::TransferMode;
    use crate::job::{FileJob, TrashFailure};

    fn complete(job: FileJob) -> io::Result<Vec<UndoStep>> {
        let result = job.run();
        for item in result.items {
            item.result?;
        }
        Ok(result.undo)
    }

    #[test]
    fn undo_rename_retries_when_original_name_is_occupied() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let original = root.path().join("original");
        let renamed = root.path().join("renamed");
        fs::write(&original, "original contents")?;
        let undo = complete(FileJob::Rename {
            source: original.clone(),
            target: renamed.clone(),
        })?;
        assert_eq!(undo.len(), 1);
        fs::write(&original, "replacement")?;

        let blocked = FileJob::Undo(undo).run();
        assert_eq!(blocked.items.len(), 1);
        assert_eq!(
            blocked.items[0].result.as_ref().unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read_to_string(&original)?, "replacement");
        assert_eq!(fs::read_to_string(&renamed)?, "original contents");
        assert_eq!(blocked.undo.len(), 1);

        fs::remove_file(&original)?;
        assert!(complete(FileJob::Undo(blocked.undo))?.is_empty());
        assert_eq!(fs::read_to_string(&original)?, "original contents");
        assert!(!renamed.exists());
        Ok(())
    }

    #[test]
    fn undo_copy_rejects_modified_directory_contents() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let source = root.path().join("source");
        fs::create_dir(&source)?;
        fs::write(source.join("child"), "original")?;
        let directory = root.path().join("destination");
        fs::create_dir(&directory)?;
        let undo = complete(FileJob::Transfer {
            sources: [source.clone()].into(),
            directory: directory.clone(),
            mode: TransferMode::Copy,
            duplicate_on_same_directory_paste: false,
        })?;
        assert_eq!(undo.len(), 1);
        let copied = directory.join("source/child");
        fs::write(&copied, "edited copy")?;
        let undone = FileJob::Undo(undo).run();
        assert_eq!(undone.items.len(), 1);
        assert!(undone.items[0].result.is_err());
        assert!(undone.undo.is_empty());
        assert_eq!(fs::read_to_string(&copied)?, "edited copy");
        assert_eq!(fs::read_to_string(source.join("child"))?, "original");
        Ok(())
    }

    #[test]
    fn undo_copy_detects_changed_contents_with_preserved_mtime() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let original = root.path().join("file");
        fs::write(&original, "old")?;
        let copy = FileJob::Transfer {
            sources: [original].into(),
            directory: root.path().to_owned(),
            mode: TransferMode::Copy,
            duplicate_on_same_directory_paste: true,
        }
        .run();
        let target = copy.items[0].target.as_ref().unwrap();
        let modified = target.metadata()?.modified()?;
        fs::write(target, "new")?;
        fs::File::open(target)?.set_modified(modified)?;

        let result = FileJob::Undo(copy.undo).run();
        assert_eq!(result.items.len(), 1);
        assert!(result.items[0].result.is_err());
        assert_eq!(fs::read_to_string(target)?, "new");
        Ok(())
    }

    #[test]
    fn undo_move_restores_only_successful_batch_items() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let first = root.path().join("first");
        let second = root.path().join("second");
        let directory = root.path().join("destination");
        fs::create_dir(&directory)?;
        fs::write(&first, "first")?;
        fs::write(&second, "second")?;
        fs::write(directory.join("second"), "existing")?;
        let result = FileJob::Transfer {
            sources: [first.clone(), second.clone()].into(),
            directory: directory.clone(),
            mode: TransferMode::Move,
            duplicate_on_same_directory_paste: false,
        }
        .run();
        assert!(result.items[0].result.is_ok());
        assert!(result.items[1].result.is_err());
        assert_eq!(result.undo.len(), 1);
        assert!(complete(FileJob::Undo(result.undo))?.is_empty());
        assert_eq!(fs::read_to_string(first)?, "first");
        assert_eq!(fs::read_to_string(second)?, "second");
        assert_eq!(fs::read_to_string(directory.join("second"))?, "existing");
        assert!(!directory.join("first").exists());
        Ok(())
    }

    #[test]
    fn undo_trash_and_copy_use_an_isolated_trash() -> io::Result<()> {
        let executable = std::env::current_exe()?;
        let root = tempfile::tempdir()?;
        let status = Command::new(executable)
            .args(["--exact", "job::undo::tests::trash_fixture", "--nocapture"])
            .env("HOME", root.path())
            .env("XDG_DATA_HOME", root.path().join("data"))
            .env("KTFM_UNDO_TRASH_FIXTURE", root.path())
            .status()?;
        assert!(status.success());
        Ok(())
    }

    #[test]
    fn trash_fixture() -> io::Result<()> {
        let Some(root) = std::env::var_os("KTFM_UNDO_TRASH_FIXTURE").map(PathBuf::from) else {
            return Ok(());
        };
        fs::create_dir(root.join("data"))?;
        let original = root.join("file.txt");
        fs::write(&original, "older item")?;
        assert_eq!(complete(FileJob::Trash(vec![original.clone()]))?.len(), 1);
        fs::write(&original, "new item")?;
        let mut batch = TrashUndoBatch::default();
        let cancelled = archive::JobControl::default();
        cancelled.cancel();
        let failure = TrashFailure::attempt(original.clone(), &mut batch, &cancelled).unwrap_err();
        assert_eq!(failure.error.kind(), io::ErrorKind::Interrupted);
        assert!(original.exists());
        TrashFailure::attempt(
            original.clone(),
            &mut batch,
            &archive::JobControl::default(),
        )
        .map_err(|error| error.error)?;
        let undo = batch.finish();
        assert_eq!(undo.len(), 1);
        assert!(complete(FileJob::Undo(undo))?.is_empty());
        assert_eq!(fs::read_to_string(&original)?, "new item");

        let copied = FileJob::Transfer {
            sources: [original.clone()].into(),
            directory: root.clone(),
            mode: TransferMode::Copy,
            duplicate_on_same_directory_paste: true,
        }
        .run();
        assert!(copied.items[0].result.is_ok());
        let copy = copied.items[0].target.as_ref().unwrap();
        let renamed = root.join("renamed copy");
        let rename = complete(FileJob::Rename {
            source: copy.clone(),
            target: renamed,
        })?;
        assert!(complete(FileJob::Undo(rename))?.is_empty());
        assert!(complete(FileJob::Undo(copied.undo))?.is_empty());
        assert!(!copy.exists());
        assert_eq!(fs::read_to_string(&original)?, "new item");
        assert_eq!(
            Trash::open()?
                .paths(|| false)
                .into_iter()
                .flatten()
                .filter(|path| path.starts_with(root.join("data")))
                .count(),
            2
        );
        Ok(())
    }
}
