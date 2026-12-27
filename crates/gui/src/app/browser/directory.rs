//! 恢复目录视图，协调监听、分批读取与快照提交。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

use daemon::browse::{ChildCount, DirectorySnapshot, FileSort, ReadSource, SearchMatcher};
use gpui_kit::{AppContext, Context, Window};
use settings::config::tab::Location;
use uuid::Uuid;
use vfs::{DirectoryChanges, DirectoryWatch};

use super::RECENT_ENTRY_LIMIT;
use super::{
    App, CachedDirectoryView, CachedWatch, DirectoryState, DirectoryWatchTask, FilterPhase,
    ReadTask, RecentDirectory, SearchOptions, SnapshotCoverage, SortScope, WatchStatus, search,
};

const CACHED_REFRESH_DELAY: Duration = Duration::from_millis(220);

fn should_publish(len: usize, next: usize, elapsed: Duration) -> bool {
    elapsed >= Duration::from_millis(120) || (len >= next && elapsed >= Duration::from_millis(16))
}

struct DirectoryReadResult {
    snapshot: DirectorySnapshot,
    visible: Vec<usize>,
    counts: Option<HashMap<usize, ChildCount>>,
    query: String,
}

struct DirectoryReadView {
    opening: bool,
    request: Arc<AtomicBool>,
    watch_revision: Option<(u64, u64)>,
    directory_path: Option<PathBuf>,
    show_hidden: bool,
    sort: FileSort,
    options: SearchOptions,
}

impl App {
    pub(in crate::app) fn remember_directory_view(&mut self) {
        let Some(path) = self.location().map(Path::to_owned) else {
            return;
        };
        let browser = &self.pane().browser;
        let DirectoryState::Ready(snapshot) = &browser.state else {
            return;
        };
        if browser.filtering != FilterPhase::Idle
            || browser.coverage == SnapshotCoverage::Partial
            || browser.search_error().is_some()
            || snapshot.directory.entries.len() > RECENT_ENTRY_LIMIT
        {
            return;
        }
        let cached = RecentDirectory {
            path,
            view: CachedDirectoryView {
                snapshot: snapshot.clone(),
                visible: browser.visible.clone(),
                counts: browser.child_counts.clone(),
                watch: browser.directory_watch.as_ref().and_then(|task| {
                    let revision = browser.validated_watch_revision?;
                    (browser.query.is_empty() && !task.recursive).then(|| CachedWatch {
                        pane_id: self.pane().id,
                        task: task.clone(),
                        revision,
                    })
                }),
            },
            query: browser.query.clone(),
            options: browser.search_options.clone(),
            show_hidden: browser.show_hidden,
            sort: browser.sort,
        };
        self.recent_directories.insert(cached);
    }

    pub(in crate::app) fn load_directory(&mut self, _window: &Window, cx: &mut Context<Self>) {
        self.open_directory_snapshot(true, cx);
    }
    pub(in crate::app) fn reload_directory(&mut self, cx: &mut Context<Self>) {
        self.open_directory_snapshot(false, cx);
    }
    fn open_directory_snapshot(&mut self, allow_cache: bool, cx: &mut Context<Self>) {
        self.thumbnails.release_pane(self.pane().id);
        let source = self.read_source(cx);
        let tag_pending = matches!(source, Some(ReadSource::MissingTag))
            .then(|| self.tag_state.read(cx))
            .filter(|state| state.loaded_tags().is_none())
            .map(|state| match state.load_error() {
                Some(error) => DirectoryState::Failed(error.to_owned()),
                None => DirectoryState::Loading { show_message: true },
            });
        let browser = &mut self.pane_mut().browser;
        browser.switch_sort_scope(match source {
            Some(ReadSource::Recent(_)) => SortScope::Recent,
            Some(ReadSource::Trash) => SortScope::Trash,
            _ => SortScope::Directory,
        });
        browser.reset_entries();
        browser.search_base = None;
        browser.search_origin = browser
            .pane_restore
            .as_mut()
            .and_then(|saved| saved.before_search.take());
        browser.directory_watch = None;
        browser.filtering = FilterPhase::Idle;
        browser.clear_selection();
        browser.action_error = None;
        let Some(source) = source else {
            browser.state = DirectoryState::Unavailable;
            cx.notify();
            return;
        };

        if let Some(state) = tag_pending {
            browser.state = state;
            cx.notify();
            return;
        }
        browser.state = DirectoryState::Loading {
            show_message: false,
        };
        if let ReadSource::Directory(path) = &source {
            if allow_cache && self.restore_cached_directory(path) {
                Self::remember_recent(path.clone(), true, cx);
                tracing::debug!(target: "ktfm_perf", cache = "hit", "恢复目录视图");
                let browser = &self.pane().browser;
                if browser.directory_watch.as_ref().is_some_and(|watch| {
                    browser.validated_watch_revision == Some(watch.status.stamp())
                }) {
                    cx.notify();
                } else {
                    self.watch_directory(path, cx);
                    self.defer_cached_refresh(cx);
                }
                return;
            }
            tracing::debug!(target: "ktfm_perf", cache = "miss", "恢复目录视图");
            if self.recursive_search() {
                self.start_directory_search(search::SearchUpdate::Navigation, cx);
                return;
            }
            self.watch_directory(path, cx);
        } else if matches!(source, ReadSource::Trash | ReadSource::TrashFolder { .. }) {
            self.watch_trash(cx);
        }
        self.read_snapshot(source, None, cx);
    }

    pub(super) fn restore_cached_directory(&mut self, path: &Path) -> bool {
        if let Some(view) = self.recent_directories.get(
            path,
            &self.tabs[self.active_tab].panes[self.pane_target].browser,
        ) {
            self.replace_snapshot(view.snapshot, view.visible, Some(view.counts));
            let pane = self.pane_mut();
            if pane.browser.directory_watch.is_none()
                && let Some(watch) = view.watch.filter(|watch| watch.can_attach(pane.id))
            {
                pane.browser.validated_watch_revision = Some(watch.revision);
                pane.browser.directory_watch = Some(watch.task);
            }
            true
        } else {
            false
        }
    }

    pub(in crate::app) fn defer_cached_refresh(&mut self, cx: &mut Context<Self>) {
        let pane = self.pane_mut();
        let pane_id = pane.id;
        let timer = cx.background_executor().timer(CACHED_REFRESH_DELAY);
        // 先让缓存画面和输入响应稳定下来，快速切走时取消本轮复查。
        pane.browser.cached_refresh = Some(cx.spawn(async move |app, cx| {
            timer.await;
            let _ = app.update(cx, |app, cx| {
                app.with_pane(pane_id, |app| {
                    app.pane_mut().browser.cached_refresh = None;
                    app.refresh_watched_directory(cx);
                });
            });
        }));
        cx.notify();
    }

    pub(super) fn watch_directory(&mut self, path: &Path, cx: &mut Context<Self>) {
        let recursive = self.recursive_search() && self.pane().browser.search_error().is_none();
        let pane = self.pane_mut();
        if pane
            .browser
            .directory_watch
            .as_ref()
            .is_some_and(|watch| watch.recursive == recursive && !watch.status.failed.get())
        {
            return;
        }
        let pane_id = pane.id;
        let path = path.to_owned();
        let show_hidden = pane.browser.watch_show_hidden.clone();
        let executor = cx.background_executor().clone();
        let (watch_started, ready) = async_channel::bounded(1);
        let status = Rc::new(WatchStatus::default());
        let watched = status.clone();
        let task = cx.spawn(async move |this, cx| {
            let watch = executor
                .spawn(async move {
                    if recursive {
                        match DirectoryWatch::for_search(&path, true, show_hidden.clone()) {
                            Ok(watch) => return Ok(watch),
                            Err(error) => tracing::warn!(%error, "无法递归监听搜索目录"),
                        }
                        return DirectoryWatch::for_search(&path, false, show_hidden);
                    }
                    DirectoryWatch::new(&path)
                })
                .await;
            let watch = match watch {
                Ok(watch) => {
                    watched.events.replace(Some(watch.event_revision()));
                    watch_started.close();
                    watch
                }
                Err(error) => {
                    tracing::warn!(%error, "无法监听目录");
                    watched.failed.set(true);
                    watch_started.close();
                    return;
                }
            };
            while watch.changed().await {
                // 合并复制、解压等短时间内连续产生的文件系统事件。
                executor.timer(Duration::from_millis(100)).await;
                watch.coalesce();
                let Some(changes) = watch.take_changes() else {
                    continue;
                };
                if this
                    .update(cx, |this, cx| {
                        this.directory_watch_changed(pane_id, &watched, Some(changes), cx)
                    })
                    .ok()
                    .flatten()
                    .is_none()
                {
                    break;
                }
            }
            watched.failed.set(true);
        });
        pane.browser.validated_watch_revision = None;
        pane.browser.directory_watch = Some(Rc::new(DirectoryWatchTask {
            _task: task,
            recursive,
            ready,
            status,
        }));
    }

    fn directory_watch_changed(
        &mut self,
        pane_id: Uuid,
        status: &Rc<WatchStatus>,
        changes: Option<DirectoryChanges>,
        cx: &mut Context<Self>,
    ) -> Option<()> {
        status.revision.set(status.revision.get() + 1);
        if let Some(changes) = changes {
            status.record(changes);
        }
        if self.tabs.iter().any(|tab| {
            tab.panes
                .iter()
                .any(|pane| pane.id == pane_id && pane.navigation.suspended)
        }) {
            status.dirty.set(true);
            return Some(());
        }
        self.with_pane(pane_id, |this| {
            let active = this
                .pane()
                .browser
                .directory_watch
                .as_ref()
                .is_some_and(|watch| Rc::ptr_eq(&watch.status, status));
            // 隐藏的标签页仅记下变更，重新显示时才校对快照。
            status.dirty.set(!active);
            if !active {
                return;
            }
            this.refresh_watched_directory(cx);
        })
    }

    fn refresh_watched_directory(&mut self, cx: &mut Context<Self>) {
        let browser = &self.pane().browser;
        if let Some(path) = self.location()
            && let Some(watch) = browser.directory_watch.as_ref()
            && !watch.status.failed.get()
            && let Some((_, observed)) = browser.validated_watch_revision
            && browser.query.is_empty()
            && browser.read_task.is_none()
            && browser.cached_refresh.is_none()
            && browser.coverage == SnapshotCoverage::Complete
            && browser.filtering == FilterPhase::Idle
            && browser
                .snapshot()
                .is_some_and(|snapshot| snapshot.directory.read_errors == 0)
            && let Some((paths, through)) = watch.status.changes_since(observed)
            && paths.iter().all(|entry| entry.parent() == Some(path))
        {
            self.read_snapshot(
                ReadSource::Directory(path.to_owned()),
                Some((paths, through)),
                cx,
            );
        } else {
            self.refresh_directory(cx);
        }
    }

    fn watch_trash(&mut self, cx: &mut Context<Self>) {
        let folder = match self.current_location() {
            Some(Location::TrashFolder { root, relative, .. }) => {
                Some((root.0.clone(), relative.0.clone()))
            }
            _ => None,
        };
        let pane = self.pane_mut();
        let pane_id = pane.id;
        let executor = cx.background_executor().clone();
        let (started, ready) = async_channel::bounded(1);
        let status = Rc::new(WatchStatus::default());
        let watched = status.clone();
        let task = cx.spawn(async move |this, cx| {
            let stamp = move || {
                let trash = sys::trash::Trash::open().ok()?;
                let modified = folder.as_ref().and_then(|(root, relative)| {
                    let path = trash.directory(root, relative).ok()?;
                    path.metadata().ok()?.modified().ok()
                });
                Some((trash.stamp(), modified))
            };
            let mut previous = executor
                .spawn({
                    let stamp = stamp.clone();
                    async move { stamp() }
                })
                .await;
            started.close();
            loop {
                // 回收站可能分布在新挂载的卷上，也可能尚未创建。
                executor.timer(Duration::from_secs(2)).await;
                let next = executor
                    .spawn({
                        let stamp = stamp.clone();
                        async move { stamp() }
                    })
                    .await;
                if next != previous {
                    previous = next;
                    if this
                        .update(cx, |this, cx| {
                            this.directory_watch_changed(pane_id, &watched, None, cx)
                        })
                        .ok()
                        .flatten()
                        .is_none()
                    {
                        break;
                    }
                }
            }
        });
        pane.browser.validated_watch_revision = None;
        pane.browser.directory_watch = Some(Rc::new(DirectoryWatchTask {
            _task: task,
            recursive: false,
            ready,
            status,
        }));
    }

    pub(in crate::app) fn refresh_after_file_operation(
        &mut self,
        changes: Option<HashSet<PathBuf>>,
        cx: &mut Context<Self>,
    ) {
        let path = self.location().map(Path::to_owned);
        let browser = &mut self.pane_mut().browser;
        let watch = browser.directory_watch.as_ref();
        if let Some(watch) = watch {
            watch.status.revision.set(watch.status.revision.get() + 1);
        }
        if let (Some(path), Some(mut changes), Some((_, through)), Some(watch)) =
            (path, changes, browser.validated_watch_revision, watch)
            && browser.query.is_empty()
            && !watch.status.failed.get()
            && !watch.status.dirty.get()
            && browser.read_task.is_none()
            && browser.cached_refresh.is_none()
            && browser.coverage == SnapshotCoverage::Complete
            && browser.filtering == FilterPhase::Idle
            && browser
                .snapshot()
                .is_some_and(|snapshot| snapshot.directory.read_errors == 0)
            && !changes.iter().any(|changed| path.starts_with(changed))
        {
            changes.retain(|changed| changed.parent() == Some(path.as_path()));
            if !changes.is_empty() {
                // 保留旧监听版本，稍后仍会处理可能同时出现的外部事件。
                self.read_snapshot(ReadSource::Directory(path), Some((changes, through)), cx);
                return;
            }
        }
        browser.read_task = None;
        browser.refresh_pending = false;
        self.refresh_directory(cx);
    }

    fn read_source(&self, cx: &Context<Self>) -> Option<ReadSource> {
        self.current_location().map(|location| match location {
            Location::Directory { path } => ReadSource::Directory(path.0.clone()),
            Location::Recent => ReadSource::Recent(
                cx.global::<crate::app::workspace::Recent>()
                    .items
                    .iter()
                    .map(|item| item.path().to_owned())
                    .collect(),
            ),
            Location::Trash => ReadSource::Trash,
            Location::TrashFolder { root, relative, .. } => ReadSource::TrashFolder {
                root: root.0.clone(),
                relative: relative.0.clone(),
            },
            Location::Tag { id } => self
                .tags(cx)
                .get(*id)
                .map_or(ReadSource::MissingTag, |tag| {
                    ReadSource::Tag(tag.paths.iter().map(|path| path.0.clone()).collect())
                }),
        })
    }

    pub(in crate::app) fn refresh_directory(&mut self, cx: &mut Context<Self>) {
        self.pane_mut().browser.cached_refresh = None;
        if self.pane().browser.read_task.is_some() {
            self.pane_mut().browser.refresh_pending = true;
            return;
        }
        let Some(source) = self.read_source(cx) else {
            return;
        };
        if let ReadSource::Directory(path) = &source {
            self.watch_directory(path, cx);
        }
        if self.recursive_search() {
            self.refresh_directory_search(cx);
        } else {
            self.read_snapshot(source, None, cx);
        }
    }

    fn read_snapshot(
        &mut self,
        source: ReadSource,
        changes: Option<(HashSet<PathBuf>, u64)>,
        cx: &mut Context<Self>,
    ) {
        let pane_id = self.pane().id;

        let directory_path = match &source {
            ReadSource::Directory(path) => Some(path.clone()),
            _ => None,
        };
        let pane = self.pane_mut();
        let browser = &mut pane.browser;
        let snapshot_revision = browser.snapshot_revision;
        let show_loading_later = matches!(
            browser.state,
            DirectoryState::Loading {
                show_message: false
            }
        );
        let cancelled = Arc::new(AtomicBool::new(false));
        let read_cancelled = cancelled.clone();
        let request = cancelled.clone();
        let progressive = matches!(browser.state, DirectoryState::Loading { .. })
            && browser.query.is_empty()
            && directory_path.is_some();
        let (send, batches) = async_channel::bounded(1);
        let query = browser.query.clone();
        let options = browser.search_options.clone();
        let matcher = browser.matcher.as_ref().ok().map(SearchMatcher::name);
        let sort = browser.sort;
        let previous_counts = browser.child_counts_for_sort(sort);
        let previous_snapshot = match &browser.state {
            DirectoryState::Ready(snapshot)
                if browser.filtering == FilterPhase::Idle
                    && browser.coverage == SnapshotCoverage::Complete =>
            {
                Some(snapshot.clone())
            }
            _ => None,
        };
        let show_hidden = browser.show_hidden;
        let watch_revision = browser.directory_watch.as_ref().map(|watch| {
            let (dispatch, events) = watch.status.stamp();
            (
                dispatch,
                changes.as_ref().map_or(events, |(_, through)| *through),
            )
        });
        let watch_ready = browser
            .directory_watch
            .as_ref()
            .map(|watch| watch.ready.clone());
        let started = std::time::Instant::now();
        let last_progress = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let heartbeat = last_progress.clone();
        let read = cx.background_spawn(async move {
            if let Some(ready) = watch_ready {
                // 先注册监听再读快照，避免两者之间的变更漏报。
                let _ = ready.recv().await;
            }
            let updated = if let (Some((paths, _)), Some(previous)) =
                (changes, previous_snapshot.as_ref())
            {
                let updated = vfs::update_directory(&previous.directory, paths, || read_cancelled.load(Relaxed));
                tracing::debug!(target: "ktfm_perf", incremental = updated.is_ok(), "应用目录路径变更");
                updated.ok()
            } else {
                None
            };
            let directory = match (updated, source) {
                (Some(directory), _) => directory,
                (None, ReadSource::Directory(path)) if progressive => {
                    let mut last_published: Option<std::time::Instant> = None;
                    let mut next_publish = 100;
                    vfs::read_directory_progressively(
                        &path,
                        || {
                            heartbeat.store(started.elapsed().as_secs(), Relaxed);
                            read_cancelled.load(Relaxed)
                        },
                        |batch| {
                            // 首批立即显示，之后按条目数倍增；慢目录每次收到进度时检查等待上限。
                            if send.is_empty()
                                && !read_cancelled.load(Relaxed)
                                && last_published.is_none_or(|last| should_publish(batch.entries.len(), next_publish, last.elapsed()))
                            {
                                next_publish = batch.entries.len().saturating_mul(2);
                                let mut batch = batch.clone();
                                batch.sort_entries();
                                let snapshot = DirectorySnapshot::new(batch);
                                let visible = snapshot.visible_entries(
                                    matcher.as_ref(), show_hidden, sort, &HashMap::new(), &read_cancelled,
                                );
                                let _ = send.try_send((Arc::new(snapshot), visible));
                                last_published = Some(std::time::Instant::now());
                            }
                        },
                    )?
                }
                (None, source) => DirectorySnapshot::read_entries(source, &read_cancelled)?,
            };
            if previous_snapshot.is_some_and(|previous| previous.directory == directory) {
                return Ok(None);
            }
            let directory = DirectorySnapshot::new(directory);
            let counts = previous_counts
                .map(|(previous, counts)| directory.remap_child_counts(&previous, &counts));
            let visible = directory.visible_entries(
                matcher.as_ref(),
                show_hidden,
                sort,
                counts.as_ref().unwrap_or(&HashMap::new()),
                &read_cancelled,
            );
            Ok(Some(DirectoryReadResult {
                snapshot: directory,
                visible,
                counts,
                query,
            }))
        });
        let view = DirectoryReadView {
            opening: show_loading_later,
            request,
            watch_revision,
            directory_path,
            show_hidden,
            sort,
            options,
        };
        let task = cx.spawn(async move |this, cx| {
            while let Ok((snapshot, visible)) = batches.recv().await {
                if visible.is_empty() {
                    continue;
                }
                let _ = this.update(cx, |this, cx| {
                    this.with_pane(pane_id, |this| {
                        this.apply_directory_batch(&view, snapshot, visible, cx);
                    });
                });
            }
            let result = read.await;
            let _ = this.update(cx, |this, cx| {
                if this.pane_index(pane_id).is_some() {
                    this.with_pane(pane_id, |this| {
                        this.finish_active_directory_read(view, result, cx)
                    });
                } else {
                    this.finish_resident_directory_read(pane_id, view, result);
                }
            });
        });
        browser.read_task = Some(ReadTask {
            cancelled: cancelled.clone(),
            _task: task,
        });
        if progressive {
            // 超时从最近一次读取进度算起，驻留标签页也必须能结束等待。
            let executor = cx.background_executor().clone();
            cx.spawn(async move |app, cx| {
                loop {
                    let idle = started
                        .elapsed()
                        .as_secs()
                        .saturating_sub(last_progress.load(Relaxed));
                    if cancelled.load(Relaxed) {
                        return;
                    }
                    if idle >= 60 {
                        break;
                    }
                    executor.timer(Duration::from_secs(60 - idle)).await;
                }
                let _ = app.update(cx, |app, cx| {
                    if let Some(pane) = app
                        .tabs
                        .iter_mut()
                        .flat_map(|t| &mut t.panes)
                        .find(|p| p.id == pane_id)
                        && pane.browser.stop_waiting(&cancelled)
                    {
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        if show_loading_later {
            let timer = cx.background_executor().timer(Duration::from_millis(120));
            cx.spawn(async move |app, cx| {
                timer.await;
                let _ = app.update(cx, |app, cx| {
                    app.with_pane(pane_id, |app| {
                        let browser = &mut app.pane_mut().browser;
                        if browser.snapshot_revision == snapshot_revision
                            && let DirectoryState::Loading { show_message } = &mut browser.state
                        {
                            *show_message = true;
                            cx.notify();
                        }
                    });
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn apply_directory_batch(
        &mut self,
        view: &DirectoryReadView,
        snapshot: Arc<DirectorySnapshot>,
        visible: Vec<usize>,
        cx: &mut Context<Self>,
    ) {
        let browser = &mut self.pane_mut().browser;
        if !browser.is_current_read(&view.request)
            || !browser.query.is_empty()
            || browser.show_hidden != view.show_hidden
            || browser.sort != view.sort
        {
            return;
        }
        browser.coverage = SnapshotCoverage::Partial;
        // 完整快照提交后再定位历史锚点和待选中的文件。
        let restore = browser.pane_restore.take();
        self.replace_snapshot(snapshot, visible, None);
        let browser = &mut self.pane_mut().browser;
        browser.pane_restore = restore;
        cx.notify();
    }

    fn finish_active_directory_read(
        &mut self,
        view: DirectoryReadView,
        result: std::io::Result<Option<DirectoryReadResult>>,
        cx: &mut Context<Self>,
    ) {
        let DirectoryReadView {
            opening,
            request,
            watch_revision,
            directory_path,
            show_hidden,
            sort,
            options,
        } = view;
        if !self.pane().browser.is_current_read(&request) {
            return;
        }
        if opening
            && result.is_ok()
            && let Some(path) = &directory_path
        {
            Self::remember_recent(path.clone(), true, cx);
        }
        self.pane_mut().browser.read_task = None;
        let mut refresh_pending = std::mem::take(&mut self.pane_mut().browser.refresh_pending);
        match result {
            Ok(None) => {
                self.pane_mut().browser.validate_watch(watch_revision);
                self.remember_directory_view();
                // 条目未变，沿用当前视图，正在进行的筛选也可继续使用原快照。
                self.restore_snapshot_position();
            }
            Ok(Some(DirectoryReadResult {
                snapshot,
                visible,
                counts,
                query,
            })) => {
                let filter_matches = query == self.pane().browser.query
                    && options == self.pane().browser.search_options
                    && show_hidden == self.pane().browser.show_hidden
                    && sort == self.pane().browser.sort;
                if filter_matches {
                    let browser = &mut self.pane_mut().browser;
                    browser.validate_watch(watch_revision);
                    browser.replace_snapshot(Arc::new(snapshot), visible, counts);
                    browser.coverage = SnapshotCoverage::Complete;
                    self.remember_directory_view();
                } else if matches!(self.pane().browser.state, DirectoryState::Ready(_)) {
                    // 旧索引仍对应当前快照，等后台按最新筛选条件读完再替换。
                    refresh_pending = true;
                } else {
                    self.pane_mut().browser.state = DirectoryState::Ready(Arc::new(snapshot));
                    self.filter_directory(false, false, cx);
                }
            }
            Err(error) => {
                if let Some(path) = directory_path {
                    self.recent_directories.remove_under(&path);
                }
                self.pane_mut().browser.fail_snapshot(error);
            }
        }
        if refresh_pending {
            self.refresh_watched_directory(cx);
        }
        cx.notify();
    }

    fn finish_resident_directory_read(
        &mut self,
        pane_id: Uuid,
        view: DirectoryReadView,
        result: std::io::Result<Option<DirectoryReadResult>>,
    ) {
        let DirectoryReadView {
            request,
            watch_revision,
            directory_path,
            show_hidden,
            sort,
            ..
        } = view;
        if let Some(browser) = self
            .tabs
            .iter_mut()
            .flat_map(|tab| &mut tab.panes)
            .find(|pane| pane.id == pane_id && pane.navigation.suspended)
            .map(|pane| &mut pane.browser)
            && browser.is_current_read(&request)
        {
            browser.read_task = None;
            let filter_changed = !browser.query.is_empty()
                || browser.show_hidden != show_hidden
                || browser.sort != sort;
            let refresh_pending = std::mem::take(&mut browser.refresh_pending);
            if (refresh_pending || filter_changed)
                && let Some(watch) = &browser.directory_watch
            {
                watch.status.dirty.set(true);
            }
            if filter_changed {
                return;
            }
            browser.validated_watch_revision = watch_revision;
            match result {
                Ok(Some(DirectoryReadResult {
                    snapshot,
                    visible,
                    counts,
                    ..
                })) => {
                    browser.replace_snapshot(Arc::new(snapshot), visible, counts);
                    browser.coverage = SnapshotCoverage::Complete;
                }
                Ok(None) => browser.apply_pending_selection(),
                Err(error) => {
                    browser.fail_snapshot(error);
                    if let Some(path) = directory_path {
                        self.recent_directories.remove_under(&path);
                    }
                }
            }
        }
    }

    pub(super) fn replace_snapshot(
        &mut self,
        snapshot: Arc<DirectorySnapshot>,
        visible: impl Into<Arc<Vec<usize>>>,
        counts: Option<HashMap<usize, ChildCount>>,
    ) {
        self.pane_mut()
            .browser
            .replace_snapshot(snapshot, visible, counts);
    }

    pub(super) fn restore_snapshot_position(&mut self) {
        self.pane_mut().browser.restore_snapshot_position();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_respects_frame_interval_and_slow_reads() {
        assert!(!should_publish(400, 400, Duration::from_millis(15)));
        assert!(should_publish(400, 400, Duration::from_millis(16)));
        assert!(!should_publish(300, 400, Duration::from_millis(20)));
        assert!(should_publish(300, 400, Duration::from_millis(120)));
    }
}
