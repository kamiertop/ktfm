//! 在后台生成批量重命名预览，执行时复核源项目身份。
use crate::files::FileError;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use regex::Regex;
use vfs::FileIdentity;

use super::{ItemResult, UndoStep, files, undo};

pub struct RenameRule {
    pub template: String,
    pub find: String,
    pub replace: String,
    pub regex: bool,
    pub start: usize,
    pub step: usize,
    pub case: LetterCase,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum LetterCase {
    Original,
    Upper,
    Lower,
}

/// 同一次编辑始终以首次读取的源项目为准。
pub struct RenameSources(Vec<(PathBuf, bool, FileIdentity)>);

impl RenameSources {
    pub fn capture(sources: &[(PathBuf, bool)], cancelled: &AtomicBool) -> io::Result<Self> {
        let mut entries = Vec::with_capacity(sources.len());
        for (path, directory) in sources {
            check_cancelled(cancelled)?;
            let metadata = fs::symlink_metadata(path)?;
            if metadata.is_dir() != *directory {
                return Err(changed(path));
            }
            entries.push((
                path.clone(),
                *directory,
                FileIdentity::from_metadata(&metadata)?,
            ));
        }
        Ok(Self(entries))
    }
}

fn check_cancelled(cancelled: &AtomicBool) -> io::Result<()> {
    if cancelled.load(Relaxed) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(())
}

fn changed(path: &Path) -> io::Error {
    io::Error::other(FileError::ChangedPath(path.to_path_buf()))
}

pub struct RenamePlan(Vec<(PathBuf, PathBuf, FileIdentity)>);

impl RenamePlan {
    pub fn changes(&self) -> impl ExactSizeIterator<Item = (&Path, &Path)> {
        self.0.iter().map(|(a, b, _)| (a.as_path(), b.as_path()))
    }

    pub(super) fn run(self, undo: &mut Vec<UndoStep>) -> Vec<ItemResult> {
        let sources: HashSet<&Path> = self
            .0
            .iter()
            .map(|(source, _, _)| source.as_path())
            .collect();
        let has_overlap = self
            .0
            .iter()
            .any(|(_, target, _)| sources.contains(target.as_path()));
        if has_overlap {
            return self.run_staged(undo);
        }
        self.run_direct(undo)
    }

    fn run_direct(self, undo: &mut Vec<UndoStep>) -> Vec<ItemResult> {
        // 同一 inode 的多个硬链接共享 ctime，只接受本批次成功改名后读到的新身份。
        let mut seen = HashSet::new();
        let shared: HashSet<_> = self
            .0
            .iter()
            .filter_map(|(_, _, id)| (!seen.insert(*id)).then_some(*id))
            .collect();
        let mut refreshed = HashMap::new();
        self.0
            .into_iter()
            .map(|(source, target, id)| {
                if FileIdentity::read(&source).ok() != Some(*refreshed.get(&id).unwrap_or(&id)) {
                    return ItemResult {
                        source: Some(source),
                        target: None,
                        result: Err(io::Error::other(FileError::PreviewChanged)),
                    };
                }
                let item = rename_item(source, target, undo);
                if item.result.is_ok()
                    && shared.contains(&id)
                    && let Some(target) = &item.target
                    && let Ok(current) = FileIdentity::read(target)
                    && id.same_inode(current)
                {
                    refreshed.insert(id, current);
                }
                item
            })
            .collect()
    }

    /// 当目标路径与本批次源路径重叠（如交换或环状重命名）时，经唯一临时名两阶段中转。
    fn run_staged(self, undo: &mut Vec<UndoStep>) -> Vec<ItemResult> {
        // 与 run_direct 一致：同一 inode 的多个硬链接共享 ctime，需刷新已改名项的身份。
        let mut seen = HashSet::new();
        let shared: HashSet<_> = self
            .0
            .iter()
            .filter_map(|(_, _, id)| (!seen.insert(*id)).then_some(*id))
            .collect();
        let mut refreshed = HashMap::new();
        let mut results = Vec::with_capacity(self.0.len());
        let mut staged: Vec<(PathBuf, PathBuf, PathBuf, Option<usize>)> = Vec::new();
        for (index, (source, target, id)) in self.0.into_iter().enumerate() {
            if FileIdentity::read(&source).ok() != Some(*refreshed.get(&id).unwrap_or(&id)) {
                results.push(ItemResult {
                    source: Some(source),
                    target: None,
                    result: Err(io::Error::other(FileError::PreviewChanged)),
                });
                continue;
            }
            let Some(parent) = source.parent() else {
                results.push(ItemResult {
                    source: Some(source),
                    target: None,
                    result: Err(io::Error::other(FileError::RenameRoot)),
                });
                continue;
            };
            let temp = unique_temp_path(parent, index);
            let before_undo = undo.len();
            let step = rename_item(source.clone(), temp.clone(), undo);
            if let Err(error) = step.result {
                results.push(ItemResult {
                    source: Some(source),
                    target: Some(target),
                    result: Err(error),
                });
                continue;
            }
            if shared.contains(&id)
                && let Ok(current) = FileIdentity::read(&temp)
                && id.same_inode(current)
            {
                refreshed.insert(id, current);
            }
            let undo_index = (undo.len() > before_undo).then_some(before_undo);
            staged.push((source, temp, target, undo_index));
        }

        let mut rolled_back_undo = Vec::new();
        for (source, temp, target, undo_index) in staged {
            let step = rename_item(temp.clone(), target.clone(), undo);
            match step.result {
                Ok(()) => results.push(ItemResult {
                    source: Some(source),
                    target: Some(target),
                    result: Ok(()),
                }),
                Err(error) => {
                    // 目标落位失败时尽力恢复临时文件，并剔除第一步记录以免污染 undo 栈。
                    if files::rename(&temp, &source).is_ok()
                        && let Some(index) = undo_index
                    {
                        rolled_back_undo.push(index);
                    }
                    results.push(ItemResult {
                        source: Some(source),
                        target: Some(target),
                        result: Err(error),
                    });
                }
            }
        }
        rolled_back_undo.sort_unstable_by(|a, b| b.cmp(a));
        for index in rolled_back_undo {
            if index < undo.len() {
                undo.remove(index);
            }
        }
        results
    }
}

fn unique_temp_path(parent: &Path, index: usize) -> PathBuf {
    let pid = std::process::id();
    let mut attempt = 0u64;
    loop {
        let candidate = parent.join(format!(".ktfm-rename-{pid}-{index}-{attempt}"));
        if fs::symlink_metadata(&candidate).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
            return candidate;
        }
        attempt += 1;
    }
}

pub(super) fn rename_item(
    source: PathBuf,
    target: PathBuf,
    undo: &mut Vec<UndoStep>,
) -> ItemResult {
    let original = undo::destination(&source).ok();
    let fingerprint = undo::fingerprint(&source, false).ok();
    let result = files::rename(&source, &target);
    if result.is_ok()
        && let Some(original) = original
    {
        undo.extend(UndoStep::rename(original, &target, fingerprint));
    }
    ItemResult {
        result,
        source: Some(source),
        target: Some(target),
    }
}

impl RenameRule {
    /// 输入按显示顺序排列，布尔值表示目录（保留完整目录名）。
    pub fn preview(&self, sources: &[(PathBuf, bool)]) -> io::Result<RenamePlan> {
        let cancelled = AtomicBool::new(false);
        self.preview_snapshot(&RenameSources::capture(sources, &cancelled)?, &cancelled)
    }

    pub fn preview_snapshot(
        &self,
        sources: &RenameSources,
        cancelled: &AtomicBool,
    ) -> io::Result<RenamePlan> {
        check_cancelled(cancelled)?;
        let pattern = (self.regex && !self.find.is_empty())
            .then(|| Regex::new(&self.find))
            .transpose()
            .map_err(io::Error::other)?;
        let mut changes = Vec::new();
        let mut names = HashSet::new();
        for (index, (source, directory, id)) in sources.0.iter().enumerate() {
            check_cancelled(cancelled)?;
            if FileIdentity::read(source)? != *id {
                return Err(changed(source));
            }
            let parent = source
                .parent()
                .ok_or_else(|| io::Error::other(FileError::RenameRoot))?;
            let stem = if *directory {
                source.file_name()
            } else {
                source.file_stem()
            };
            let stem = stem
                .and_then(|s| s.to_str())
                .ok_or_else(|| io::Error::other(FileError::InvalidUtf8))?;
            let stem = if let Some(pattern) = &pattern {
                pattern
                    .replace_all(stem, self.replace.as_str())
                    .into_owned()
            } else if self.find.is_empty() {
                stem.to_owned()
            } else {
                stem.replace(&self.find, &self.replace)
            };
            let number = index
                .checked_mul(self.step)
                .and_then(|n| n.checked_add(self.start))
                .ok_or_else(|| io::Error::other(FileError::NumberOverflow))?;
            let template = self
                .template
                .replace("{num}", &number.to_string())
                .replace("{num:03}", &format!("{number:03}"));
            if template.contains("{num:") {
                return Err(io::Error::other(FileError::NumberFormat));
            }
            let name = template.replace("{stem}", &stem);
            let name = match self.case {
                LetterCase::Original => name,
                LetterCase::Upper => name.to_uppercase(),
                LetterCase::Lower => name.to_lowercase(),
            };
            let mut target = files::named_path(parent, &name)?;
            if !directory && let Some(extension) = source.extension() {
                target.as_mut_os_string().push(".");
                target.as_mut_os_string().push(extension);
            }
            if !names.insert(target.clone()) {
                return Err(io::Error::other(FileError::DuplicateTarget(target)));
            }
            if target == *source {
                continue;
            }
            changes.push((source.clone(), target, *id));
        }
        let changing_sources: HashSet<&Path> = changes
            .iter()
            .map(|(source, _, _)| source.as_path())
            .collect();
        for (_, target, _) in &changes {
            if changing_sources.contains(target.as_path()) {
                continue;
            }
            match fs::symlink_metadata(target) {
                Ok(_) => {
                    return Err(io::Error::other(FileError::TargetExists(target.clone())));
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        if changes.is_empty() {
            return Err(io::Error::other("没有需要更改的名称"));
        }
        Ok(RenamePlan(changes))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::job::FileJob;

    #[test]
    fn links_and_snapshot_changes() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let a = root.path().join("a.txt");
        let b = root.path().join("b.txt");
        fs::write(&a, "original")?;
        fs::hard_link(&a, &b)?;
        let sources = [(a.clone(), false), (b.clone(), false)];
        let stop = AtomicBool::new(false);
        let rule = RenameRule {
            template: "{stem}_{num}".into(),
            find: String::new(),
            replace: String::new(),
            regex: false,
            start: 1,
            step: 1,
            case: LetterCase::Original,
        };
        let plan = rule.preview(&sources)?;
        std::thread::sleep(std::time::Duration::from_millis(20));
        let result = FileJob::BatchRename(plan).run();
        assert_eq!(result.undo.len(), 2);
        assert!(
            FileJob::Undo(result.undo)
                .run()
                .items
                .iter()
                .all(|item| item.result.is_ok())
        );
        let snapshot = RenameSources::capture(&sources, &stop)?;
        rule.preview_snapshot(&snapshot, &stop)?;
        stop.store(true, Relaxed);
        assert!(
            matches!(rule.preview_snapshot(&snapshot,&stop), Err(e) if e.kind()==io::ErrorKind::Interrupted)
        );
        stop.store(false, Relaxed);
        fs::rename(&a, root.path().join("old"))?;
        fs::create_dir(&a)?;
        assert!(rule.preview_snapshot(&snapshot, &stop).is_err());
        assert!(RenameSources::capture(&sources, &stop).is_err());
        Ok(())
    }

    #[test]
    fn swaps_and_rotates_conflicting_names_and_undoes() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let a = root.path().join("a.txt");
        let b = root.path().join("b.txt");
        fs::write(&a, "from-a")?;
        fs::write(&b, "from-b")?;
        // 交换计划：a.txt -> b.txt, b.txt -> a.txt
        let plan = RenamePlan(vec![
            (a.clone(), b.clone(), FileIdentity::read(&a)?),
            (b.clone(), a.clone(), FileIdentity::read(&b)?),
        ]);
        let result = FileJob::BatchRename(plan).run();
        assert!(result.items.iter().all(|item| item.result.is_ok()));
        assert_eq!(fs::read_to_string(&a)?, "from-b");
        assert_eq!(fs::read_to_string(&b)?, "from-a");
        let undone = FileJob::Undo(result.undo).run();
        assert!(undone.items.iter().all(|item| item.result.is_ok()));
        assert_eq!(fs::read_to_string(&a)?, "from-a");
        assert_eq!(fs::read_to_string(&b)?, "from-b");

        // 链式重命名：c 已存在时仍拦截，删除后 b -> c、a -> b 可正常预览并执行。
        let c = root.path().join("c.txt");
        fs::write(&c, "from-c")?;
        let sources = [(b.clone(), false), (a.clone(), false)];
        let chain = RenameRule {
            template: "{stem}".into(),
            find: "b".into(),
            replace: "c".into(),
            regex: false,
            start: 1,
            step: 1,
            case: LetterCase::Original,
        };
        assert!(chain.preview(&[(b.clone(), false)]).is_err());
        assert!(chain.preview(&sources).is_err());
        fs::remove_file(&c)?;
        let chain_plan = RenameRule {
            template: "item_{num}".into(),
            find: String::new(),
            replace: String::new(),
            regex: false,
            start: 1,
            step: 1,
            case: LetterCase::Original,
        };
        let one = root.path().join("item_1.txt");
        let two = root.path().join("item_2.txt");
        fs::write(&one, "1")?;
        fs::write(&two, "2")?;
        let plan = chain_plan.preview(&[(two.clone(), false), (one.clone(), false)])?;
        let result = FileJob::BatchRename(plan).run();
        assert!(result.items.iter().all(|item| item.result.is_ok()));
        assert_eq!(fs::read_to_string(&one)?, "2");
        assert_eq!(fs::read_to_string(&two)?, "1");
        Ok(())
    }

    #[test]
    fn preview_execute_and_undo() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let a = root.path().join("abc1.txt");
        let b = root.path().join("abc2.dir");
        fs::write(&a, "a")?;
        fs::create_dir(&b)?;
        let sources = [(a.clone(), false), (b.clone(), true)];
        let mut rule = RenameRule {
            template: "{num:03}-{stem}".into(),
            find: "abc([0-9])".into(),
            replace: "x$1".into(),
            regex: true,
            start: 5,
            step: 2,
            case: LetterCase::Upper,
        };
        let plan = rule.preview(&sources)?;
        let result = FileJob::BatchRename(plan).run();
        assert_eq!(result.undo.len(), 2);
        assert!(root.path().join("005-X1.txt").is_file());
        assert!(root.path().join("007-X2.DIR").is_dir());
        assert!(
            FileJob::Undo(result.undo)
                .run()
                .items
                .iter()
                .all(|i| i.result.is_ok())
        );
        assert!(a.exists() && b.exists());
        rule.template = "../{stem}".into();
        assert!(rule.preview(&sources).is_err());
        rule.template = "same".into();
        assert!(
            rule.preview(&[(a.clone(), false), (a.clone(), false)])
                .is_err()
        );
        let plan = rule.preview(&sources)?;
        fs::write(root.path().join("SAME.txt"), "keep")?;
        assert!(rule.preview(&sources).is_err());
        let result = FileJob::BatchRename(plan).run();
        assert!(result.items[0].result.is_err());
        assert_eq!(fs::read_to_string(root.path().join("SAME.txt"))?, "keep");
        assert_eq!(result.undo.len(), 1);
        fs::create_dir(&b)?;
        rule.template = "new".into();
        let plan = rule.preview(&[(b.clone(), true)])?;
        fs::rename(&b, root.path().join("old"))?;
        fs::create_dir(&b)?;
        assert!(FileJob::BatchRename(plan).run().items[0].result.is_err());
        assert!(b.exists());
        Ok(())
    }
}
