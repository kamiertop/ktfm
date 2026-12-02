use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::Relaxed;

use async_channel::{Receiver, TryRecvError};
use notify::event::ModifyKind;
use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};

/// 监听目录的直接子项。只保留一个待处理通知，避免批量操作堆积事件。
pub struct DirectoryWatch {
    _watcher: RecommendedWatcher,
    changes: Receiver<()>,
}

impl DirectoryWatch {
    /// 注册非递归目录监听，报告直接子项的变动。
    pub fn new(path: &Path) -> notify::Result<Self> {
        Self::watch(path, RecursiveMode::NonRecursive, entry_change)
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
        let (mut watcher, changes) = Self::listener(entry_change)?;
        for path in paths {
            watcher.watch(path, RecursiveMode::NonRecursive)?;
        }
        Ok(Self {
            _watcher: watcher,
            changes,
        })
    }

    fn watch(
        path: &Path,
        mode: RecursiveMode,
        relevant: impl Fn(&Event) -> bool + Send + 'static,
    ) -> notify::Result<Self> {
        let (mut watcher, changes) = Self::listener(relevant)?;
        watcher.watch(path, mode)?;
        Ok(Self {
            _watcher: watcher,
            changes,
        })
    }

    fn listener(
        relevant: impl Fn(&Event) -> bool + Send + 'static,
    ) -> notify::Result<(RecommendedWatcher, Receiver<()>)> {
        let (sender, changes) = async_channel::bounded(1);
        let watcher = RecommendedWatcher::new(
            move |event: notify::Result<Event>| {
                let refresh = match event {
                    Ok(event) => event.need_rescan() || relevant(&event),
                    Err(error) => {
                        tracing::warn!(%error, "目录监听出错");
                        true
                    }
                };
                if refresh {
                    // 队列已满说明已有刷新待处理，关闭则表示界面已离开目录。
                    let _ = sender.try_send(());
                }
            },
            Config::default().with_follow_symlinks(false),
        )?;
        Ok((watcher, changes))
    }

    /// 等待下一次变化。事件通道关闭时返回 `false`。
    pub async fn changed(&self) -> bool {
        self.changes.recv().await.is_ok()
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
    entry_change(event)
        && (show_hidden
            || event.paths.is_empty()
            || event.paths.iter().any(|path| !hidden_under(root, path)))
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
            fs::write(path.join("new-file"), "")?;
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
