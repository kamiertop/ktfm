//! 复制冲突按任务处理，合并仅向已有目录添加项目。

use crate::files::FileError;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::{ItemResult, JobKind, JobResult, TransferMode, UndoStep, undo};
use crate::files::{self, TransferAction, TransferProgress};
use archive::JobControl;
use vfs::FileIdentity;

pub struct CopyConflict {
    pub target: PathBuf,
    pub can_merge: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CopyDecision {
    Merge,
    KeepBoth,
    Skip,
    Cancel,
}

pub struct CopyResponse {
    pub decision: CopyDecision,
    pub apply_to_all: bool,
}

#[derive(PartialEq, Eq)]
struct ConflictSnapshot {
    source: FileIdentity,
    target: FileIdentity,
    parent: PathBuf,
}

impl ConflictSnapshot {
    fn read(source: &Path, target: &Path) -> io::Result<Self> {
        Ok(Self {
            source: FileIdentity::read(source)?,
            target: FileIdentity::read(target)?,
            parent: target
                .parent()
                .ok_or(io::ErrorKind::InvalidInput)?
                .canonicalize()?,
        })
    }
}

struct CopyBatch<'a> {
    control: &'a JobControl,
    progress: TransferProgress<'a>,
    items: Vec<ItemResult>,
    undo: Vec<UndoStep>,
    resolve: Option<&'a mut dyn FnMut(CopyConflict) -> CopyResponse>,
    policies: [Option<CopyDecision>; 2],
}

pub fn copy_with_conflicts(
    sources: &[PathBuf],
    directory: &Path,
    duplicate: bool,
    control: &JobControl,
    mut resolve: impl FnMut(CopyConflict) -> CopyResponse,
) -> JobResult {
    copy_batch(sources, directory, duplicate, control, Some(&mut resolve))
}

fn needs_copy<'a>(
    source: &'a Path,
    destination: &Path,
    duplicate: bool,
    targets: &mut HashSet<&'a OsStr>,
) -> bool {
    let Some(name) = source.file_name() else {
        return false;
    };
    let parent = source
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if parent.canonicalize().is_ok_and(|p| p == destination) {
        return duplicate;
    }
    if source.symlink_metadata().is_ok_and(|m| m.is_dir())
        && source
            .canonicalize()
            .is_ok_and(|p| destination.starts_with(p))
    {
        return false;
    }
    let target = destination.join(name);
    targets.insert(name)
        && matches!(target.symlink_metadata(),Err(error) if error.kind()==io::ErrorKind::NotFound)
}

// 冲突项等用户选择后再检查；无冲突项目在首次写入前汇总。
fn plan_copy(
    sources: &[PathBuf],
    directory: &Path,
    duplicate: bool,
    control: &JobControl,
) -> io::Result<Vec<Option<files::TransferEstimate>>> {
    let mut plan = Vec::with_capacity(sources.len());
    let destination = directory.canonicalize()?;
    let mut required = 0u64;
    let mut targets = HashSet::new();
    for source in sources {
        if control.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let estimate = if needs_copy(source, &destination, duplicate, &mut targets) {
            // 无法估算的项目交给原有逐项错误处理。
            files::estimate_copy(source, control).ok()
        } else {
            None
        };
        if let Some(item) = estimate {
            required = required.saturating_add(item.allocated_bytes);
        }
        plan.push(estimate);
    }
    #[cfg(target_os = "linux")]
    vfs::check_space(&destination, required)?;
    Ok(plan)
}

pub(super) fn copy_batch<'a>(
    sources: &[PathBuf],
    directory: &Path,
    duplicate: bool,
    control: &'a JobControl,
    resolve: Option<&'a mut dyn FnMut(CopyConflict) -> CopyResponse>,
) -> JobResult {
    TransferProgress::prepare(control, sources.len());
    let mut batch = CopyBatch {
        control,
        progress: TransferProgress::new(control, 0),
        items: Vec::new(),
        undo: Vec::new(),
        resolve,
        policies: [None; 2],
    };
    let plan = control.estimating(|| plan_copy(sources, directory, duplicate, control));
    let plan = match plan {
        Ok(plan) => plan,
        Err(error) if error.kind() == io::ErrorKind::StorageFull => {
            batch.items.push(ItemResult {
                source: None,
                target: Some(directory.to_owned()),
                result: Err(error),
            });
            Vec::new()
        }
        Err(_) => vec![None; sources.len()],
    };
    for (index, (source, estimate)) in sources.iter().zip(plan).enumerate() {
        if control.is_cancelled() {
            break;
        }
        batch.progress = TransferProgress::new(control, index);
        batch.progress.estimate = estimate;
        batch.copy(
            source,
            directory,
            TransferAction::Copy {
                duplicate_in_place: duplicate,
            },
        );
        if control.is_cancelled() {
            break;
        }
        batch.progress.finish();
    }
    JobResult {
        kind: JobKind::Transfer {
            mode: TransferMode::Copy,
        },
        items: batch.items,
        undo: batch.undo,
    }
}

impl CopyBatch<'_> {
    fn copy(&mut self, source: &Path, directory: &Path, action: TransferAction) {
        let Some(name) = source.file_name() else {
            self.record(source, None, Err(io::ErrorKind::InvalidInput.into()));
            return;
        };
        let target = directory.join(name);
        let mut fingerprint = None;
        let result = files::transfer_with_progress(
            source,
            directory,
            name,
            action,
            self.progress,
            |staged| {
                fingerprint =
                    undo::fingerprint_with_cancel(staged, true, || self.control.is_cancelled())
                        .ok();
            },
        );
        self.progress.estimate = None;
        match result {
            Ok(Some(published)) => {
                self.undo.extend(UndoStep::copy(&published, fingerprint));
                self.record(source, Some(published), Ok(()));
            }
            Ok(None) => self.record(source, None, Ok(())),
            Err(error)
                if error.kind() == io::ErrorKind::Interrupted && self.control.is_cancelled() => {}
            Err(error)
                if error.kind() == io::ErrorKind::AlreadyExists
                    && action != TransferAction::KeepBoth =>
            {
                self.conflict(source, &target);
            }
            Err(error) => self.record(source, Some(target), Err(error)),
        }
    }

    fn conflict(&mut self, source: &Path, target: &Path) {
        if self.control.is_cancelled() {
            return;
        }
        let Some(resolve) = &mut self.resolve else {
            self.record(
                source,
                Some(target.to_owned()),
                Err(io::ErrorKind::AlreadyExists.into()),
            );
            return;
        };
        let before = match ConflictSnapshot::read(source, target) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.record(source, Some(target.to_owned()), Err(error));
                return;
            }
        };
        let directory =
            |path: &Path| fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir());
        let can_merge = directory(source) && directory(target);
        let policy = &mut self.policies[usize::from(can_merge)];
        let decision = policy.unwrap_or_else(|| {
            let response = resolve(CopyConflict {
                target: target.to_owned(),
                can_merge,
            });
            if response.apply_to_all && response.decision != CopyDecision::Cancel {
                *policy = Some(response.decision);
            }
            response.decision
        });
        if self.control.is_cancelled() {
            return;
        }
        if matches!(decision, CopyDecision::Merge | CopyDecision::KeepBoth)
            && !ConflictSnapshot::read(source, target).is_ok_and(|current| current == before)
        {
            self.record(
                source,
                Some(target.to_owned()),
                Err(io::Error::other(FileError::ConflictChanged)),
            );
            return;
        }
        match decision {
            CopyDecision::Merge if can_merge => {
                if let Err(error) = self.merge(source, target) {
                    self.record(source, Some(target.to_owned()), Err(error));
                }
            }
            CopyDecision::KeepBoth => {
                if let Some(directory) = target.parent() {
                    self.copy(source, directory, TransferAction::KeepBoth);
                }
            }
            CopyDecision::Cancel => self.control.cancel(),
            _ => self.record(source, None, Ok(())),
        }
    }

    fn merge(&mut self, source: &Path, target: &Path) -> io::Result<()> {
        // 用户作出选择后重新确认目标仍是原路径的实际目录。
        let display_target = target;
        let target_parent = target
            .parent()
            .ok_or(io::ErrorKind::InvalidInput)?
            .canonicalize()?;
        let target = target_parent.join(target.file_name().ok_or(io::ErrorKind::InvalidInput)?);
        let original_target = undo::inode(&target)?;
        let original_source = undo::inode(source)?;
        let source = source.canonicalize()?;
        if !fs::symlink_metadata(&target)?.is_dir() || target.starts_with(&source) {
            return Err(io::Error::other(FileError::InvalidDestination));
        }
        let mut children = Vec::new();
        for child in fs::read_dir(&source)? {
            if self.control.is_cancelled() {
                return Ok(());
            }
            children.push(child?.file_name());
        }
        children.sort_unstable();
        for child in children {
            if self.control.is_cancelled() {
                break;
            }
            // 处理子项冲突时可能等待很久，不能继续读写同路径下的替换目录。
            if undo::inode(&source)? != original_source {
                return Err(io::Error::other(FileError::SourceChanged));
            }
            // 合并本身会改变目标目录时间，只检查路径和目录身份。
            if target.canonicalize()? != target || undo::inode(&target)? != original_target {
                return Err(io::Error::other(FileError::DestinationChanged));
            }
            let start = self.items.len();
            self.copy(
                &source.join(child),
                &target,
                TransferAction::Copy {
                    duplicate_in_place: false,
                },
            );
            // 实际写入锁定在已校验的目录下，结果沿用用户打开的路径。
            if display_target != target {
                for item in &mut self.items[start..] {
                    if let Some(path) = &mut item.target
                        && let Ok(relative) = path.strip_prefix(&target)
                    {
                        *path = display_target.join(relative);
                    }
                }
            }
        }
        Ok(())
    }

    fn record(&mut self, source: &Path, target: Option<PathBuf>, result: io::Result<()>) {
        self.items.push(ItemResult {
            source: Some(source.to_owned()),
            target,
            result,
        });
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn preflight_defers_conflicts_and_ignores_no_ops() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let dest = root.path().join("dest");
        fs::create_dir(&dest)?;
        let sources = [root.path().join("a"), root.path().join("b"), dest.join("c")];
        for source in &sources {
            fs::write(source, "data")?;
        }
        fs::write(dest.join("b"), "conflict")?;
        let control = JobControl::default();
        let plan = plan_copy(&sources, &dest, false, &control)?;
        assert!(plan[0].is_some() && plan[1].is_none() && plan[2].is_none());
        assert!(plan_copy(&sources, &dest, true, &control)?[2].is_some());
        Ok(())
    }
    #[test]
    fn merge_copies_missing_children_and_reuses_nested_skip_policy() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let source = root.path().join("source/folder");
        let directory = root.path().join("destination");
        let existing = directory.join("folder");
        fs::create_dir_all(&source)?;
        fs::create_dir_all(&existing)?;
        for name in ["first", "second"] {
            fs::write(source.join(name), "新文件")?;
            fs::write(existing.join(name), "原文件")?;
        }
        fs::write(source.join("added"), "新增")?;

        let mut prompts = Vec::new();
        let result = copy_with_conflicts(
            &[source],
            &directory,
            false,
            &JobControl::default(),
            |conflict| {
                prompts.push(conflict.can_merge);
                CopyResponse {
                    decision: if conflict.can_merge {
                        CopyDecision::Merge
                    } else {
                        CopyDecision::Skip
                    },
                    apply_to_all: true,
                }
            },
        );
        assert_eq!(prompts, [true, false]);
        assert_eq!(result.items.len(), 3);
        assert_eq!(result.changed_items().count(), 1);
        assert_eq!(
            result
                .items
                .iter()
                .filter(|item| item.target.is_none())
                .count(),
            2
        );
        assert!(result.items[0].result.is_ok());
        assert_eq!(result.undo.len(), 1);
        assert_eq!(fs::read_to_string(existing.join("first"))?, "原文件");
        assert_eq!(fs::read_to_string(existing.join("second"))?, "原文件");
        assert_eq!(fs::read_to_string(existing.join("added"))?, "新增");
        Ok(())
    }

    #[test]
    fn merge_stops_if_source_folder_is_replaced_during_a_nested_prompt() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let source = root.path().join("folder");
        let destination = root.path().join("destination");
        let existing = destination.join("folder");
        fs::create_dir(&source)?;
        fs::create_dir_all(&existing)?;
        fs::write(source.join("a"), "原文件")?;
        fs::write(source.join("b"), "原文件")?;
        fs::write(existing.join("a"), "保留")?;

        let outcome = copy_with_conflicts(
            std::slice::from_ref(&source),
            &destination,
            false,
            &JobControl::default(),
            |conflict| {
                let decision = if conflict.can_merge {
                    CopyDecision::Merge
                } else {
                    fs::rename(&source, root.path().join("old")).unwrap();
                    fs::create_dir(&source).unwrap();
                    fs::write(source.join("b"), "另一个目录的文件").unwrap();
                    CopyDecision::Skip
                };
                CopyResponse {
                    decision,
                    apply_to_all: false,
                }
            },
        );
        assert!(!existing.join("b").exists());
        assert_eq!(fs::read_to_string(existing.join("a"))?, "保留");
        assert!(outcome.items.iter().any(|item| item.result.is_err()));
        assert!(outcome.undo.is_empty());
        Ok(())
    }

    #[test]
    fn cancelling_a_conflict_stops_the_batch_and_preserves_published_targets() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let paths = ["a", "b", "c"].map(|name| root.path().join(name));
        let directory = root.path().join("out");
        fs::create_dir(&directory)?;
        for path in &paths {
            fs::write(path, "新增")?;
        }
        fs::write(directory.join("b"), "保留")?;
        let control = JobControl::default();
        let result = copy_with_conflicts(&paths, &directory, false, &control, |_| CopyResponse {
            decision: CopyDecision::Cancel,
            apply_to_all: false,
        });
        assert!(control.is_cancelled());
        assert_eq!(result.changed_items().count(), 1);
        assert_eq!(result.items[0].target, Some(directory.join("a")));
        assert_eq!(result.undo.len(), 1);
        assert_eq!(fs::read_to_string(directory.join("b"))?, "保留");
        assert!(!directory.join("c").exists());
        Ok(())
    }

    #[test]
    fn conflict_results_follow_the_opened_directory_alias() -> io::Result<()> {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir()?;
        let source = root.path().join("folder");
        let directory = root.path().join("out");
        let alias = root.path().join("alias");
        fs::create_dir_all(directory.join("folder"))?;
        symlink(&directory, &alias)?;
        fs::create_dir(&source)?;
        fs::write(source.join("file"), "新增")?;
        for (decision, output) in [
            (CopyDecision::Merge, "folder/file"),
            (CopyDecision::KeepBoth, "folder（副本）"),
        ] {
            let result = copy_with_conflicts(
                std::slice::from_ref(&source),
                &alias,
                false,
                &JobControl::default(),
                |_| CopyResponse {
                    decision,
                    apply_to_all: false,
                },
            );
            assert_eq!(result.changed_items().count(), 1);
            assert_eq!(result.items[0].target, Some(alias.join(output)));
            assert_eq!(result.undo.len(), 1);
        }
        Ok(())
    }

    #[test]
    fn keep_both_publishes_a_unique_name_without_replacing_either_file() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let directory = root.path().join("destination");
        fs::create_dir(&directory)?;
        let source = root.path().join("report.txt");
        fs::write(&source, "新文件")?;
        fs::write(directory.join("report.txt"), "原文件")?;
        fs::write(directory.join("report（副本）.txt"), "之前的副本")?;
        let result =
            copy_with_conflicts(&[source], &directory, false, &JobControl::default(), |_| {
                CopyResponse {
                    decision: CopyDecision::KeepBoth,
                    apply_to_all: false,
                }
            });
        assert_eq!(result.items.len(), 1);
        assert!(result.items[0].result.is_ok());
        assert_eq!(result.undo.len(), 1);
        assert_eq!(fs::read_to_string(directory.join("report.txt"))?, "原文件");
        assert_eq!(
            fs::read_to_string(directory.join("report（副本）.txt"))?,
            "之前的副本"
        );
        assert_eq!(
            fs::read_to_string(directory.join("report（副本 2）.txt"))?,
            "新文件"
        );
        Ok(())
    }
}
