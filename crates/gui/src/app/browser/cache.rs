//! 最近目录缓存、读取任务与目录监听状态管理。

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicBool, AtomicU64};

use daemon::browse::{ChildCount, DirectorySnapshot, FileSort};
use daemon::job::JobResult;
use gpui_kit::Task;
use uuid::Uuid;
use vfs::DirectoryChanges;

use super::{Browser, SearchOptions};

const RECENT_DIRECTORY_LIMIT: usize = 8;
pub(super) const RECENT_ENTRY_LIMIT: usize = 20_000;

#[derive(Default)]
pub(in super::super) struct RecentDirectories(VecDeque<RecentDirectory>);

pub(super) struct RecentDirectory {
    pub(super) path: PathBuf,
    pub(super) view: CachedDirectoryView,
    pub(super) query: String,
    pub(super) options: SearchOptions,
    pub(super) show_hidden: bool,
    pub(super) sort: FileSort,
}

#[derive(Clone)]
pub(super) struct CachedDirectoryView {
    pub(super) snapshot: Arc<DirectorySnapshot>,
    pub(super) visible: Arc<Vec<usize>>,
    pub(super) counts: HashMap<usize, ChildCount>,
    pub(super) watch: Option<CachedWatch>,
}

#[derive(Clone)]
pub(super) struct CachedWatch {
    pub(super) pane_id: Uuid,
    pub(super) task: Rc<DirectoryWatchTask>,
    pub(super) revision: (u64, u64),
}

impl CachedWatch {
    pub(super) fn can_attach(&self, pane_id: Uuid) -> bool {
        self.pane_id == pane_id && !self.task.status.failed.get()
    }
}

impl RecentDirectory {
    fn matches_view(
        &self,
        path: &Path,
        query: &str,
        options: &SearchOptions,
        show_hidden: bool,
        sort: FileSort,
    ) -> bool {
        self.path == path
            && self.query == query
            && (query.is_empty() || &self.options == options)
            && self.show_hidden == show_hidden
            && self.sort == sort
    }
}

pub(in crate::app) fn job_affects_directory(
    outcome: &JobResult,
    path: &Path,
    recursive: bool,
) -> bool {
    // 失败的任务也可能已写入部分文件。
    outcome
        .items
        .iter()
        .flat_map(|item| item.source.iter().chain(&item.target))
        .any(|changed| {
            changed.parent() == Some(path)
                || path.starts_with(changed)
                || (recursive && changed.starts_with(path))
        })
}

impl RecentDirectories {
    pub(super) fn get(&mut self, path: &Path, browser: &Browser) -> Option<CachedDirectoryView> {
        let index = self.0.iter().position(|entry| {
            entry.matches_view(
                path,
                &browser.query,
                &browser.search_options,
                browser.show_hidden,
                browser.sort,
            )
        })?;
        let entry = self.0.remove(index)?;
        let result = entry.view.clone();
        self.0.push_back(entry);
        Some(result)
    }

    pub(super) fn insert(&mut self, entry: RecentDirectory) {
        self.0.retain(|cached| {
            !cached.matches_view(
                &entry.path,
                &entry.query,
                &entry.options,
                entry.show_hidden,
                entry.sort,
            )
        });
        if entry.view.snapshot.directory.entries.len() <= RECENT_ENTRY_LIMIT {
            self.0.push_back(entry);
        }
        while self.0.len() > RECENT_DIRECTORY_LIMIT
            || self
                .0
                .iter()
                .map(|entry| entry.view.snapshot.directory.entries.len())
                .sum::<usize>()
                > RECENT_ENTRY_LIMIT
        {
            self.0.pop_front();
        }
    }

    pub(in super::super) fn invalidate_job(&mut self, outcome: &JobResult) {
        self.0.retain(|entry| {
            !job_affects_directory(outcome, &entry.path, entry.options.recursive(&entry.query))
        });
    }

    pub(in super::super) fn remove_under(&mut self, root: &Path) {
        self.0.retain(|entry| !entry.path.starts_with(root));
    }
}

pub(in super::super) enum DirectoryState {
    Unavailable,
    Loading { show_message: bool },
    Ready(Arc<DirectorySnapshot>),
    Failed(String),
}

pub(super) struct ReadTask {
    pub(super) cancelled: Arc<AtomicBool>,
    pub(super) _task: Task<()>,
}

pub(super) struct DirectoryWatchTask {
    pub(super) _task: Task<()>,
    pub(super) recursive: bool,
    pub(super) ready: async_channel::Receiver<()>,
    pub(super) status: Rc<WatchStatus>,
}

#[derive(Default)]
pub(super) struct WatchStatus {
    pub(super) dirty: Cell<bool>,
    pub(super) revision: Cell<u64>,
    pub(super) events: RefCell<Option<Arc<AtomicU64>>>,
    journal: RefCell<VecDeque<DirectoryChanges>>,
    pub(super) failed: Cell<bool>,
}

impl WatchStatus {
    pub(super) fn record(&self, changes: DirectoryChanges) {
        let mut journal = self.journal.borrow_mut();
        if journal.len() == 16 {
            journal.pop_front();
        }
        journal.push_back(changes);
    }

    pub(super) fn changes_since(&self, since: u64) -> Option<(HashSet<PathBuf>, u64)> {
        let mut through = since;
        let mut paths = HashSet::new();
        for batch in self.journal.borrow().iter() {
            if batch.through <= through {
                continue;
            }
            if batch.since > through {
                return None;
            }
            through = batch.through;
            paths.extend(batch.paths.as_ref()?.iter().cloned());
            if paths.len() > 1024 {
                return None;
            }
        }
        (through > since && through == self.stamp().1).then_some((paths, through))
    }

    pub(super) fn stamp(&self) -> (u64, u64) {
        (
            self.revision.get(),
            self.events
                .borrow()
                .as_ref()
                .map_or(0, |events| events.load(Relaxed)),
        )
    }
}
