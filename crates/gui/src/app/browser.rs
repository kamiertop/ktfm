use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use super::App;
use gpui_kit::{
    AppContext, Bounds, Context, ListAlignment, ListOffset, ListState, Modifiers, Pixels, Point,
    Result, Task, UniformListScrollHandle, Window, point, px,
};
use settings::config::tab::Location;
use vfs::{DirectoryWatch, Entry, EntryKind};

use daemon::browse::{
    ChildCount, ChildCountMonitor, DirectorySnapshot, FileSort, NameMatcher, ReadSource,
};

mod search;
pub(super) use search::SearchOptions;

const ESTIMATED_GRID_ROW_PADDING: Pixels = px(60.);

const RECENT_DIRECTORY_LIMIT: usize = 8;
const RECENT_ENTRY_LIMIT: usize = 20_000;

#[derive(Default)]
pub(super) struct RecentDirectories(VecDeque<RecentDirectory>);

struct RecentDirectory {
    path: PathBuf,
    snapshot: Arc<DirectorySnapshot>,
    visible: Vec<usize>,
    query: String,
    show_hidden: bool,
    sort: FileSort,
}

impl RecentDirectories {
    fn get(
        &mut self,
        path: &Path,
        browser: &Browser,
    ) -> Option<(Arc<DirectorySnapshot>, Vec<usize>)> {
        let index = self.0.iter().position(|entry| {
            entry.path == path
                && entry.query == browser.query
                && entry.show_hidden == browser.show_hidden
                && entry.sort == browser.sort
        })?;
        let entry = self.0.remove(index)?;
        let result = (entry.snapshot.clone(), entry.visible.clone());
        self.0.push_back(entry);
        Some(result)
    }

    fn insert(&mut self, entry: RecentDirectory) {
        self.0.retain(|cached| cached.path != entry.path);
        if entry.snapshot.directory.entries.len() <= RECENT_ENTRY_LIMIT {
            self.0.push_back(entry);
        }
        while self.0.len() > RECENT_DIRECTORY_LIMIT
            || self
                .0
                .iter()
                .map(|entry| entry.snapshot.directory.entries.len())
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

#[derive(Default)]
pub(super) struct TabBrowseState {
    pub(super) search: String,
    pub(super) search_options: SearchOptions,
    pub(super) position: BrowsePosition,
    before_search: Option<BrowsePosition>,
}

#[derive(Default)]
pub(super) struct BrowsePosition {
    selection: Selection,
    pub(super) scroll: Option<ScrollAnchor>,
}

impl TabBrowseState {
    /// 历史导航返回时只需要恢复滚动位置。
    pub(super) fn from_scroll(scroll: ScrollAnchor) -> Self {
        Self {
            position: BrowsePosition {
                scroll: Some(scroll),
                ..BrowsePosition::default()
            },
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
    icon_size: Pixels,
    revision: u64,
}

#[derive(Default)]
struct Selection {
    paths: BTreeSet<PathBuf>,
    anchor: Option<PathBuf>,
    range_end: Option<PathBuf>,
}

pub(super) type SelectionHitboxes = Rc<RefCell<Vec<(usize, Bounds<Pixels>)>>>;

struct SelectionDrag {
    start: Point<Pixels>,
    bounds: Option<Bounds<Pixels>>,
    modifiers: Modifiers,
    original: BTreeSet<PathBuf>,
    revision: u64,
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

pub(super) struct Browser {
    pub(super) state: DirectoryState,
    pub(super) query: String,
    pub(super) search_options: SearchOptions,
    matcher: Result<NameMatcher, String>,
    pub(super) show_hidden: bool,
    pub(super) visible: Vec<usize>,
    sort: FileSort,
    child_counts: HashMap<usize, ChildCount>,
    child_count_scope: Option<ChildCountScope>,
    child_count_task: Option<ReadTask>,
    selection: Selection,
    pub(super) selection_hitboxes: SelectionHitboxes,
    selection_drag: Option<SelectionDrag>,
    pub(super) reveal_path: Option<PathBuf>,
    pub(super) reveal_row: Option<usize>,
    pub(super) scroll: UniformListScrollHandle,
    pub(super) scroll_layout: Option<(usize, Pixels)>,
    pub(super) grid_scroll: ListState,
    grid_layout: Option<GridScrollLayout>,
    grid_entry_count: usize,
    search_base: Option<search::BrowseBeforeSearch>,
    search_origin: Option<BrowsePosition>,
    pub(super) restore_row: Option<RowRestore>,
    pub(super) tab_restore: Option<TabBrowseState>,
    pub(super) action_error: Option<String>,
    pub(super) filtering: FilterPhase,
    pub(super) snapshot_revision: u64,
    read_task: Option<ReadTask>,
    directory_watch: Option<DirectoryWatchTask>,
    watch_show_hidden: Arc<AtomicBool>,
    refresh_pending: bool,
    filter_task: Option<ReadTask>,
    size_read: Option<SizeRead>,
}

#[derive(Clone, Copy)]
pub(super) enum FileSelectionDirection {
    Up,
    Down,
    Left,
    Right,
}

impl FileSelectionDirection {
    fn target(
        self,
        position: Option<usize>,
        count: usize,
        columns: Option<usize>,
    ) -> Option<usize> {
        let last = count.checked_sub(1)?;
        let width = columns.unwrap_or(1);
        if columns.is_none() && matches!(self, Self::Left | Self::Right) {
            return None;
        }
        let Some(position) = position else {
            return Some(if matches!(self, Self::Up | Self::Left) {
                last
            } else {
                0
            });
        };
        match self {
            Self::Up => position.checked_sub(width),
            Self::Down if position / width < last / width => Some((position + width).min(last)),
            Self::Left if !position.is_multiple_of(width) => Some(position - 1),
            Self::Right if position < last && position % width < width - 1 => Some(position + 1),
            _ => None,
        }
    }
}

impl Browser {
    pub(super) fn take_tab_browse_state(&mut self, search: String) -> TabBrowseState {
        TabBrowseState {
            search,
            search_options: self.search_options,
            position: self.take_browse_position(),
            before_search: self.search_origin.take(),
        }
    }

    fn take_browse_position(&mut self) -> BrowsePosition {
        self.selection_drag = None;
        // 快速切换时，保留还没应用到视图的选区和滚动位置。
        if let Some(saved) = self.tab_restore.take() {
            return saved.position;
        }
        BrowsePosition {
            scroll: self.scroll_anchor(),
            selection: std::mem::take(&mut self.selection),
        }
    }

    fn snapshot(&self) -> Option<&DirectorySnapshot> {
        match &self.state {
            DirectoryState::Ready(snapshot) => Some(snapshot),
            _ => None,
        }
    }

    pub(super) fn entry(&self, index: usize) -> Option<&Entry> {
        self.snapshot()?.directory.entries.get(index)
    }

    pub(super) fn selection_len(&self) -> usize {
        self.selection.paths.len()
    }

    pub(super) fn selected_size(&self) -> Option<&SelectedSize> {
        self.size_read.as_ref().map(|read| &read.size)
    }

    pub(super) fn is_selected(&self, path: &Path) -> bool {
        self.selection.paths.contains(path)
    }

    pub(super) fn single_selected_entry(&self) -> Option<&Entry> {
        if self.selection_len() != 1 {
            return None;
        }
        let snapshot = self.snapshot()?;
        let path = self.selection.paths.first()?;
        snapshot.directory.entries.get(*snapshot.indices.get(path)?)
    }

    pub(super) fn selected_entries(&self) -> impl Iterator<Item = &Entry> {
        let snapshot = self.snapshot();
        let mut indices = self
            .selection
            .paths
            .iter()
            .filter_map(|path| snapshot?.indices.get(path).copied())
            .collect::<Vec<_>>();
        // 批量操作继续按列表顺序执行。
        indices.sort_unstable();
        indices
            .into_iter()
            .filter_map(move |index| self.entry(index))
    }

    pub(super) fn clear_selection(&mut self) {
        self.selection = Selection::default();
        self.reveal_path = None;
        self.reveal_row = None;
    }

    pub(super) fn begin_selection_drag(&mut self, start: Point<Pixels>, modifiers: Modifiers) {
        self.selection_drag = Some(SelectionDrag {
            start,
            bounds: None,
            modifiers,
            original: if modifiers.control || modifiers.shift {
                self.selection.paths.clone()
            } else {
                BTreeSet::new()
            },
            revision: self.snapshot_revision,
        });
    }

    pub(super) fn record_selection_hitbox(
        &self,
        index: usize,
    ) -> impl FnOnce(Bounds<Pixels>, &mut Window, &mut gpui_kit::App) + use<> {
        let hitboxes = self.selection_hitboxes.clone();
        move |bounds, window, _| {
            let bounds = bounds.intersect(&window.content_mask().bounds);
            if bounds.size.width > Pixels::ZERO && bounds.size.height > Pixels::ZERO {
                hitboxes.borrow_mut().push((index, bounds));
            }
        }
    }

    pub(super) fn update_selection_drag(
        &mut self,
        position: Point<Pixels>,
        viewport: Bounds<Pixels>,
    ) -> bool {
        let Some(drag) = &mut self.selection_drag else {
            return false;
        };
        if drag.revision != self.snapshot_revision {
            return false;
        }
        let position = position.clamp(&viewport.origin, &viewport.bottom_right());
        let start = drag.start.clamp(&viewport.origin, &viewport.bottom_right());
        let (left, right) = (start.x.min(position.x), start.x.max(position.x));
        let (top, bottom) = (start.y.min(position.y), start.y.max(position.y));
        if drag.bounds.is_none() && (right - left).max(bottom - top) < px(4.) {
            return false;
        }
        let bounds = Bounds::from_corners(
            point(left, top),
            point(right.max(left + px(1.)), bottom.max(top + px(1.))),
        );
        drag.bounds = Some(bounds);
        let mut paths = drag.original.clone();
        let modifiers = drag.modifiers;
        let mut touched = HashSet::new();
        let mut first = None;
        for (index, hitbox) in self.selection_hitboxes.borrow().iter() {
            if bounds.intersects(hitbox)
                && touched.insert(*index)
                && let Some(entry) = self.entry(*index)
                && (!modifiers.control || !paths.remove(&entry.path))
            {
                paths.insert(entry.path.clone());
                first.get_or_insert_with(|| entry.path.clone());
            }
        }
        if !(modifiers.control || modifiers.shift) || self.selection.anchor.is_none() {
            self.selection.anchor = first;
        }
        self.selection.paths = paths;
        self.selection.range_end = None;
        self.tab_restore = None;
        self.reveal_path = None;
        self.reveal_row = None;
        true
    }

    pub(super) fn selection_drag_bounds(&self) -> Option<Bounds<Pixels>> {
        self.selection_drag
            .as_ref()
            .filter(|drag| drag.revision == self.snapshot_revision)?
            .bounds
    }

    pub(super) fn finish_selection_drag(&mut self) -> bool {
        self.selection_drag
            .take()
            .is_some_and(|drag| drag.bounds.is_some())
    }

    pub(super) fn select_all(&mut self) {
        self.clear_selection();
        self.tab_restore = None;
        let paths: BTreeSet<_> = self
            .visible
            .iter()
            .filter_map(|&index| self.entry(index).map(|entry| entry.path.clone()))
            .collect();
        self.selection.anchor = self
            .visible
            .first()
            .and_then(|&index| self.entry(index))
            .map(|entry| entry.path.clone());
        self.selection.paths = paths;
    }

    fn select_entry(&mut self, index: usize, modifiers: Modifiers) {
        let Some(path) = self.entry(index).map(|entry| entry.path.clone()) else {
            return;
        };
        self.tab_restore = None;
        self.reveal_path = None;
        self.reveal_row = None;
        if modifiers.shift
            && let Some(start) = self
                .selection
                .anchor
                .as_deref()
                .and_then(|anchor| self.visible_position(anchor))
            && let Some(end) = self.visible.iter().position(|&entry| entry == index)
        {
            let paths: Vec<_> = self.visible[start.min(end)..=start.max(end)]
                .iter()
                .filter_map(|&index| self.entry(index).map(|entry| entry.path.clone()))
                .collect();
            if !modifiers.control {
                self.selection.paths.clear();
            }
            self.selection.paths.extend(paths);
            self.selection.range_end = Some(path);
            return;
        }
        if modifiers.control {
            if !self.selection.paths.remove(&path) {
                self.selection.paths.insert(path.clone());
            }
        } else {
            self.selection.paths.clear();
            self.selection.paths.insert(path.clone());
        }
        self.selection.anchor = Some(path);
        self.selection.range_end = None;
    }

    fn move_selection(
        &mut self,
        direction: FileSelectionDirection,
        columns: Option<usize>,
        extend: bool,
    ) -> bool {
        let anchor = self.selection.anchor.as_deref();
        let cursor = if extend {
            self.selection.range_end.as_deref().or(anchor)
        } else {
            anchor
        };
        let current = if self.selection.paths.is_empty() {
            None
        } else {
            cursor
                .filter(|path| self.is_selected(path))
                .and_then(|path| self.visible_position(path))
                .or_else(|| {
                    self.visible.iter().position(|&index| {
                        self.entry(index)
                            .is_some_and(|entry| self.is_selected(&entry.path))
                    })
                })
        };
        let Some(target) = direction.target(current, self.visible.len(), columns) else {
            return false;
        };
        let shift = extend && current.is_some();
        if shift
            && anchor
                .filter(|path| self.is_selected(path))
                .and_then(|path| self.visible_position(path))
                .is_none()
        {
            self.selection.anchor = current
                .and_then(|position| self.entry(self.visible[position]))
                .map(|entry| entry.path.clone());
        }
        self.select_entry(
            self.visible[target],
            Modifiers {
                shift,
                ..Default::default()
            },
        );
        self.restore_row = None;
        self.reveal_row = Some(target);
        true
    }

    pub(super) fn select_for_context_menu(&mut self, index: usize) -> bool {
        if self
            .entry(index)
            .is_none_or(|entry| self.is_selected(&entry.path))
        {
            return false;
        }
        self.select_entry(index, Modifiers::default());
        true
    }

    fn prune_selection(&mut self, drop_missing: bool) {
        let DirectoryState::Ready(snapshot) = &self.state else {
            return;
        };
        if self.selection.paths.is_empty()
            && self.selection.anchor.is_none()
            && self.selection_drag.is_none()
        {
            return;
        }
        let visible_indices: HashSet<_> = self.visible.iter().copied().collect();
        let visible = |path: &Path| {
            snapshot.indices.get(path).is_some_and(|index| {
                visible_indices.contains(index)
                    && (!drop_missing
                        || snapshot.directory.entries[*index].kind != EntryKind::Missing)
            })
        };
        self.selection.paths.retain(|path| visible(path));
        if let Some(drag) = &mut self.selection_drag {
            drag.original.retain(|path| visible(path));
        }
        if self
            .selection
            .range_end
            .as_deref()
            .is_some_and(|path| !visible(path))
        {
            self.selection.range_end = None;
        }
        if self
            .selection
            .anchor
            .as_deref()
            .is_some_and(|path| !visible(path))
        {
            self.selection.anchor = None;
        }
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

    pub(super) fn prepare_grid_scroll(
        &mut self,
        columns: usize,
        tile_width: Pixels,
        icon_size: Pixels,
    ) {
        let layout = GridScrollLayout {
            columns,
            tile_width,
            icon_size,
            revision: self.snapshot_revision,
        };
        let rows = self.visible.len().div_ceil(columns);
        let previous_rows = self.grid_scroll.item_count();
        if self.grid_layout.as_ref() == Some(&layout) && self.visible.len() > self.grid_entry_count
        {
            if previous_rows > 0 && !self.grid_entry_count.is_multiple_of(columns) {
                self.grid_scroll
                    .remeasure_items(previous_rows - 1..previous_rows);
            }
            if rows > previous_rows {
                self.grid_scroll
                    .splice(previous_rows..previous_rows, rows - previous_rows);
            }
        } else if self.grid_layout.as_ref() != Some(&layout) || rows != previous_rows {
            if let Some(previous) = &self.grid_layout
                && previous.columns == columns
                && previous.revision == layout.revision
                && self.grid_scroll.item_count() == rows
            {
                self.grid_scroll.remeasure();
            } else {
                let previous_top = self.grid_layout.as_ref().map(|previous| {
                    let top = self.grid_scroll.logical_scroll_top();
                    ListOffset {
                        item_ix: top.item_ix * previous.columns / columns,
                        offset_in_item: top.offset_in_item,
                    }
                });
                // 列数改变后沿用原首行的文件定位，并保留行内滚动偏移。
                self.grid_scroll
                    .reset_with_uniform_height(rows, icon_size + ESTIMATED_GRID_ROW_PADDING);
                if let Some(top) = previous_top {
                    self.grid_scroll.scroll_to(top);
                }
            }
            self.grid_layout = Some(layout);
        }
        self.grid_entry_count = self.visible.len();
    }

    pub(super) fn reset_grid_scroll(&mut self) {
        self.grid_scroll.reset(0);
        self.grid_layout = None;
        self.grid_entry_count = 0;
    }

    pub(super) fn new(show_hidden: bool) -> Self {
        Self {
            state: DirectoryState::Unavailable,
            query: String::new(),
            search_options: SearchOptions::default(),
            matcher: Ok(NameMatcher::All),
            show_hidden,
            visible: Vec::new(),
            sort: FileSort::default(),
            child_counts: HashMap::new(),
            child_count_scope: None,
            child_count_task: None,
            selection: Selection::default(),
            selection_hitboxes: SelectionHitboxes::default(),
            selection_drag: None,
            reveal_path: None,
            reveal_row: None,
            scroll: UniformListScrollHandle::new(),
            scroll_layout: None,
            grid_scroll: ListState::new(0, ListAlignment::Top, px(400.)),
            grid_layout: None,
            grid_entry_count: 0,
            search_base: None,
            search_origin: None,
            restore_row: None,
            tab_restore: None,
            action_error: None,
            filtering: FilterPhase::Idle,
            snapshot_revision: 0,
            read_task: None,
            directory_watch: None,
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
        let browser = &mut self.panes[self.pane_target].browser;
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
        let pane = &mut self.panes[self.pane_target];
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
                                let browser = &mut this.panes[this.pane_target].browser;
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
        let pane = &mut self.panes[self.pane_target];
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
                if let Some(pane) = app.panes.iter_mut().find(|pane| pane.id == pane_id)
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

    pub(super) fn load_directory(&mut self, _window: &Window, cx: &mut Context<Self>) {
        let source = self.read_source(cx);
        let tag_pending = matches!(source, Some(ReadSource::MissingTag))
            .then(|| self.tag_state.read(cx))
            .filter(|state| state.loaded_tags().is_none())
            .map(|state| match state.load_error() {
                Some(error) => DirectoryState::Failed(error.to_owned()),
                None => DirectoryState::Loading { show_message: true },
            });
        let browser = &mut self.panes[self.pane_target].browser;
        browser.reset_entries();
        browser.search_base = None;
        browser.search_origin = browser
            .tab_restore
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
            if self.recursive_search() {
                self.start_directory_search(search::SearchUpdate::Navigation, cx);
                return;
            }
            self.watch_directory(path, cx);
            self.restore_cached_directory(path);
        }
        self.read_snapshot(source, cx);
    }

    fn restore_cached_directory(&mut self, path: &Path) {
        if let Some((snapshot, visible)) = self
            .recent_directories
            .get(path, &self.panes[self.pane_target].browser)
        {
            self.replace_snapshot(snapshot, visible, None);
        }
    }

    fn watch_directory(&mut self, path: &Path, cx: &mut Context<Self>) {
        let recursive = self.recursive_search() && self.pane().browser.search_error().is_none();
        let pane = &mut self.panes[self.pane_target];
        if pane
            .browser
            .directory_watch
            .as_ref()
            .is_some_and(|watch| watch.recursive == recursive)
        {
            return;
        }
        let pane_id = pane.id;
        let path = path.to_owned();
        let show_hidden = pane.browser.watch_show_hidden.clone();
        let executor = cx.background_executor().clone();
        let (watch_started, ready) = async_channel::bounded(1);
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
            watch_started.close();
            let watch = match watch {
                Ok(watch) => watch,
                Err(error) => {
                    tracing::warn!(%error, "无法监听目录");
                    let _ = this.update(cx, |this, _| {
                        this.with_pane(pane_id, |this| {
                            this.panes[this.pane_target].browser.directory_watch = None;
                        });
                    });
                    return;
                }
            };
            while watch.changed().await {
                // 合并复制、解压等短时间内连续产生的文件系统事件。
                executor.timer(Duration::from_millis(120)).await;
                watch.coalesce();
                if this
                    .update(cx, |this, cx| {
                        this.with_pane(pane_id, |this| this.refresh_directory(cx))
                    })
                    .ok()
                    .flatten()
                    .is_none()
                {
                    break;
                }
            }
        });
        pane.browser.directory_watch = Some(DirectoryWatchTask {
            _task: task,
            recursive,
            ready,
        });
    }

    pub(super) fn refresh_after_file_operation(
        &mut self,
        reveal: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.panes[self.pane_target].browser.read_task = None;
        self.panes[self.pane_target].browser.refresh_pending = false;
        self.panes[self.pane_target].browser.reveal_path = reveal;
        self.refresh_directory(cx);
    }

    fn read_source(&self, cx: &Context<Self>) -> Option<ReadSource> {
        self.current_location().map(|location| match location {
            Location::Directory { path } => ReadSource::Directory(path.0.clone()),
            Location::Tag { id } => self
                .tags(cx)
                .get(*id)
                .map_or(ReadSource::MissingTag, |tag| {
                    ReadSource::Tag(tag.paths.iter().map(|path| path.0.clone()).collect())
                }),
        })
    }

    pub(super) fn refresh_directory(&mut self, cx: &mut Context<Self>) {
        if self.panes[self.pane_target].browser.read_task.is_some() {
            self.panes[self.pane_target].browser.refresh_pending = true;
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
            self.read_snapshot(source, cx);
        }
    }

    fn read_snapshot(&mut self, source: ReadSource, cx: &mut Context<Self>) {
        let pane_id = self.panes[self.pane_target].id;
        let directory_path = match &source {
            ReadSource::Directory(path) => Some(path.clone()),
            _ => None,
        };
        let pane = &mut self.panes[self.pane_target];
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
        let query = browser.query.clone();
        let options = browser.search_options;
        let matcher = browser.matcher.clone().ok();
        let sort = browser.sort;
        let previous_counts = browser.child_counts_for_sort(sort);
        let show_hidden = browser.show_hidden;
        let watch_ready = browser
            .directory_watch
            .as_ref()
            .map(|watch| watch.ready.clone());
        let read = cx.background_spawn(async move {
            if let Some(ready) = watch_ready {
                // 先注册监听再读快照，避免两者之间的变更漏报。
                let _ = ready.recv().await;
            }
            let directory = DirectorySnapshot::read(source, &read_cancelled)?;
            let counts = previous_counts
                .map(|(previous, counts)| directory.remap_child_counts(&previous, &counts));
            let visible = directory.visible_entries(
                matcher.as_ref(),
                show_hidden,
                sort,
                counts.as_ref().unwrap_or(&HashMap::new()),
                &read_cancelled,
            );
            Ok::<_, std::io::Error>((directory, visible, counts, query))
        });
        let task = cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |this, cx| {
                this.with_pane(pane_id, |this| {
                    if this.panes[this.pane_target].browser.snapshot_revision != snapshot_revision {
                        return;
                    }
                    this.panes[this.pane_target].browser.read_task = None;
                    let mut refresh_pending =
                        std::mem::take(&mut this.panes[this.pane_target].browser.refresh_pending);
                    match result {
                        Ok((directory, visible, counts, query)) => {
                            let filter_matches = query
                                == this.panes[this.pane_target].browser.query
                                && options == this.panes[this.pane_target].browser.search_options
                                && show_hidden == this.panes[this.pane_target].browser.show_hidden
                                && sort == this.panes[this.pane_target].browser.sort;
                            if filter_matches {
                                let snapshot = Arc::new(directory);
                                if let Some(path) = directory_path {
                                    this.recent_directories.insert(RecentDirectory {
                                        path,
                                        snapshot: snapshot.clone(),
                                        visible: visible.clone(),
                                        query,
                                        show_hidden,
                                        sort,
                                    });
                                }
                                this.replace_snapshot(snapshot, visible, counts);
                            } else if matches!(
                                this.panes[this.pane_target].browser.state,
                                DirectoryState::Ready(_)
                            ) {
                                // 旧索引仍对应当前快照，等后台按最新筛选条件读完再替换。
                                refresh_pending = true;
                            } else {
                                this.panes[this.pane_target].browser.state =
                                    DirectoryState::Ready(Arc::new(directory));
                                this.filter_directory(false, false, cx);
                            }
                        }
                        Err(error) => {
                            if let Some(path) = directory_path {
                                this.recent_directories.remove_under(&path);
                            }
                            let browser = &mut this.panes[this.pane_target].browser;
                            browser.snapshot_revision += 1;
                            browser.stop_child_counts();
                            browser.child_counts.clear();
                            browser.filter_task = None;
                            browser.filtering = FilterPhase::Idle;
                            browser.visible.clear();
                            browser.clear_selection();
                            browser.state = DirectoryState::Failed(error.to_string());
                        }
                    }
                    if refresh_pending {
                        this.refresh_directory(cx);
                    }
                    cx.notify();
                });
            });
        });
        browser.read_task = Some(ReadTask {
            cancelled,
            _task: task,
        });
        if show_loading_later {
            let timer = cx.background_executor().timer(Duration::from_millis(120));
            cx.spawn(async move |app, cx| {
                timer.await;
                let _ = app.update(cx, |app, cx| {
                    app.with_pane(pane_id, |app| {
                        let browser = &mut app.panes[app.pane_target].browser;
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

    fn replace_snapshot(
        &mut self,
        snapshot: Arc<DirectorySnapshot>,
        visible: Vec<usize>,
        counts: Option<HashMap<usize, ChildCount>>,
    ) {
        let browser = &mut self.panes[self.pane_target].browser;
        // 刷新时按路径保留滚动锚点，文件插入或移除后仍能回到附近。
        let scroll = browser.scroll_anchor();
        browser.snapshot_revision += 1;
        browser.filter_task = None;
        browser.filtering = FilterPhase::Idle;
        browser.stop_child_counts();
        // 保留仍存在的目录计数，让监听任务在后台校验，避免大小列闪回占位符。
        browser.child_counts = counts.unwrap_or_else(|| {
            browser.snapshot().map_or_else(HashMap::new, |previous| {
                snapshot.remap_child_counts(previous, &browser.child_counts)
            })
        });
        browser.state = DirectoryState::Ready(snapshot);
        browser.visible = visible;
        browser.prune_selection(false);
        if let Some(anchor) = scroll
            && browser.visible_position(&anchor.path) != Some(anchor.position)
        {
            browser.restore_scroll(&anchor);
        }
        self.restore_snapshot_position();
    }

    fn restore_snapshot_position(&mut self) {
        let browser = &mut self.panes[self.pane_target].browser;
        if let Some(saved) = browser.tab_restore.take() {
            browser.selection = saved.position.selection;
            browser.prune_selection(true);
            if let Some(anchor) = saved.position.scroll {
                browser.restore_scroll(&anchor);
            }
        }
        if let Some(path) = browser.reveal_path.take()
            && let Some(position) = browser.visible_position(&path)
        {
            browser.selection.paths = BTreeSet::from([path.clone()]);
            browser.selection.anchor = Some(path);
            browser.selection.range_end = None;
            browser.restore_row = None;
            browser.reveal_row = Some(position);
        }
    }

    pub(super) fn set_show_hidden_files(&mut self, show: bool, cx: &mut Context<Self>) {
        let browser = &mut self.panes[self.pane_target].browser;
        if browser.show_hidden == show {
            return;
        }
        browser.show_hidden = show;
        browser.watch_show_hidden.store(show, Relaxed);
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
        let pane_id = self.panes[self.pane_target].id;
        let browser = &mut self.panes[self.pane_target].browser;
        let DirectoryState::Ready(directory) = &browser.state else {
            return;
        };
        let directory = directory.clone();
        let snapshot_revision = browser.snapshot_revision;
        let matcher = if recursive && browser.matcher.is_ok() {
            Some(NameMatcher::All)
        } else {
            browser.matcher.clone().ok()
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
                    let browser = &mut this.panes[this.pane_target].browser;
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
        let pane = &mut self.panes[self.active_pane];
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
        let pane_id = self.panes[self.active_pane].id;
        self.with_pane(pane_id, |this| {
            let Some(entry) = this.pane().browser.single_selected_entry() else {
                return;
            };
            let kind = entry.kind;
            match kind {
                EntryKind::Directory => this.navigate(entry.path.clone(), window, cx),
                EntryKind::File | EntryKind::Symlink => {
                    this.open_file_target(entry.path.clone(), kind, window, cx);
                }
                _ => {}
            }
        });
    }

    pub(super) fn entry_target(&self, index: usize) -> Option<(PathBuf, EntryKind)> {
        let entry = self.panes[self.pane_target].browser.entry(index)?;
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
            self.panes[self.pane_target]
                .browser
                .select_entry(index, modifiers);
            cx.notify();
            return;
        }
        let activation = cx
            .global::<super::preferences::ActivePreferences>()
            .0
            .general
            .activation_policy;
        let clicks = match activation {
            settings::config::general::ActivationPolicy::Single => 1,
            settings::config::general::ActivationPolicy::Double => 2,
        };
        if kind == EntryKind::Directory && click_count == clicks {
            self.navigate(path, window, cx);
            return;
        }
        self.panes[self.pane_target]
            .browser
            .select_entry(index, modifiers);
        cx.notify();
        if click_count != clicks || !matches!(kind, EntryKind::File | EntryKind::Symlink) {
            return;
        }

        self.open_file_target(path, kind, window, cx);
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
        let pane_id = self.panes[self.pane_target].id;
        let navigation_revision = self.panes[self.pane_target].navigation_revision;
        self.panes[self.pane_target].browser.action_error = None;
        cx.notify();
        let open = cx.background_spawn(async move {
            if kind == EntryKind::Symlink {
                let target = path.metadata()?;
                if target.is_dir() {
                    return Ok(Some(path));
                }
                if !target.is_file() {
                    return Err(std::io::Error::other("链接目标不是普通文件或目录"));
                }
            }
            open(&path)?;
            Ok::<_, std::io::Error>(None)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = open.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.with_pane(pane_id, |this| {
                    if this.panes[this.pane_target].navigation_revision != navigation_revision {
                        return;
                    }
                    match result {
                        Ok(Some(path)) => this.navigate(path, window, cx),
                        Ok(None) => {}
                        Err(error) => {
                            this.panes[this.pane_target].browser.action_error =
                                Some(format!("无法打开：{error}"));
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
    use gpui_kit::{Bounds, Modifiers, point, px, size};
    use std::path::Path;
    use std::sync::Arc;

    use super::{Browser, DirectoryState, RecentDirectories, RecentDirectory};
    use vfs::{Directory, Entry, EntryKind};

    fn browser_with_entries() -> Browser {
        let mut browser = Browser::new(false);
        let entries = (0..9)
            .map(|index| Entry {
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

    fn selected_names(browser: &Browser) -> Vec<&str> {
        browser
            .selected_entries()
            .map(|entry| entry.name.to_str().unwrap())
            .collect()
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

        let state = browser.take_tab_browse_state("query".into());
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
    fn arrow_selection_follows_visible_order_and_reveals_the_target() {
        use super::FileSelectionDirection::{Down, Left, Up};

        let mut browser = browser_with_entries();
        browser.visible = vec![5, 2, 8, 0];
        assert!(browser.move_selection(Down, None, false));
        assert_eq!(selected_names(&browser), ["5"]);
        assert_eq!(browser.reveal_row, Some(0));

        assert!(browser.move_selection(Down, None, false));
        assert_eq!(selected_names(&browser), ["2"]);
        assert_eq!(browser.reveal_row, Some(1));

        assert!(!browser.move_selection(Left, None, false));
        assert!(browser.move_selection(Up, None, false));
        assert!(!browser.move_selection(Up, None, false));
        assert_eq!(selected_names(&browser), ["5"]);
    }

    #[test]
    fn grid_arrows_keep_the_column_and_clamp_to_the_last_card() {
        use super::FileSelectionDirection::{Down, Left, Right, Up};

        assert_eq!(Down.target(None, 0, Some(3)), None);
        assert_eq!(Up.target(None, 5, Some(3)), Some(4));
        assert_eq!(Down.target(Some(2), 5, Some(3)), Some(4));
        assert_eq!(Up.target(Some(4), 5, Some(3)), Some(1));
        assert_eq!(Left.target(Some(3), 5, Some(3)), None);
        assert_eq!(Right.target(Some(2), 5, Some(3)), None);
        assert_eq!(Right.target(Some(3), 5, Some(3)), Some(4));
        assert_eq!(Down.target(Some(4), 5, Some(3)), None);
    }

    #[test]
    fn shift_arrows_extend_and_contract_the_range_from_its_end() {
        use super::FileSelectionDirection::{Down, Left, Right, Up};

        let mut browser = browser_with_entries();
        browser.visible = vec![2, 5, 8];
        assert!(browser.move_selection(Down, None, true));
        assert_eq!(selected_names(&browser), ["2"]);
        browser.select_entry(
            5,
            Modifiers {
                shift: true,
                ..Default::default()
            },
        );
        assert!(browser.move_selection(Down, None, true));
        assert_eq!(selected_names(&browser), ["2", "5", "8"]);
        assert_eq!(browser.reveal_row, Some(2));
        assert!(browser.move_selection(Up, None, true));
        assert_eq!(selected_names(&browser), ["2", "5"]);
        assert!(browser.move_selection(Up, None, true));
        assert_eq!(selected_names(&browser), ["2"]);

        browser.visible = (0..9).collect();
        browser.select_entry(1, Modifiers::default());
        assert!(browser.move_selection(Down, Some(3), true));
        assert!(browser.move_selection(Right, Some(3), true));
        assert_eq!(selected_names(&browser), ["1", "2", "3", "4", "5"]);
        assert!(browser.move_selection(Left, Some(3), true));
        assert!(browser.move_selection(Up, Some(3), true));
        assert_eq!(selected_names(&browser), ["1"]);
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
            snapshot: snapshot.clone(),
            visible: browser.visible.clone(),
            query: browser.query.clone(),
            show_hidden: browser.show_hidden,
            sort: browser.sort,
        });

        let (cached, visible) = cache.get(path, &browser).unwrap();
        assert!(Arc::ptr_eq(&cached, &snapshot));
        assert_eq!(visible, browser.visible);
        browser.show_hidden = true;
        assert!(cache.get(path, &browser).is_none());
        browser.show_hidden = false;
        assert!(cache.get(path, &browser).is_some());
    }

    #[test]
    fn range_selection_follows_reordered_rows() {
        let mut browser = browser_with_entries();
        browser.visible = vec![5, 0, 8, 2];
        browser.select_entry(5, Modifiers::default());
        browser.select_entry(
            8,
            Modifiers {
                shift: true,
                ..Modifiers::default()
            },
        );
        assert_eq!(selected_names(&browser), ["0", "5", "8"]);
        assert_eq!(browser.visible_position(Path::new("/0")), Some(1));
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
    fn range_selection_respects_filter_and_control_click_toggles() {
        let mut browser = browser_with_entries();
        browser.select_entry(2, Modifiers::default());
        browser.select_entry(
            8,
            Modifiers {
                shift: true,
                ..Default::default()
            },
        );
        assert_eq!(selected_names(&browser), ["2", "5", "8"]);
        browser.select_entry(
            5,
            Modifiers {
                control: true,
                ..Default::default()
            },
        );
        assert_eq!(selected_names(&browser), ["2", "8"]);
        browser.clear_selection();
        assert_eq!(browser.selection_len(), 0);
        assert_eq!(browser.selection.anchor, None);
    }

    #[test]
    fn dragging_updates_selection_from_the_original_selection() {
        let mut browser = browser_with_entries();
        let viewport = Bounds::new(point(px(0.), px(0.)), size(px(100.), px(100.)));
        for (index, x) in [(2, 10.), (5, 40.), (5, 40.), (8, 70.)] {
            browser.selection_hitboxes.borrow_mut().push((
                index,
                Bounds::new(point(px(x), px(10.)), size(px(10.), px(10.))),
            ));
        }
        browser.select_entry(2, Modifiers::default());
        let start = point(px(0.), px(0.));
        browser.begin_selection_drag(
            start,
            Modifiers {
                control: true,
                ..Default::default()
            },
        );
        assert!(!browser.update_selection_drag(point(px(1.), px(1.)), viewport));
        assert!(browser.update_selection_drag(point(px(55.), px(22.)), viewport));
        assert_eq!(selected_names(&browser), ["5"]);
        assert!(browser.update_selection_drag(point(px(80.), px(22.)), viewport));
        assert_eq!(selected_names(&browser), ["5", "8"]);
        assert!(browser.finish_selection_drag());
        assert!(browser.selection_drag_bounds().is_none());

        browser.begin_selection_drag(
            start,
            Modifiers {
                shift: true,
                ..Default::default()
            },
        );
        browser.update_selection_drag(point(px(22.), px(22.)), viewport);
        assert_eq!(selected_names(&browser), ["2", "5", "8"]);
        browser.visible.retain(|&index| index != 8);
        browser.prune_selection(false);
        browser.update_selection_drag(point(px(23.), px(22.)), viewport);
        assert_eq!(selected_names(&browser), ["2", "5"]);
        browser.finish_selection_drag();

        browser.begin_selection_drag(point(px(22.), px(22.)), Modifiers::default());
        browser.update_selection_drag(start, viewport);
        assert_eq!(selected_names(&browser), ["2"]);
    }

    #[test]
    fn context_menu_preserves_selected_group_and_replaces_it_for_other_entries() {
        let mut browser = browser_with_entries();
        browser.select_entry(2, Modifiers::default());
        browser.select_entry(
            5,
            Modifiers {
                control: true,
                ..Default::default()
            },
        );

        assert!(!browser.select_for_context_menu(5));
        assert_eq!(selected_names(&browser), ["2", "5"]);

        assert!(browser.select_for_context_menu(8));
        assert_eq!(selected_names(&browser), ["8"]);
        assert_eq!(browser.selection.anchor.as_deref(), Some(Path::new("/8")));
    }

    #[test]
    fn selection_follows_paths_after_reordering_and_drops_hidden_entries() {
        let mut browser = browser_with_entries();
        browser.select_all();
        let entries = ["8", "2", "5", "0"]
            .into_iter()
            .map(|name| Entry {
                name: name.into(),
                path: format!("/{name}").into(),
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
        browser.visible = vec![0, 1, 3];
        browser.prune_selection(false);

        assert_eq!(selected_names(&browser), ["8", "2", "0"]);
        assert_eq!(browser.selection.anchor.as_deref(), Some(Path::new("/0")));
        assert_eq!(browser.visible_entry_index(Path::new("/8")), Some(0));
        assert_eq!(browser.visible_entry_index(Path::new("/5")), None);
        browser.restore_scroll(&super::ScrollAnchor {
            path: "/0".into(),
            position: 0,
            offset_in_item: px(0.),
        });
        assert_eq!(browser.restore_row.map(|restore| restore.position), Some(2));
    }
}
