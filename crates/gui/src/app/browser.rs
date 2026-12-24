use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::time::Duration;

use super::App;
use super::file_area::GridBindings;
use gpui_kit::{
    AppContext, Context, ListAlignment, ListOffset, ListState, Modifiers, Pixels, Result, Task,
    UniformListScrollHandle, Window, px,
};
use settings::config::tab::Location;
use settings::config::workspace::SavedPath;
use uuid::Uuid;
use vfs::{DirectoryChanges, Entry, EntryKind};

use daemon::browse::{
    ChildCount, ChildCountMonitor, DirectorySnapshot, FileSort, NameMatcher, SearchMatcher,
};

mod directory;
mod search;
pub(super) use search::is_navigation_path;
mod selection;

pub(super) use search::SearchOptions;
pub(super) use selection::{FileSelectionDirection, PendingSelection, SelectionHitboxes};
use selection::{Selection, SelectionDrag};

const RECENT_DIRECTORY_LIMIT: usize = 8;
const RECENT_ENTRY_LIMIT: usize = 20_000;

#[derive(Default)]
pub(super) struct RecentDirectories(VecDeque<RecentDirectory>);

struct RecentDirectory {
    path: PathBuf,
    view: CachedDirectoryView,
    query: String,
    options: SearchOptions,
    show_hidden: bool,
    sort: FileSort,
}

#[derive(Clone)]
struct CachedDirectoryView {
    snapshot: Arc<DirectorySnapshot>,
    visible: Vec<usize>,
    counts: HashMap<usize, ChildCount>,
    watch: Option<CachedWatch>,
}

#[derive(Clone)]
struct CachedWatch {
    pane_id: Uuid,
    task: Rc<DirectoryWatchTask>,
    revision: (u64, u64),
}

impl CachedWatch {
    fn can_attach(&self, pane_id: Uuid) -> bool {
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

impl RecentDirectories {
    fn get(&mut self, path: &Path, browser: &Browser) -> Option<CachedDirectoryView> {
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

    fn insert(&mut self, entry: RecentDirectory) {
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

    pub(super) fn remove_under(&mut self, root: &Path) {
        self.0.retain(|entry| !entry.path.starts_with(root));
    }
}

pub(super) enum DirectoryState {
    Unavailable,
    Loading { show_message: bool },
    Ready(Arc<DirectorySnapshot>),
    Failed(String),
}

struct ReadTask {
    cancelled: Arc<AtomicBool>,
    _task: Task<()>,
}

struct DirectoryWatchTask {
    _task: Task<()>,
    recursive: bool,
    ready: async_channel::Receiver<()>,
    status: Rc<WatchStatus>,
}

#[derive(Default)]
struct WatchStatus {
    dirty: Cell<bool>,
    revision: Cell<u64>,
    events: RefCell<Option<Arc<AtomicU64>>>,
    journal: RefCell<VecDeque<DirectoryChanges>>,
    failed: Cell<bool>,
}

impl WatchStatus {
    fn record(&self, changes: DirectoryChanges) {
        let mut journal = self.journal.borrow_mut();
        if journal.len() == 16 {
            journal.pop_front();
        }
        journal.push_back(changes);
    }

    fn changes_since(&self, since: u64) -> Option<(HashSet<PathBuf>, u64)> {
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

    fn stamp(&self) -> (u64, u64) {
        (
            self.revision.get(),
            self.events
                .borrow()
                .as_ref()
                .map_or(0, |events| events.load(Relaxed)),
        )
    }
}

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
    pub(super) visible: Vec<usize>,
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
        visible: Vec<usize>,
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
        self.visible = visible;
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
        self.visible.clear();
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
        let index = *self.snapshot()?.indices.get(path)?;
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
        if self.visible != visible {
            let anchor = self.scroll_anchor();
            self.visible = visible;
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
            visible: Vec::new(),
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
        if browser
            .size_read
            .as_ref()
            .is_some_and(|read| read.revision == revision && read.path == entry.path)
        {
            return;
        }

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
            size: SelectedSize::Loading,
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
                        browser.visible = visible;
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
mod tests {
    use gpui_kit::{Modifiers, px};
    use std::path::Path;
    use std::sync::Arc;

    use super::{Browser, CachedDirectoryView, DirectoryState, RecentDirectories, RecentDirectory};
    use vfs::{Directory, Entry, EntryKind};

    #[test]
    fn late_timeout_cannot_cancel_the_next_directory() {
        use super::{AtomicBool, ReadTask};
        use gpui_kit::Task;
        use std::sync::atomic::Ordering::Relaxed;
        let mut b = Browser::new(false);
        b.state = DirectoryState::Loading { show_message: true };
        let first = Arc::new(AtomicBool::new(false));
        let next = Arc::new(AtomicBool::new(false));
        for id in [&first, &next] {
            b.read_task = Some(ReadTask {
                cancelled: id.clone(),
                _task: Task::ready(()),
            });
        }
        assert!(first.load(Relaxed));
        assert!(!b.stop_waiting(&first));
        assert!(!next.load(Relaxed));
        b.state = browser_with_entries().state;
        b.coverage = super::SnapshotCoverage::Partial;
        assert!(b.stop_waiting(&next));
        assert!(next.load(Relaxed));
        assert!(!b.is_current_read(&next));
        assert!(matches!(b.state, DirectoryState::Failed(_)));
    }
    #[test]
    fn recent_order_is_independent_of_directory_and_trash_sorting() {
        use super::SortScope;
        use daemon::browse::{FileSort, SortColumn, SortDirection};

        let mut browser = Browser::new(false);
        let by_size = FileSort::new(SortColumn::Size, SortDirection::Descending);
        browser.sort = by_size;
        browser.switch_sort_scope(SortScope::Recent);
        assert!(browser.sort.is_default());
        browser.switch_sort_scope(SortScope::Trash);
        browser.sort = FileSort::new(SortColumn::Name, SortDirection::Ascending);
        browser.switch_sort_scope(SortScope::Recent);
        assert!(browser.sort.is_default());
        browser.switch_sort_scope(SortScope::Directory);
        assert!(browser.sort == by_size);
    }

    pub(super) fn browser_with_entries() -> Browser {
        let mut browser = Browser::new(false);
        let entries = (0..9)
            .map(|index| Entry {
                origin: vfs::EntryOrigin::Local,
                identity: None,
                name: index.to_string().into(),
                path: format!("/{index}").into(),
                kind: EntryKind::File,
                size: None,
                modified: None,
                created: None,
                accessed: None,
                access: None,
            })
            .collect();
        browser.state = DirectoryState::Ready(
            super::DirectorySnapshot::new(Directory {
                entries,
                read_errors: 0,
            })
            .into(),
        );
        browser.visible = vec![0, 2, 5, 8];
        browser
    }

    pub(super) fn selected_names(browser: &Browser) -> Vec<&str> {
        browser
            .selected_entries()
            .map(|entry| entry.name.to_str().unwrap())
            .collect()
    }

    #[test]
    fn copying_a_pane_preserves_search_and_both_positions_without_consuming_them() {
        let mut browser = browser_with_entries();
        browser.select_entry(2, Modifiers::default());
        browser.restore_row = Some(super::RowRestore {
            position: 1,
            offset_in_item: px(6.),
        });
        browser.search_origin = Some(browser.take_browse_position());
        browser.query = "query".into();
        browser.search_options.case_sensitive = true;
        browser.search_options.regex = true;
        browser.select_entry(5, Modifiers::default());
        browser.restore_row = Some(super::RowRestore {
            position: 2,
            offset_in_item: px(4.),
        });
        let saved = browser.copy_browse_state();
        assert_eq!(saved.search, "query");
        assert!(saved.search_options.case_sensitive && saved.search_options.regex);
        assert_eq!(
            saved.position.selection.paths.first().unwrap(),
            Path::new("/5")
        );
        assert_eq!(saved.position.scroll.unwrap().offset_in_item, px(4.));
        let before = saved.before_search.unwrap();
        assert_eq!(before.selection.paths.first().unwrap(), Path::new("/2"));
        assert_eq!(before.scroll.unwrap().offset_in_item, px(6.));
        assert!(browser.search_origin.is_some());
        assert_eq!(
            browser.history_position().scroll.unwrap().path,
            Path::new("/5")
        );
    }

    #[test]
    fn tab_switch_keeps_search_and_pre_search_positions_separate() {
        let mut browser = browser_with_entries();
        browser.visible = vec![0, 2, 5, 8];
        browser.select_entry(2, Modifiers::default());
        browser.restore_row = Some(super::RowRestore {
            position: 1,
            offset_in_item: px(6.),
        });
        browser.search_origin = Some(browser.take_browse_position());
        browser.select_entry(5, Modifiers::default());
        browser.restore_row = Some(super::RowRestore {
            position: 2,
            offset_in_item: px(0.),
        });

        let state = browser.take_pane_browse_state("query".into());
        assert_eq!(state.search, "query");
        assert_eq!(
            state.position.selection.paths.first().unwrap(),
            Path::new("/5")
        );
        assert_eq!(state.position.scroll.unwrap().path, Path::new("/5"));
        let before = state.before_search.unwrap();
        assert_eq!(before.selection.paths.first().unwrap(), Path::new("/2"));
        let before_scroll = before.scroll.unwrap();
        assert_eq!(before_scroll.path, Path::new("/2"));
        assert_eq!(before_scroll.offset_in_item, px(6.));
    }

    #[test]
    fn reuses_recent_directory_only_with_matching_view_and_fresh_snapshot() {
        let mut browser = browser_with_entries();
        let DirectoryState::Ready(snapshot) = &browser.state else {
            panic!("测试目录应已加载");
        };
        let snapshot = snapshot.clone();
        let path = Path::new("/mnt/pictures");
        let mut cache = RecentDirectories::default();
        cache.insert(RecentDirectory {
            path: path.to_owned(),
            view: CachedDirectoryView {
                snapshot: snapshot.clone(),
                visible: browser.visible.clone(),
                counts: browser.child_counts.clone(),
                watch: None,
            },
            query: browser.query.clone(),
            options: browser.search_options.clone(),
            show_hidden: browser.show_hidden,
            sort: browser.sort,
        });

        let cached = cache.get(path, &browser).unwrap();
        assert!(Arc::ptr_eq(&cached.snapshot, &snapshot));
        assert_eq!(cached.visible, browser.visible);
        browser.show_hidden = true;
        assert!(cache.get(path, &browser).is_none());
        browser.show_hidden = false;
        assert!(cache.get(path, &browser).is_some());

        // 同一目录的普通视图和搜索视图各自保留，还要校验搜索选项。
        browser.set_search_pattern("query", super::SearchOptions::default());
        cache.insert(RecentDirectory {
            path: path.to_owned(),
            view: cached,
            query: browser.query.clone(),
            options: browser.search_options.clone(),
            show_hidden: browser.show_hidden,
            sort: browser.sort,
        });
        assert!(cache.get(path, &browser).is_some());
        browser.search_options.case_sensitive = true;
        assert!(cache.get(path, &browser).is_none());
        browser.query.clear();
        assert!(cache.get(path, &browser).is_some());
    }

    #[test]
    fn filling_a_partial_directory_keeps_an_untouched_viewport_at_the_top() {
        let mut browser = browser_with_entries();
        browser.coverage = super::SnapshotCoverage::Partial;
        let snapshot = match &browser.state {
            DirectoryState::Ready(snapshot) => snapshot.clone(),
            _ => panic!("测试快照应已加载"),
        };
        let mut visible = browser.visible.clone();
        visible.reverse();
        browser.replace_snapshot(snapshot, visible, None);
        assert!(browser.restore_row.is_none());
    }

    #[test]
    fn grid_scrollbar_uses_all_row_heights_after_initial_enumeration() {
        let mut browser = browser_with_entries();
        browser.coverage = super::SnapshotCoverage::Partial;
        browser.visible.truncate(4);
        browser.prepare_grid_scroll(3, px(100.), px(80.));
        assert!(!browser.scrollbar_ready());

        browser.visible.extend([4, 5, 6, 7, 8]);
        browser.coverage = super::SnapshotCoverage::Complete;
        browser.prepare_grid_scroll(3, px(100.), px(80.));
        assert!(browser.scrollbar_ready());
        let extent = browser.grid_scroll.max_offset_for_scrollbar();
        assert_eq!(extent.y, px(240.));

        browser.grid_scroll.scroll_to(gpui_kit::ListOffset {
            item_ix: 1,
            offset_in_item: px(12.),
        });
        browser.snapshot_revision += 1;
        browser.prepare_grid_scroll(3, px(100.), px(80.));
        assert_eq!(browser.grid_scroll.max_offset_for_scrollbar(), extent);
        assert_eq!(browser.grid_scroll.logical_scroll_top().item_ix, 1);
    }

    #[test]
    fn grid_appends_search_rows_without_moving_the_scroll_anchor() {
        let mut browser = browser_with_entries();
        browser.visible = vec![0, 1, 2, 3, 4];
        browser.prepare_grid_scroll(3, px(100.), px(80.));
        browser.grid_scroll.scroll_to(gpui_kit::ListOffset {
            item_ix: 1,
            offset_in_item: px(12.),
        });
        browser.visible.extend([5, 6, 7, 8]);
        browser.prepare_grid_scroll(3, px(100.), px(80.));
        assert_eq!(browser.grid_scroll.item_count(), 3);
        let top = browser.grid_scroll.logical_scroll_top();
        assert_eq!(top.item_ix, 1);
        assert_eq!(top.offset_in_item, px(12.));
    }

    #[test]
    fn grid_reflow_keeps_the_top_visible_entry_as_scroll_anchor() {
        use gpui_kit::{ListOffset, px};

        let mut browser = browser_with_entries();
        browser.prepare_grid_scroll(2, px(112.), px(64.));
        browser.grid_scroll.scroll_to(ListOffset {
            item_ix: 1,
            offset_in_item: px(11.),
        });
        assert_eq!(browser.scroll_anchor().unwrap().position, 2);

        browser.prepare_grid_scroll(1, px(144.), px(96.));
        assert_eq!(browser.grid_scroll.item_count(), 4);
        let top = browser.grid_scroll.logical_scroll_top();
        assert_eq!(top.item_ix, 2);
        assert_eq!(top.offset_in_item, px(11.));
    }

    #[test]
    fn resuming_a_tab_keeps_its_snapshot_and_scroll_offset() {
        use gpui_kit::ListOffset;

        let mut browser = browser_with_entries();
        let DirectoryState::Ready(snapshot) = &browser.state else {
            panic!("测试目录应已加载");
        };
        let snapshot = snapshot.clone();
        browser.prepare_grid_scroll(2, px(112.), px(64.));
        let top = ListOffset {
            item_ix: 1,
            offset_in_item: px(11.),
        };
        browser.grid_scroll.scroll_to(top);
        browser.select_entry(5, Modifiers::default());
        browser.suspend();

        browser.resume(72, true);
        browser.prepare_grid_scroll(2, px(112.), px(64.));
        assert_eq!(browser.snapshot_revision, 73);
        assert!(
            matches!(&browser.state, DirectoryState::Ready(current) if Arc::ptr_eq(current, &snapshot))
        );
        assert_eq!(browser.grid_scroll.logical_scroll_top(), top);
        assert_eq!(selected_names(&browser), ["5"]);

        browser.resume(73, false);
        assert_eq!(
            browser.grid_scroll.logical_scroll_top(),
            ListOffset::default()
        );
        assert_eq!(browser.selection_len(), 0);
    }

    #[test]
    fn cached_watch_replays_contiguous_events_in_the_same_pane() {
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

        let pane = uuid::Uuid::new_v4();
        let status = std::rc::Rc::new(super::WatchStatus::default());
        let events = Arc::new(AtomicU64::new(0));
        status.events.replace(Some(events.clone()));
        let cached = super::CachedWatch {
            pane_id: pane,
            task: std::rc::Rc::new(super::DirectoryWatchTask {
                _task: gpui_kit::Task::ready(()),
                recursive: false,
                ready: async_channel::bounded(1).1,
                status: status.clone(),
            }),
            revision: (0, 0),
        };
        assert!(cached.can_attach(pane));
        assert!(!cached.can_attach(uuid::Uuid::new_v4()));
        let changed = Path::new("/media/photo.jpg").to_owned();
        events.store(3, Relaxed);
        status.record(vfs::DirectoryChanges {
            since: 0,
            through: 2,
            paths: Some(std::collections::HashSet::from([changed.clone()])),
        });
        assert!(status.changes_since(0).is_none());
        status.record(vfs::DirectoryChanges {
            since: 2,
            through: 3,
            paths: Some(std::collections::HashSet::from([changed.clone()])),
        });
        assert_eq!(
            status.changes_since(0),
            Some((std::collections::HashSet::from([changed]), 3))
        );
        status.failed.set(true);
        assert!(!cached.can_attach(pane));
    }

    #[test]
    fn resuming_rechecks_a_changed_or_failed_watch() {
        use gpui_kit::Task;
        use std::rc::Rc;

        let mut browser = browser_with_entries();
        let status = Rc::new(super::WatchStatus::default());
        browser.directory_watch = Some(Rc::new(super::DirectoryWatchTask {
            _task: Task::ready(()),
            recursive: false,
            ready: async_channel::bounded(1).1,
            status: status.clone(),
        }));
        assert!(browser.can_suspend(true));
        assert!(!browser.resume(1, true));
        status.dirty.set(true);
        assert!(browser.resume(2, true));
        assert!(!browser.resume(3, true));
        status.failed.set(true);
        assert!(browser.resume(4, true));
    }
}
