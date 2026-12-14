use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use gpui_kit::{AppContext, Context, Entity, Global};
use settings::config::bookmark::Bookmarks;
use settings::config::tab::Session;
use settings::config::view::RecentConfig;
use settings::config::workspace::{RecentEntry, SavedPath, Workspace};

use vfs::DirectoryWatch;

use super::App;
use super::preferences::ActivePreferences;

pub(super) struct Recent {
    pub items: Vec<RecentEntry>,
    config: RecentConfig,
}
impl Global for Recent {}
impl Recent {
    pub fn new(mut items: Vec<RecentEntry>, config: RecentConfig) -> Self {
        items.truncate(if config.enabled { config.capacity() } else { 0 });
        Self { items, config }
    }
}

// 只在持有工作区锁时把增量合并到最新记录，避免其他实例的清空操作被旧快照覆盖。
enum RecentEdit {
    Visit(RecentEntry, usize),
    Remove(HashSet<PathBuf>),
    Trim(usize),
    Clear,
}
impl RecentEdit {
    fn apply(&self, items: &mut Vec<RecentEntry>) {
        match self {
            Self::Visit(item, limit) => {
                items.retain(|old| old.path() != item.path());
                items.insert(0, item.clone());
                items.truncate(*limit);
            }
            Self::Remove(paths) => items.retain(|item| !paths.contains(item.path())),
            Self::Trim(limit) => items.truncate(*limit),
            Self::Clear => items.clear(),
        }
    }
}
impl App {
    pub(super) fn sync_recent_config(&mut self, cx: &mut Context<Self>) {
        let config = cx.global::<ActivePreferences>().0.view.recent;
        let old = cx.global::<Recent>().config;
        if config == old {
            return;
        }
        cx.global_mut::<Recent>().config = config;
        if old.enabled && !config.enabled {
            Self::edit_recent(RecentEdit::Clear, cx);
        } else if config.enabled && old.capacity() != config.capacity() {
            Self::edit_recent(RecentEdit::Trim(config.capacity()), cx);
        }
    }

    pub(super) fn remember_recent(path: PathBuf, directory: bool, cx: &mut Context<Self>) {
        let config = cx.global::<ActivePreferences>().0.view.recent;
        if config.enabled {
            Self::edit_recent(
                RecentEdit::Visit(
                    RecentEntry::Known {
                        path: SavedPath(path),
                        directory,
                    },
                    config.capacity(),
                ),
                cx,
            );
        }
    }

    pub(super) fn remove_selected_recent(&self, cx: &mut Context<Self>) {
        let paths: HashSet<_> = self
            .pane()
            .browser
            .selected_entries()
            .map(|entry| entry.path.clone())
            .collect();
        if !paths.is_empty() {
            Self::edit_recent(RecentEdit::Remove(paths), cx);
        }
    }

    fn edit_recent(edit: RecentEdit, cx: &mut Context<Self>) {
        edit.apply(&mut cx.global_mut::<Recent>().items);
        let writer = cx.global::<WorkspaceWriter>().clone();
        let mut queue = writer.0.queue.lock().expect("会话保存队列的互斥锁不应中毒");
        if matches!(edit, RecentEdit::Clear) {
            queue.recent.clear();
        }
        queue.recent.push(edit);
        let start = !std::mem::replace(&mut queue.running, true);
        drop(queue);
        if start {
            writer.start(cx);
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct WorkspaceWriter(Arc<Writer>);

impl Global for WorkspaceWriter {}

#[derive(Default)]
struct Writer {
    queue: Mutex<Queue>,
    idle: Condvar,
    bookmark_revision: AtomicU64,
    bookmark_writes: AtomicU64,
}

#[derive(Default)]
struct Queue {
    pending: Option<Session>,
    recent: Vec<RecentEdit>,
    running: bool,
    write_after: Option<Instant>,
    error: Option<String>,
}

impl WorkspaceWriter {
    pub(super) fn change_bookmarks(
        &self,
        change: impl FnOnce(&mut Bookmarks),
    ) -> settings::Result<Bookmarks> {
        Workspace::update(|workspace| change(&mut workspace.bookmarks))
            .map(|workspace| workspace.bookmarks)
    }

    pub(super) fn begin_bookmark_update(&self) {
        self.0.bookmark_writes.fetch_add(1, Relaxed);
    }

    pub(super) fn finish_bookmark_update(&self) {
        self.0.bookmark_writes.fetch_sub(1, Relaxed);
        self.0.bookmark_revision.fetch_add(1, Relaxed);
    }

    pub(super) fn watch_bookmarks(&self, bookmarks: &Entity<Bookmarks>, cx: &mut Context<App>) {
        let watch = Workspace::path()
            .map_err(anyhow::Error::from)
            .and_then(|path| {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                Ok(DirectoryWatch::for_file(&path)?)
            });
        let watch = match watch {
            Ok(watch) => watch,
            Err(error) => {
                tracing::warn!(%error, "无法监听书签更新");
                return;
            }
        };
        let writer = self.clone();
        let bookmarks = bookmarks.downgrade();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |_, cx| {
            // 注册后先补读一次，覆盖启动时读取和注册监听之间的变更。
            loop {
                let revision = writer.0.bookmark_revision.load(Relaxed);
                if writer.0.bookmark_writes.load(Relaxed) != 0 {
                    executor.timer(Duration::from_millis(20)).await;
                    continue;
                }
                let result = executor.spawn(async { Workspace::load() }).await;
                let updated = cx.update(|cx| {
                    bookmarks.update(cx, |bookmarks, cx| {
                        // 后台读取期间若本进程完成了写入，丢弃旧快照并重读。
                        if writer.0.bookmark_revision.load(Relaxed) != revision
                            || writer.0.bookmark_writes.load(Relaxed) != 0
                        {
                            return false;
                        }
                        match result {
                            Ok(workspace) if *bookmarks != workspace.bookmarks => {
                                *bookmarks = workspace.bookmarks;
                                cx.notify();
                            }
                            Err(error) => tracing::warn!(%error, "无法同步书签"),
                            _ => {}
                        }
                        true
                    })
                });
                match updated {
                    Ok(false) => continue,
                    Ok(true) => {}
                    Err(_) => break,
                }
                if !watch.changed().await {
                    break;
                }
                executor.timer(Duration::from_millis(80)).await;
                watch.coalesce();
            }
        })
        .detach();
    }

    pub(super) fn save_session(&self, session: Session, cx: &mut Context<App>) {
        if !self.enqueue_session(session) {
            return;
        }
        self.start(cx);
    }

    fn start(&self, cx: &mut Context<App>) {
        let writer = self.clone();
        let save = cx.background_spawn(async move { writer.drain() });
        cx.spawn(async move |view, cx| {
            if save.await {
                let _ = view.update(cx, |_, cx| cx.notify());
            }
        })
        .detach();
    }

    fn enqueue_session(&self, session: Session) -> bool {
        let mut queue = self.0.queue.lock().expect("会话保存队列的互斥锁不应中毒");
        // 写盘期间只留下最新的会话快照。
        queue.pending = Some(session);
        queue.write_after = Some(Instant::now() + Duration::from_millis(250));
        !std::mem::replace(&mut queue.running, true)
    }

    pub(super) fn session_error(&self) -> Option<String> {
        self.0
            .queue
            .lock()
            .expect("会话保存队列的互斥锁不应中毒")
            .error
            .clone()
    }

    pub(super) fn flush(&self) {
        // 退出时等待最后一个快照落盘，后台线程不依赖 GPUI 主线程。
        let mut queue = self.0.queue.lock().expect("会话保存队列的互斥锁不应中毒");
        queue.write_after = None;
        self.0.idle.notify_all();
        drop(
            self.0
                .idle
                .wait_while(queue, |queue| queue.running)
                .expect("会话保存队列的互斥锁不应中毒"),
        );
    }

    fn drain(&self) -> bool {
        let mut status_changed = false;
        loop {
            let (session, recent) = {
                let mut queue = self.0.queue.lock().expect("会话保存队列的互斥锁不应中毒");
                // 连续切换期间合并快照，应用退出时则直接提交最后一次保存。
                while let Some(delay) = queue
                    .write_after
                    .and_then(|when| when.checked_duration_since(Instant::now()))
                {
                    queue = self
                        .0
                        .idle
                        .wait_timeout(queue, delay)
                        .expect("会话保存队列的互斥锁不应中毒")
                        .0;
                }
                queue.write_after = None;
                if queue.pending.is_none() && queue.recent.is_empty() {
                    queue.running = false;
                    self.0.idle.notify_all();
                    return status_changed;
                }
                (queue.pending.take(), std::mem::take(&mut queue.recent))
            };
            tracing::debug!(target: "ktfm_perf", "写入标签页会话");
            let error = Workspace::update(move |workspace| {
                if let Some(session) = session {
                    workspace.session = session;
                }
                for edit in recent {
                    edit.apply(&mut workspace.recent);
                }
            })
            .err()
            .map(|error| format!("保存工作区失败：{error}"));
            if let Some(error) = &error {
                tracing::error!("{error}");
            }
            let mut queue = self.0.queue.lock().expect("会话保存队列的互斥锁不应中毒");
            status_changed |= queue.error != error;
            queue.error = error;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn recent_history_requires_explicit_opt_in() {
        let items = vec![RecentEntry::Legacy(SavedPath("/previous".into()))];
        let config = RecentConfig::default();
        assert!(!config.enabled);
        assert_eq!(
            Recent::new(items.clone(), config).items,
            Vec::<RecentEntry>::new()
        );
        let enabled = RecentConfig {
            enabled: true,
            ..config
        };
        assert_eq!(Recent::new(items, enabled).items.len(), 1);
    }

    #[test]
    fn recency_is_unique_and_bounded() {
        let mut entries = Vec::new();
        let visit =
            |n: usize| RecentEdit::Visit(RecentEntry::Legacy(SavedPath(n.to_string().into())), 20);
        for n in 0..23 {
            visit(n).apply(&mut entries);
        }
        visit(7).apply(&mut entries);
        assert_eq!(entries.len(), 20);
        assert_eq!(entries[0].path(), PathBuf::from("7"));
        assert_eq!(entries[1].path(), PathBuf::from("22"));
        RecentEdit::Clear.apply(&mut entries);
        visit(1).apply(&mut entries);
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn removes_only_selected_recent_paths_and_preserves_order() {
        let mut entries = vec![
            RecentEntry::Legacy(SavedPath("/a/file".into())),
            RecentEntry::Legacy(SavedPath("/b/file".into())),
            RecentEntry::Known {
                path: SavedPath("/a".into()),
                directory: true,
            },
            RecentEntry::Legacy(SavedPath("/a/other".into())),
        ];
        let remove = RecentEdit::Remove(HashSet::from([
            PathBuf::from("/a/file"),
            PathBuf::from("/a"),
        ]));
        remove.apply(&mut entries);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].path(), PathBuf::from("/b/file"));
        assert_eq!(entries[1].path(), PathBuf::from("/a/other"));
    }

    #[test]
    fn pending_session_replaces_older_snapshots_without_starting_another_writer() {
        let writer = WorkspaceWriter::default();
        let session = |id| Session {
            tabs: Vec::new(),
            active: Some(id),
            ..Session::default()
        };
        let first = Uuid::new_v4();
        let latest = Uuid::new_v4();
        assert!(writer.enqueue_session(session(first)));
        assert!(!writer.enqueue_session(session(latest)));

        let queue = writer.0.queue.lock().unwrap();
        assert_eq!(
            queue.pending.as_ref().and_then(|session| session.active),
            Some(latest)
        );
    }
}
