use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use super::App;
use super::file_area::GridBindings;
use gpui_kit::{
    AppContext, Context, ListAlignment, ListOffset, ListState, Modifiers, Pixels, Result, Task,
    UniformListScrollHandle, Window, px,
};
use settings::config::tab::Location;
use settings::config::workspace::SavedPath;
use vfs::{Entry, EntryKind};

use daemon::browse::{
    ChildCount, ChildCountMonitor, DirectorySnapshot, FileSort, NameMatcher, SearchMatcher,
};

mod cache;
use cache::{
    CachedDirectoryView, CachedWatch, DirectoryWatchTask, RECENT_ENTRY_LIMIT, ReadTask,
    RecentDirectory, WatchStatus,
};
pub(super) use cache::{DirectoryState, RecentDirectories, job_affects_directory};
mod directory;
mod search;
pub(super) use search::is_navigation_path;
mod selection;

pub(super) use search::{SearchOptions, SearchTarget};
pub(super) use selection::{FileSelectionDirection, PendingSelection, SelectionHitboxes};
use selection::{Selection, SelectionDrag};

pub(super) enum SelectedSize {
    Loading,
    Ready(u64),
    Unavailable,
}

struct SizeRead {
    path: PathBuf,
    revision: u64,
    size: SelectedSize,
    task: Option<ReadTask>,
}

impl SizeRead {
    /// 判断选中条目是否需要重新计算大小：`None` 表示沿用现有结果，
    /// 否则返回重算期间状态栏显示的值。
    fn pending_size(previous: Option<&Self>, path: &Path, revision: u64) -> Option<SelectedSize> {
        let Some(previous) = previous.filter(|read| read.path == path) else {
            return Some(SelectedSize::Loading);
        };
        // 目录持续写入（如下载）会不断刷新快照：同一条目的计算还在进行时不打断它，
        // 否则大目录可能永远算不完；结果返回后再按新快照重算。
        if previous.revision == revision || previous.task.is_some() {
            return None;
        }
        // 重算期间沿用上次结果，避免状态栏在“正在计算”和大小之间来回跳动。
        Some(match previous.size {
            SelectedSize::Ready(bytes) => SelectedSize::Ready(bytes),
            SelectedSize::Loading | SelectedSize::Unavailable => SelectedSize::Loading,
        })
    }
}

impl Drop for ReadTask {
    fn drop(&mut self) {
        self.cancelled.store(true, Relaxed);
    }
}

/// 待恢复的滚动位置：可见条目位置 + 网格行内偏移（完整还原含最底部）。
#[derive(Clone, Copy)]
pub(super) struct RowRestore {
    pub(super) position: usize,
    pub(super) offset_in_item: Pixels,
}

#[derive(Clone, Default)]
pub(super) struct PaneBrowseState {
    pub(super) search: String,
    pub(super) search_options: SearchOptions,
    pub(super) position: BrowsePosition,
    before_search: Option<BrowsePosition>,
}

#[derive(Clone, Default)]
pub(super) struct BrowsePosition {
    selection: Selection,
    pub(super) scroll: Option<ScrollAnchor>,
}

impl PaneBrowseState {
    pub(super) fn from_position(position: BrowsePosition) -> Self {
        Self {
            position,
            ..Self::default()
        }
    }
}

/// 按可见条目路径记录的滚动锚点，文件增删后仍能回到附近。
#[derive(Clone)]
pub(super) struct ScrollAnchor {
    pub(super) path: PathBuf,
    pub(super) position: usize,
    /// 网格行内偏移，还原到底部时不丢最后半行。
    pub(super) offset_in_item: Pixels,
}

#[derive(PartialEq)]
struct GridScrollLayout {
    columns: usize,
    tile_width: Pixels,
    row_height: Pixels,
}

#[derive(PartialEq, Eq)]
enum ChildCountScope {
    Visible(Range<usize>),
    Sorted,
}

/// 筛选任务阶段。搜索提示保留到最新查询的结果提交。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FilterPhase {
    /// 没有进行中的筛选任务。
    Idle,
    /// 即时重算（隐藏文件、排序等），不展示提示。
    Recompute,
    /// 查询结果尚未提交，展示“正在筛选”提示。
    Search,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SnapshotCoverage {
    Partial,
    Complete,
}

#[derive(Clone, Copy)]
enum SortScope {
    Directory,
    Recent,
    Trash,
}

pub(super) struct Browser {
    pub(super) state: DirectoryState,
    pub(super) query: String,
    pub(super) search_options: SearchOptions,
    matcher: Result<SearchMatcher, String>,
    pub(super) show_hidden: bool,
    pub(super) visible: Arc<Vec<usize>>,
    sort: FileSort,
    sort_scope: SortScope,
    saved_sorts: [FileSort; 3],
    child_counts: HashMap<usize, ChildCount>,
    child_count_scope: Option<ChildCountScope>,
    child_count_task: Option<ReadTask>,
    selection: Selection,
    // 目录刷新可裁剪选区，只有用户改动选区或筛选条件时才让待处理的定位失效。
    pub(super) selection_revision: u64,
    pub(super) pending_selection: Option<PendingSelection>,
    pub(super) selection_hitboxes: SelectionHitboxes,
    selection_drag: Option<SelectionDrag>,
    pub(super) reveal_row: Option<usize>,
    pub(super) scroll: UniformListScrollHandle,
    pub(super) scroll_layout: Option<(usize, Pixels)>,
    pub(super) grid_scroll: ListState,
    pub(super) grid_bindings: GridBindings,
    grid_layout: Option<GridScrollLayout>,
    search_base: Option<search::BrowseBeforeSearch>,
    search_origin: Option<BrowsePosition>,
    pub(super) restore_row: Option<RowRestore>,
    pub(super) pane_restore: Option<PaneBrowseState>,
    pub(super) action_error: Option<String>,
    pub(super) filtering: FilterPhase,
    pub(super) snapshot_revision: u64,
    read_task: Option<ReadTask>,
    coverage: SnapshotCoverage,
    cached_refresh: Option<Task<()>>,
    directory_watch: Option<Rc<DirectoryWatchTask>>,
    validated_watch_revision: Option<(u64, u64)>,
    watch_show_hidden: Arc<AtomicBool>,
    refresh_pending: bool,
    filter_task: Option<ReadTask>,
    size_read: Option<SizeRead>,
}

impl Browser {
    fn replace_snapshot(
        &mut self,
        snapshot: Arc<DirectorySnapshot>,
        visible: impl Into<Arc<Vec<usize>>>,
        counts: Option<HashMap<usize, ChildCount>>,
    ) {
        // 刷新时按路径保留滚动锚点，文件插入或移除后仍能回到附近。
        let scroll = self.scroll_anchor().filter(|anchor| {
            self.coverage == SnapshotCoverage::Complete
                || anchor.position > 0
                || anchor.offset_in_item > Pixels::ZERO
                || self.restore_row.is_some()
        });
        self.snapshot_revision += 1;
        self.filter_task = None;
        self.filtering = FilterPhase::Idle;
        self.stop_child_counts();
        // 保留仍存在的目录计数，让监听任务在后台校验，避免大小列闪回占位符。
        self.child_counts = counts.unwrap_or_else(|| {
            self.snapshot().map_or_else(HashMap::new, |previous| {
                snapshot.remap_child_counts(previous, &self.child_counts)
            })
        });
        self.state = DirectoryState::Ready(snapshot);
        self.visible = visible.into();
        self.prune_selection(false);
        if let Some(anchor) = scroll
            && self.visible_position(&anchor.path) != Some(anchor.position)
        {
            self.restore_scroll(&anchor);
        }
        self.restore_snapshot_position();
    }

    fn fail_snapshot(&mut self, error: std::io::Error) {
        self.snapshot_revision += 1;
        self.coverage = SnapshotCoverage::Complete;
        self.validated_watch_revision = None;
        self.stop_child_counts();
        self.child_counts.clear();
        self.filter_task = None;
        self.filtering = FilterPhase::Idle;
        self.visible = Arc::default();
        self.clear_selection();
        self.state = DirectoryState::Failed(error.to_string());
    }

    pub(super) fn restore_snapshot_position(&mut self) {
        if let Some(saved) = self.pane_restore.take() {
            self.selection = saved.position.selection;
            self.prune_selection(true);
            if let Some(anchor) = saved.position.scroll {
                self.restore_scroll(&anchor);
            }
        }
        self.apply_pending_selection();
    }

    fn validate_watch(&mut self, revision: Option<(u64, u64)>) {
        self.validated_watch_revision = revision;
        if let Some(watch) = &self.directory_watch
            && Some(watch.status.stamp()) == revision
        {
            watch.status.dirty.set(false);
        }
    }

    pub(super) fn waiting_for_directory(&self) -> bool {
        self.read_task.is_some()
            && (matches!(self.state, DirectoryState::Loading { .. })
                || self.coverage == SnapshotCoverage::Partial)
    }
    fn stop_waiting(&mut self, request: &Arc<AtomicBool>) -> bool {
        if !self.waiting_for_directory() || !self.is_current_read(request) {
            return false;
        }
        self.read_task = None;
        self.refresh_pending = false;
        self.fail_snapshot(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            tr!("search.slow_folder"),
        ));
        true
    }
    fn is_current_read(&self, request: &Arc<AtomicBool>) -> bool {
        self.read_task
            .as_ref()
            .is_some_and(|task| Arc::ptr_eq(&task.cancelled, request))
    }

    pub(super) fn can_suspend(&self, remember: bool) -> bool {
        let ready = matches!(self.state, DirectoryState::Ready(_))
            && self.coverage == SnapshotCoverage::Complete;
        let reading = self.query.is_empty() && self.read_task.is_some();
        (ready || reading)
            && (remember || self.query.is_empty())
            && self.filtering == FilterPhase::Idle
            && self.directory_watch.is_some()
    }

    pub(super) fn empty_for_pane(&self) -> Self {
        let mut next = Self::new(self.show_hidden);
        next.sort = self.sort;
        next.sort_scope = self.sort_scope;
        next.saved_sorts = self.saved_sorts;
        next.search_options = self.search_options.clone();
        next.snapshot_revision = self.snapshot_revision;
        next
    }

    pub(super) fn suspend(&mut self) {
        self.selection_drag = None;
        self.selection_hitboxes.borrow_mut().clear();
        self.stop_child_counts();
        self.size_read = None;
        // 普通目录读取属于标签页，切换后仍可以在驻留视图里提交。
        let reading = !self.query.is_empty() && self.read_task.take().is_some();
        let refreshing = self.cached_refresh.take().is_some();
        if (reading || refreshing)
            && let Some(watch) = &self.directory_watch
        {
            watch.status.dirty.set(true);
        }
    }

    pub(super) fn resume(&mut self, revision: u64, remember: bool) -> bool {
        // 使旧视图的事件失效，同时沿用这个标签页已测量的网格行。
        let previous = self.snapshot_revision;
        self.snapshot_revision = revision.max(previous) + 1;
        self.grid_bindings
            .carry_revision(previous, self.snapshot_revision);
        if !remember {
            self.clear_selection();
            self.restore_row = None;
            self.pane_restore = None;
            self.scroll = UniformListScrollHandle::new();
            self.grid_scroll.scroll_to(ListOffset::default());
        }
        self.directory_watch.as_ref().is_none_or(|watch| {
            watch.status.dirty.replace(false)
                || watch.status.failed.get()
                || self
                    .validated_watch_revision
                    .is_some_and(|revision| revision != watch.status.stamp())
        })
    }

    // 新窗口初始化失败时，原窗格仍须保留选区和搜索前的位置。
    pub(super) fn copy_browse_state(&self) -> PaneBrowseState {
        PaneBrowseState {
            search: self.query.clone(),
            search_options: self.search_options.clone(),
            position: self.history_position(),
            before_search: self.search_origin.clone(),
        }
    }

    pub(super) fn take_pane_browse_state(&mut self, search: String) -> PaneBrowseState {
        PaneBrowseState {
            search,
            search_options: self.search_options.clone(),
            position: self.take_browse_position(),
            before_search: self.search_origin.take(),
        }
    }

    pub(super) fn history_position(&self) -> BrowsePosition {
        self.pane_restore.as_ref().map_or_else(
            || BrowsePosition {
                scroll: self.scroll_anchor(),
                selection: self.selection.clone(),
            },
            |saved| saved.position.clone(),
        )
    }

    fn take_browse_position(&mut self) -> BrowsePosition {
        self.selection_drag = None;
        // 快速切换时，保留还没应用到视图的选区和滚动位置。
        if let Some(saved) = self.pane_restore.take() {
            return saved.position;
        }
        BrowsePosition {
            scroll: self.scroll_anchor(),
            selection: std::mem::take(&mut self.selection),
        }
    }

    pub(super) fn snapshot(&self) -> Option<&DirectorySnapshot> {
        match &self.state {
            DirectoryState::Ready(snapshot) => Some(snapshot),
            _ => None,
        }
    }

    pub(super) fn entry(&self, index: usize) -> Option<&Entry> {
        self.snapshot()?.directory.entries.get(index)
    }

    pub(super) fn selected_size(&self) -> Option<&SelectedSize> {
        self.size_read.as_ref().map(|read| &read.size)
    }

    pub(super) fn visible_entry_index(&self, path: &Path) -> Option<usize> {
        Some(self.visible[self.visible_position(path)?])
    }

    pub(super) fn visible_position(&self, path: &Path) -> Option<usize> {
        let index = self.snapshot()?.index_of(path)?;
        self.visible.iter().position(|&entry| entry == index)
    }

    pub(super) fn child_count(&self, index: usize) -> Option<u64> {
        self.child_counts.get(&index)?.count
    }

    pub(super) fn set_hidden_visibility(&mut self, show: bool) {
        self.show_hidden = show;
        self.watch_show_hidden.store(show, Relaxed);
    }

    pub(super) fn restore_sort(&mut self, location: Option<&Location>, sort: FileSort) {
        self.sort_scope = match location {
            Some(Location::Recent) => SortScope::Recent,
            Some(Location::Trash) => SortScope::Trash,
            _ => SortScope::Directory,
        };
        self.sort = sort;
    }

    fn switch_sort_scope(&mut self, scope: SortScope) {
        self.saved_sorts[self.sort_scope as usize] = self.sort;
        self.sort_scope = scope;
        self.sort = self.saved_sorts[scope as usize];
    }

    pub(super) fn sort(&self) -> FileSort {
        self.sort
    }

    pub(super) fn stop_child_counts(&mut self) {
        self.child_count_scope = None;
        self.child_count_task = None;
    }

    fn child_counts_for_sort(
        &self,
        sort: FileSort,
    ) -> Option<(Arc<DirectorySnapshot>, HashMap<usize, ChildCount>)> {
        if sort.by_size()
            && let DirectoryState::Ready(snapshot) = &self.state
        {
            return Some((snapshot.clone(), self.child_counts.clone()));
        }
        None
    }

    fn replace_visible_order(&mut self, visible: Vec<usize>) {
        if *self.visible != visible {
            let anchor = self.scroll_anchor();
            self.visible = visible.into();
            if self.grid_layout.is_some() {
                self.reset_grid_scroll();
            }
            if let Some(anchor) = anchor {
                self.restore_scroll(&anchor);
            }
        }
    }

    pub(super) fn scroll_anchor(&self) -> Option<ScrollAnchor> {
        // 有待恢复的位置时以它为准，避免锚点来回抖动。
        let (position, offset_in_item) = match self.restore_row {
            Some(restore) => (restore.position, restore.offset_in_item),
            // 锚点取顶部可见行，并保留行内偏移以便完整还原。
            None if let Some(layout) = &self.grid_layout => {
                let top = self.grid_scroll.logical_scroll_top();
                (top.item_ix * layout.columns, top.offset_in_item)
            }
            None => (
                self.scroll_layout.map_or(0, |(columns, row_height)| {
                    let offset = self.scroll.0.borrow().base_handle.offset();
                    // 向下取整得到顶部可见行；回弹时将负偏移归零。
                    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                    let row = (-offset.y / row_height).max(0.) as usize;
                    row * columns
                }),
                px(0.),
            ),
        };
        let index = *self.visible.get(position)?;
        Some(ScrollAnchor {
            path: self.entry(index)?.path.clone(),
            position,
            offset_in_item,
        })
    }

    fn restore_scroll(&mut self, anchor: &ScrollAnchor) {
        self.restore_row = self.visible.len().checked_sub(1).map(|last| RowRestore {
            position: self
                .visible_position(&anchor.path)
                .unwrap_or(anchor.position.min(last)),
            offset_in_item: anchor.offset_in_item,
        });
    }

    pub(super) fn preserve_scroll_anchor(&mut self) {
        if let Some(anchor) = self.scroll_anchor() {
            self.restore_scroll(&anchor);
        }
    }

    pub(super) fn scrollbar_ready(&self) -> bool {
        self.coverage == SnapshotCoverage::Complete
    }

    pub(super) fn prepare_grid_scroll(
        &mut self,
        columns: usize,
        tile_width: Pixels,
        row_height: Pixels,
    ) {
        let layout = GridScrollLayout {
            columns,
            tile_width,
            row_height,
        };
        let rows = self.visible.len().div_ceil(columns);
        let previous_rows = self.grid_scroll.item_count();
        // 新增行也必须带上高度提示，否则滚到尚未测量的行会改变滚动范围。
        if self.grid_layout.as_ref() != Some(&layout) || rows != previous_rows {
            let previous_top = self.grid_layout.as_ref().map(|previous| {
                let top = self.grid_scroll.logical_scroll_top();
                ListOffset {
                    item_ix: top.item_ix * previous.columns / columns,
                    offset_in_item: top.offset_in_item,
                }
            });
            // 列数改变后沿用原首行的文件定位，并保留行内滚动偏移。
            self.grid_scroll.reset_with_uniform_height(rows, row_height);
            if let Some(top) = previous_top {
                self.grid_scroll.scroll_to(top);
            }
            self.grid_layout = Some(layout);
        }
    }

    pub(super) fn reset_grid_scroll(&mut self) {
        self.grid_scroll.reset(0);
        self.grid_bindings = GridBindings::default();
        self.grid_layout = None;
    }

    pub(super) fn new(show_hidden: bool) -> Self {
        Self {
            state: DirectoryState::Unavailable,
            query: String::new(),
            search_options: SearchOptions::default(),
            matcher: Ok(SearchMatcher::FileName(NameMatcher::All)),
            show_hidden,
            visible: Arc::default(),
            sort: FileSort::default(),
            sort_scope: SortScope::Directory,
            saved_sorts: [FileSort::default(); 3],
            child_counts: HashMap::new(),
            child_count_scope: None,
            child_count_task: None,
            selection: Selection::default(),
            selection_revision: 0,
            pending_selection: None,
            selection_hitboxes: SelectionHitboxes::default(),
            selection_drag: None,
            reveal_row: None,
            scroll: UniformListScrollHandle::new(),
            scroll_layout: None,
            grid_scroll: ListState::new(0, ListAlignment::Top, Pixels::ZERO),
            grid_bindings: GridBindings::default(),
            grid_layout: None,
            search_base: None,
            search_origin: None,
            restore_row: None,
            pane_restore: None,
            action_error: None,
            filtering: FilterPhase::Idle,
            snapshot_revision: 0,
            read_task: None,
            coverage: SnapshotCoverage::Complete,
            cached_refresh: None,
            directory_watch: None,
            validated_watch_revision: None,
            watch_show_hidden: Arc::new(AtomicBool::new(show_hidden)),
            refresh_pending: false,
            filter_task: None,
            size_read: None,
        }
    }
}

impl App {
    pub(super) fn sort_directory(&mut self, sort: FileSort, cx: &mut Context<Self>) {
        let searching = self.recursive_search();
        let browser = &mut self.pane_mut().browser;
        browser.sort = sort;
        // 扫描期间按批追加，结束后按最新选择排序。
        if !searching || browser.read_task.is_none() {
            self.filter_directory(false, true, cx);
        }
        cx.notify();
    }

    pub(super) fn update_child_count_scope(
        &mut self,
        rows: Range<usize>,
        size_visible: bool,
        cx: &mut Context<Self>,
    ) {
        let pane = self.pane_mut();
        let pane_id = pane.id;
        let browser = &mut pane.browser;
        let scope = if browser.filtering != FilterPhase::Idle || browser.visible.is_empty() {
            None
        } else if browser.sort.by_size() {
            Some(ChildCountScope::Sorted)
        } else if size_visible && rows.start < rows.end {
            Some(ChildCountScope::Visible(
                rows.start..rows.end.min(browser.visible.len()),
            ))
        } else {
            None
        };
        if browser.child_count_scope == scope {
            return;
        }
        browser.stop_child_counts();
        let (Some(scope), DirectoryState::Ready(snapshot)) = (scope, &browser.state) else {
            return;
        };
        let rows = match &scope {
            ChildCountScope::Visible(rows) => rows.clone(),
            ChildCountScope::Sorted => 0..browser.visible.len(),
        };
        let targets: Vec<_> = browser
            .visible
            .get(rows)
            .unwrap_or_default()
            .iter()
            .copied()
            .filter(|&index| snapshot.directory.entries[index].kind == EntryKind::Directory)
            .collect();
        let sorted = matches!(scope, ChildCountScope::Sorted);
        browser.child_count_scope = Some(scope);
        if targets.is_empty() {
            return;
        }

        let snapshot = snapshot.clone();
        let revision = browser.snapshot_revision;
        let sort = browser.sort;
        let visible = sorted.then(|| browser.visible.clone());
        let counts = targets
            .iter()
            .filter_map(|index| {
                browser
                    .child_counts
                    .get(index)
                    .map(|count| (*index, *count))
            })
            .collect();
        let cancelled = Arc::new(AtomicBool::new(false));
        let task_cancelled = cancelled.clone();
        let executor = cx.background_executor().clone();
        let task = cx.spawn(async move |this, cx| {
            let setup_cancelled = task_cancelled.clone();
            let mut monitor = executor
                .spawn(async move {
                    ChildCountMonitor::new(
                        snapshot,
                        targets,
                        counts,
                        visible,
                        sort,
                        &setup_cancelled,
                    )
                })
                .await;
            while !task_cancelled.load(Relaxed) {
                let worker_cancelled = task_cancelled.clone();
                let (next_monitor, update) = executor
                    .spawn(async move {
                        let update = monitor.refresh(&worker_cancelled);
                        (monitor, update)
                    })
                    .await;
                monitor = next_monitor;
                let daemon::browse::ChildCountUpdate { changed, reordered } = update;
                if task_cancelled.load(Relaxed) {
                    break;
                }
                if !changed.is_empty() {
                    let applied = this
                        .update(cx, |this, cx| {
                            this.with_pane(pane_id, |this| {
                                let browser = &mut this.pane_mut().browser;
                                // 滚动、筛选或切换目录后，旧任务不能覆盖新范围。
                                if task_cancelled.load(Relaxed)
                                    || browser.snapshot_revision != revision
                                {
                                    return false;
                                }
                                browser.child_counts.extend(changed);
                                if let Some(visible) = reordered {
                                    browser.replace_visible_order(visible);
                                }
                                cx.notify();
                                true
                            })
                            .unwrap_or(false)
                        })
                        .unwrap_or(false);
                    if !applied {
                        break;
                    }
                }
                if !monitor.wait_for_change().await {
                    break;
                }
            }
        });
        browser.child_count_task = Some(ReadTask {
            cancelled,
            _task: task,
        });
    }

    pub(super) fn refresh_selected_size(&mut self, cx: &mut Context<Self>) {
        let pane = self.pane_mut();
        let browser = &mut pane.browser;
        let Some(entry) = browser.single_selected_entry() else {
            browser.size_read = None;
            return;
        };
        let revision = browser.snapshot_revision;
        let Some(size) = SizeRead::pending_size(browser.size_read.as_ref(), &entry.path, revision)
        else {
            return;
        };

        let path = entry.path.clone();
        let pane_id = pane.id;
        let cancelled = Arc::new(AtomicBool::new(false));
        let read_cancelled = cancelled.clone();
        let request = cancelled.clone();
        let work_path = path.clone();
        let work = cx.background_spawn(async move {
            vfs::entry_size(&work_path, || read_cancelled.load(Relaxed))
        });
        let task = cx.spawn(async move |app, cx| {
            let size = match work.await {
                Ok(bytes) => SelectedSize::Ready(bytes),
                Err(_) => SelectedSize::Unavailable,
            };
            let _ = app.update(cx, |app, cx| {
                if let Some(pane) = app.tabs[app.active_tab]
                    .panes
                    .iter_mut()
                    .find(|pane| pane.id == pane_id)
                    && let Some(read) = &mut pane.browser.size_read
                    && read
                        .task
                        .as_ref()
                        .is_some_and(|task| Arc::ptr_eq(&task.cancelled, &request))
                {
                    read.size = size;
                    read.task = None;
                    cx.notify();
                }
            });
        });
        browser.size_read = Some(SizeRead {
            path,
            revision,
            size,
            task: Some(ReadTask {
                cancelled,
                _task: task,
            }),
        });
    }

    pub(super) fn set_show_hidden_files(&mut self, show: bool, cx: &mut Context<Self>) {
        let pane = self.pane_mut();
        if pane.browser.show_hidden == show {
            return;
        }
        pane.navigation.show_hidden = show;
        pane.browser.set_hidden_visibility(show);
        pane.browser.selection_revision += 1;
        self.save_workspace(cx);
        if self.recursive_search() {
            if !show {
                self.hide_search_results();
            }
            self.refresh_directory_search(cx);
        } else {
            self.filter_directory(false, false, cx);
        }
        cx.notify();
    }

    fn filter_directory(&mut self, debounce: bool, preserve_scroll: bool, cx: &mut Context<Self>) {
        let recursive = self.recursive_search();
        let pane_id = self.pane().id;
        let browser = &mut self.pane_mut().browser;
        let DirectoryState::Ready(directory) = &browser.state else {
            return;
        };
        let directory = directory.clone();
        let snapshot_revision = browser.snapshot_revision;
        let matcher = if recursive && browser.matcher.is_ok() {
            Some(NameMatcher::All)
        } else {
            browser.matcher.as_ref().ok().map(SearchMatcher::name)
        };
        let show_hidden = browser.show_hidden;
        let sort = if recursive {
            browser.search_sort()
        } else {
            browser.sort
        };
        let counts = if sort.by_size() {
            browser.child_counts.clone()
        } else {
            HashMap::new()
        };
        browser.stop_child_counts();
        let cancelled = Arc::new(AtomicBool::new(false));
        let filter_cancelled = cancelled.clone();
        let obsolete = cancelled.clone();
        let executor = cx.background_executor().clone();
        browser.filter_task = None;
        // 排序和隐藏文件切换会接替当前任务，但最新查询仍待计算。
        browser.filtering = if debounce || browser.filtering == FilterPhase::Search {
            FilterPhase::Search
        } else {
            FilterPhase::Recompute
        };
        let task = cx.spawn(async move |this, cx| {
            if debounce {
                executor.timer(Duration::from_millis(150)).await;
            }
            let visible = executor
                .spawn(async move {
                    directory.visible_entries(
                        matcher.as_ref(),
                        show_hidden,
                        sort,
                        &counts,
                        &filter_cancelled,
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.with_pane(pane_id, |this| {
                    let browser = &mut this.pane_mut().browser;
                    if obsolete.load(Relaxed) || browser.snapshot_revision != snapshot_revision {
                        return;
                    }
                    if preserve_scroll {
                        browser.replace_visible_order(visible);
                    } else {
                        browser.visible = visible.into();
                        browser.scroll = UniformListScrollHandle::new();
                        browser.reset_grid_scroll();
                        browser.restore_row = None;
                    }
                    browser.prune_selection(false);
                    browser.filtering = FilterPhase::Idle;
                    this.restore_snapshot_position();
                    cx.notify();
                });
            });
        });
        browser.filter_task = Some(ReadTask {
            cancelled,
            _task: task,
        });
        cx.notify();
    }

    pub(super) fn move_file_selection(
        &mut self,
        direction: FileSelectionDirection,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.focus.is_focused(window) || !self.pane_changes_allowed() {
            cx.propagate();
            return;
        }
        let tab = &mut self.tabs[self.active_tab];
        let pane = &mut tab.panes[tab.active_pane];
        let columns = (pane.view_mode == settings::config::view::ViewMode::Grid).then(|| {
            pane.browser
                .grid_layout
                .as_ref()
                .map_or(1, |layout| layout.columns)
        });
        if pane.browser.move_selection(direction, columns, extend) {
            cx.notify();
        }
    }

    pub(super) fn open_selected_entry(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) || !self.pane_changes_allowed() {
            cx.propagate();
            return;
        }
        let pane_id = self.tab().focused_pane().id;
        self.with_pane(pane_id, |this| {
            let Some(entry) = this.pane().browser.single_selected_entry() else {
                return;
            };
            let kind = entry.kind;
            match kind {
                EntryKind::Directory => this.open_directory_entry(entry.path.clone(), window, cx),
                EntryKind::File | EntryKind::Symlink => {
                    this.open_file_target(entry.path.clone(), kind, window, cx);
                }
                _ => {}
            }
        });
    }

    pub(super) fn entry_target(&self, index: usize) -> Option<(PathBuf, EntryKind)> {
        let entry = self.pane().browser.entry(index)?;
        Some((entry.path.clone(), entry.kind))
    }

    pub(super) fn activate_entry(
        &mut self,
        index: usize,
        click_count: usize,
        modifiers: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((path, kind)) = self.entry_target(index) else {
            return;
        };
        if modifiers.shift || modifiers.control {
            self.pane_mut().browser.select_entry(index, modifiers);
            cx.notify();
            return;
        }
        let preferences = &cx.global::<super::preferences::ActivePreferences>().0;
        let extract_archives = preferences.operations.extract_archives_on_activation;
        let clicks = match preferences.general.activation_policy {
            settings::config::general::ActivationPolicy::Single => 1,
            settings::config::general::ActivationPolicy::Double => 2,
        };
        if kind == EntryKind::Directory && click_count == clicks {
            self.open_directory_entry(path, window, cx);
            return;
        }
        self.pane_mut().browser.select_entry(index, modifiers);
        cx.notify();
        if click_count != clicks || !matches!(kind, EntryKind::File | EntryKind::Symlink) {
            return;
        }

        if extract_archives
            && kind == EntryKind::File
            && !self.in_trash()
            && archive::format::CompressKind::for_path(&path).is_supported()
        {
            self.run_file_job(
                daemon::job::FileJob::ExtractArchive {
                    source: path,
                    options: archive::ExtractOptions::default(),
                    password: None,
                },
                window,
                cx,
            );
            return;
        }
        self.open_file_target(path, kind, window, cx);
    }

    pub(super) fn open_directory_entry(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let location = match self.current_location() {
            Some(Location::Trash) => {
                let browser = &self.pane().browser;
                let Some(entry) = browser
                    .visible_entry_index(&path)
                    .and_then(|index| browser.entry(index))
                else {
                    return;
                };
                Location::TrashFolder {
                    name: entry.name.to_string_lossy().into_owned(),
                    root: SavedPath(path),
                    relative: SavedPath(PathBuf::new()),
                }
            }
            Some(Location::TrashFolder { root, name, .. }) => {
                let Ok(relative) = path.strip_prefix(&root.0) else {
                    return;
                };
                Location::TrashFolder {
                    root: root.clone(),
                    relative: SavedPath(relative.to_owned()),
                    name: name.clone(),
                }
            }
            _ => Location::directory(path),
        };
        self.visit(location, window, cx);
    }

    pub(super) fn open_file_target(
        &mut self,
        path: PathBuf,
        kind: EntryKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_file_target_with(path, kind, sys::opener::open, window, cx);
    }

    pub(super) fn open_file_target_with(
        &mut self,
        path: PathBuf,
        kind: EntryKind,
        open: impl FnOnce(&Path) -> std::io::Result<()> + Send + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane_id = self.pane().id;
        let navigation_revision = self.pane().navigation_revision;
        let navigate_directory_link = !self.in_trash();
        let recent_path = path.clone();
        self.pane_mut().browser.action_error = None;
        cx.notify();
        let open = cx.background_spawn(async move {
            if kind == EntryKind::Symlink {
                let target = path.metadata()?;
                if target.is_dir() {
                    if navigate_directory_link {
                        return Ok(Some(path));
                    }
                } else if !target.is_file() {
                    return Err(std::io::Error::other(tr!(
                        "file.link_target_is_not_a_regular"
                    )));
                }
            }
            open(&path)?;
            Ok::<_, std::io::Error>(None)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = open.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.with_pane(pane_id, |this| {
                    if this.pane().navigation_revision != navigation_revision {
                        return;
                    }
                    match result {
                        Ok(Some(path)) => this.navigate(path, window, cx),
                        Ok(None) => {
                            if navigate_directory_link {
                                Self::remember_recent(recent_path, false, cx);
                            }
                        }
                        Err(error) => {
                            this.pane_mut().browser.action_error =
                                Some(tr!("file.could_not_open", error = error));
                            cx.notify();
                        }
                    }
                });
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests;
