use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex, PoisonError};

use async_channel::{Receiver, TryRecvError};
use notify::event::ModifyKind;
use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

const CHANGE_PATH_LIMIT: usize = 1024;

/// 一轮合并的路径变化。缺失路径表示通知不足以做逐项更新。
pub struct DirectoryChanges {
    pub since: u64,
    pub through: u64,
    pub paths: Option<HashSet<PathBuf>>,
}

type PendingChanges = Arc<Mutex<Option<DirectoryChanges>>>;

/// 监听目录的直接子项。只保留一个待处理通知，避免批量操作堆积事件。
pub struct DirectoryWatch {
    _watcher: RecommendedWatcher,
    changes: Receiver<()>,
    revision: Arc<AtomicU64>,
    pending: PendingChanges,
}

impl DirectoryWatch {
    /// 注册非递归目录监听，报告直接子项的变动。
    pub fn new(path: &Path) -> notify::Result<Self> {
        Self::watch(path, RecursiveMode::NonRecursive, browse_change)
    }

    /// 监听搜索范围，在合并事件前排除当前不可见的隐藏路径。
    pub fn for_search(
        path: &Path,
        recursive: bool,
        show_hidden: Arc<AtomicBool>,
    ) -> notify::Result<Self> {
        let root = path.to_owned();
        let mode = if recursive {
            RecursiveMode::Recursive
        } else {
            RecursiveMode::NonRecursive
        };
        Self::watch(path, mode, move |event| {
            search_entry_change(&root, show_hidden.load(Relaxed), event)
        })
    }

    /// 监听父目录中的目标文件，兼容通过 rename 替换目标文件。
    pub fn for_file(path: &Path) -> notify::Result<Self> {
        let parent = path
            .parent()
            .ok_or_else(|| notify::Error::generic("监听文件缺少父目录"))?;
        let target = path.to_owned();
        Self::watch(parent, RecursiveMode::NonRecursive, move |event| {
            !matches!(event.kind, EventKind::Access(_))
                && event.paths.iter().any(|path| path == &target)
        })
    }

    /// 单个监听器监听多个目录的下一层。注册失败时由调用方回退到轮询。
    pub fn for_directories<'a>(paths: impl IntoIterator<Item = &'a Path>) -> notify::Result<Self> {
        let (mut watcher, changes, revision, pending) = Self::listener(entry_change)?;
        for path in paths {
            watcher.watch(path, RecursiveMode::NonRecursive)?;
        }
        Ok(Self {
            _watcher: watcher,
            changes,
            revision,
            pending,
        })
    }

    fn watch(
        path: &Path,
        mode: RecursiveMode,
        relevant: impl Fn(&Event) -> bool + Send + 'static,
    ) -> notify::Result<Self> {
        let (mut watcher, changes, revision, pending) = Self::listener(relevant)?;
        watcher.watch(path, mode)?;
        Ok(Self {
            _watcher: watcher,
            changes,
            revision,
            pending,
        })
    }

    fn listener(
        relevant: impl Fn(&Event) -> bool + Send + 'static,
    ) -> notify::Result<(
        RecommendedWatcher,
        Receiver<()>,
        Arc<AtomicU64>,
        PendingChanges,
    )> {
        let (sender, changes) = async_channel::bounded(1);
        let revision = Arc::new(AtomicU64::new(0));
        let event_revision = revision.clone();
        let pending = PendingChanges::default();
        let event_pending = pending.clone();
        let watcher = RecommendedWatcher::new(
            move |event: notify::Result<Event>| {
                let paths = match event {
                    Ok(event) if event.need_rescan() => None,
                    Ok(event) if relevant(&event) => {
                        (!event.paths.is_empty()).then_some(event.paths)
                    }
                    Ok(_) => return,
                    Err(error) => {
                        tracing::warn!(%error, "目录监听出错");
                        None
                    }
                };
                {
                    let mut pending = event_pending.lock().unwrap_or_else(PoisonError::into_inner);
                    let since = event_revision.fetch_add(1, Relaxed);
                    let batch = pending.get_or_insert_with(|| DirectoryChanges {
                        since,
                        through: since,
                        paths: Some(HashSet::new()),
                    });
                    batch.through = since + 1;
                    batch.paths = match (batch.paths.take(), paths) {
                        (Some(mut accumulated), Some(paths)) => {
                            accumulated.extend(paths);
                            (accumulated.len() <= CHANGE_PATH_LIMIT).then_some(accumulated)
                        }
                        _ => None,
                    };
                }
                // 唤醒与路径负载分开，重复通知仍只占一个槽位。
                let _ = sender.try_send(());
            },
            Config::default().with_follow_symlinks(false),
        )?;
        Ok((watcher, changes, revision, pending))
    }

    /// 接收事件时立即推进的版本，用于判断目录快照能否跳过复查。
    #[must_use]
    pub fn event_revision(&self) -> Arc<AtomicU64> {
        self.revision.clone()
    }

    /// 等待下一次变化。事件通道关闭时返回 `false`。
    pub async fn changed(&self) -> bool {
        self.changes.recv().await.is_ok()
    }

    /// 取走已经合并的路径和对应监听版本。
    pub fn take_changes(&self) -> Option<DirectoryChanges> {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// 清掉已合并到本轮刷新的一个待处理通知。
    pub fn coalesce(&self) {
        match self.changes.try_recv() {
            Ok(()) | Err(TryRecvError::Empty | TryRecvError::Closed) => {}
        }
    }
}

/// 判断根目录下的任一相对路径段是否隐藏。
pub fn hidden_under(root: &Path, path: &Path) -> bool {
    path.strip_prefix(root).is_ok_and(|relative| {
        relative
            .components()
            .any(|part| part.as_os_str().as_encoded_bytes().starts_with(b"."))
    })
}

fn search_entry_change(root: &Path, show_hidden: bool, event: &Event) -> bool {
    browse_change(event)
        && (show_hidden
            || event.paths.is_empty()
            || event.paths.iter().any(|path| !hidden_under(root, path)))
}

fn browse_change(event: &Event) -> bool {
    // 标签页保留快照时也要发现文件被原地改写，读取预览产生的访问事件仍忽略。
    !matches!(event.kind, EventKind::Access(_))
}

fn entry_change(event: &Event) -> bool {
    !matches!(
        event.kind,
        EventKind::Access(_) | EventKind::Modify(ModifyKind::Data(_) | ModifyKind::Metadata(_))
    )
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};
    use std::{fs, thread};

    use super::*;

    #[test]
    fn search_watch_filters_hidden_paths_but_keeps_renames_across_the_boundary() {
        use notify::event::{CreateKind, RenameMode};

        let root = Path::new("/root/.search-root");
        let hidden = root.join(".cache/deeper/file");
        let visible = root.join("folder/file");
        let create = Event::new(EventKind::Create(CreateKind::File)).add_path(hidden.clone());
        assert!(!search_entry_change(root, false, &create));
        assert!(search_entry_change(root, true, &create));

        let rename = Event::new(EventKind::Modify(ModifyKind::Name(RenameMode::Both)))
            .add_path(hidden)
            .add_path(visible);
        assert!(search_entry_change(root, false, &rename));
    }

    #[test]
    fn recursive_watch_reports_external_creation_in_nested_directory()
    -> Result<(), Box<dyn std::error::Error>> {
        let path = std::env::temp_dir().join(format!(
            "ktfm-test-recursive-directory-watch-{}",
            std::process::id()
        ));
        fs::create_dir_all(path.join("child/deeper"))?;
        let result = (|| {
            let watch = DirectoryWatch::for_search(&path, true, Arc::new(AtomicBool::new(false)))?;
            fs::write(path.join("child/deeper/new-file"), "")?;
            wait_for_change(&watch)
        })();
        fs::remove_dir_all(path)?;
        result
    }

    #[test]
    fn detects_external_creation() -> Result<(), Box<dyn std::error::Error>> {
        let path =
            std::env::temp_dir().join(format!("ktfm-test-directory-watch-{}", std::process::id()));
        fs::create_dir(&path)?;
        let result = (|| {
            let watch = DirectoryWatch::new(&path)?;
            let file = path.join("new-file");
            fs::write(&file, "")?;
            wait_for_change(&watch)?;
            let batch = watch.take_changes().expect("应保留变更路径");
            assert_eq!(batch.since, 0);
            assert!(batch.through <= watch.event_revision().load(Relaxed));
            assert!(batch.paths.is_some_and(|paths| paths.contains(&file)));
            Ok(())
        })();
        fs::remove_dir_all(path)?;
        result
    }

    #[test]
    fn directory_watch_detects_a_file_rewritten_in_place() -> Result<(), Box<dyn std::error::Error>>
    {
        let path = std::env::temp_dir().join(format!(
            "ktfm-test-directory-rewrite-{}",
            std::process::id()
        ));
        fs::create_dir(&path)?;
        let result = (|| {
            let file = path.join("video.mp4");
            fs::write(&file, "old")?;
            let watch = DirectoryWatch::new(&path)?;
            fs::write(&file, "updated")?;
            wait_for_change(&watch)
        })();
        fs::remove_dir_all(path)?;
        result
    }

    #[test]
    fn detects_changes_in_the_second_watched_directory() -> Result<(), Box<dyn std::error::Error>> {
        let root = std::env::temp_dir().join(format!(
            "ktfm-test-directory-watch-batch-{}",
            std::process::id()
        ));
        let first = root.join("first");
        let second = root.join("second");
        fs::create_dir_all(&first)?;
        fs::create_dir(&second)?;
        let result = (|| {
            let watch = DirectoryWatch::for_directories([first.as_path(), second.as_path()])?;
            fs::write(second.join("new-file"), "")?;
            wait_for_change(&watch)
        })();
        fs::remove_dir_all(root)?;
        result
    }

    #[test]
    fn detects_atomic_replacement_of_watched_file() -> Result<(), Box<dyn std::error::Error>> {
        let dir = std::env::temp_dir().join(format!("ktfm-test-file-watch-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let result = (|| {
            let target = dir.join("workspace.toml");
            let temporary = dir.join("workspace.tmp");
            fs::write(&target, "old")?;
            let watch = DirectoryWatch::for_file(&target)?;
            fs::write(&temporary, "new")?;
            fs::rename(temporary, target)?;
            wait_for_change(&watch)
        })();
        fs::remove_dir_all(dir)?;
        result
    }

    fn wait_for_change(watch: &DirectoryWatch) -> Result<(), Box<dyn std::error::Error>> {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match watch.changes.try_recv() {
                Ok(()) => return Ok(()),
                Err(TryRecvError::Empty) if Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(error) => return Err(error.into()),
            }
        }
    }
}
