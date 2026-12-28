use std::cell::RefCell;
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui_kit::{Bounds, Modifiers, Pixels, Point, point, px};
use vfs::{Entry, EntryKind};

use super::{Browser, DirectoryState};

#[derive(Clone, Default)]
pub(super) struct Selection {
    pub(super) paths: BTreeSet<PathBuf>,
    pub(super) anchor: Option<PathBuf>,
    pub(super) range_end: Option<PathBuf>,
}

/// 只在完整目录视图上兑现定位请求，避免后台任务覆盖用户的新选择。
pub(in crate::app) struct PendingSelection {
    revision: u64,
    target: SelectionTarget,
}

enum SelectionTarget {
    Paths(HashSet<PathBuf>),
    ReturnedDirectory(PathBuf),
    AfterDeletion(usize),
}

impl PendingSelection {
    pub(in crate::app) fn reveal(revision: u64, paths: HashSet<PathBuf>) -> Self {
        Self {
            revision,
            target: SelectionTarget::Paths(paths),
        }
    }
}

pub(in crate::app) type SelectionHitboxes = Rc<RefCell<Vec<(usize, Bounds<Pixels>)>>>;

pub(super) struct SelectionDrag {
    start: Point<Pixels>,
    bounds: Option<Bounds<Pixels>>,
    modifiers: Modifiers,
    original: BTreeSet<PathBuf>,
    revision: u64,
}

#[derive(Clone, Copy)]
pub(in crate::app) enum FileSelectionDirection {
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
        extend: bool,
    ) -> Option<usize> {
        let last = count.checked_sub(1)?;
        let Some(position) = position else {
            return Some(0);
        };
        let width = columns.unwrap_or(1);
        if columns.is_none() && matches!(self, Self::Left | Self::Right) {
            return None;
        }
        match self {
            Self::Up => position.checked_sub(width),
            Self::Down if position / width < last / width => Some((position + width).min(last)),
            // 扩展选区时沿可见顺序跨行，普通左右移动仍停在当前行内。
            Self::Left if extend || !position.is_multiple_of(width) => position.checked_sub(1),
            Self::Right if position < last && (extend || position % width < width - 1) => {
                Some(position + 1)
            }
            _ => None,
        }
    }
}

impl Browser {
    pub(in crate::app) fn capture_deletion_selection<'a>(
        &self,
        paths: impl IntoIterator<Item = &'a PathBuf>,
    ) -> Option<PendingSelection> {
        let paths: HashSet<_> = paths.into_iter().collect();
        let position = self.visible.iter().position(|&index| {
            self.entry(index)
                .is_some_and(|entry| paths.contains(&entry.path) && self.is_selected(&entry.path))
        })?;
        Some(PendingSelection {
            target: SelectionTarget::AfterDeletion(position),
            revision: self.selection_revision,
        })
    }

    pub(in crate::app) fn locate(&mut self, path: &Path) {
        if let Some(position) = self.visible_position(path) {
            self.select_entry(self.visible[position], Modifiers::default());
            self.restore_row = None;
            self.reveal_row = Some(position);
        }
    }

    /// 缓存命中时立即定位，否则等目录读取完成。用户手动改变选区会取消请求。
    pub(in crate::app) fn select_returned_folder(&mut self, path: PathBuf) {
        self.pending_selection = Some(PendingSelection {
            revision: self.selection_revision,
            target: SelectionTarget::ReturnedDirectory(path),
        });
        self.apply_pending_selection();
    }

    pub(super) fn apply_pending_selection(&mut self) {
        // 筛选任务也会恢复选区，定位要等目录读取完成。
        if self.read_task.is_some() || self.filtering != super::FilterPhase::Idle {
            return;
        }
        let Some(request) = self.pending_selection.take() else {
            return;
        };
        if request.revision != self.selection_revision {
            return;
        }
        match request.target {
            SelectionTarget::ReturnedDirectory(path) => {
                if self.is_selected(&path) && self.restore_row.is_some() {
                    return;
                }
                if let Some(position) = self.visible_position(&path) {
                    if !self.is_selected(&path) {
                        self.selection = Selection {
                            anchor: Some(path.clone()),
                            paths: [path].into(),
                            range_end: None,
                        };
                    }
                    self.reveal_row = Some(position);
                }
            }
            SelectionTarget::Paths(paths) => self.reveal_paths(paths),
            SelectionTarget::AfterDeletion(position) => self.select_after_deletion(position),
        }
    }

    fn reveal_paths(&mut self, mut paths: HashSet<PathBuf>) {
        // 只遍历一次可见行，用视图顺序决定键盘锚点，避免逐个路径扫描列表。
        let mut selection = Selection::default();
        let mut first = None;
        for (position, &index) in self.visible.iter().enumerate() {
            if let Some(entry) = self.entry(index)
                && entry.kind != EntryKind::Missing
                && let Some(path) = paths.take(&entry.path)
            {
                first.get_or_insert(position);
                selection.anchor.get_or_insert_with(|| path.clone());
                selection.paths.insert(path);
                if paths.is_empty() {
                    break;
                }
            }
        }
        if let Some(position) = first {
            tracing::debug!(target: "ktfm_perf", selected = selection.paths.len(), row = position, "定位并选中文件");
            self.selection = selection;
            self.restore_row = None;
            self.reveal_row = Some(position);
        }
    }

    fn select_after_deletion(&mut self, position: usize) {
        if !self.selection.paths.is_empty() {
            if self
                .selection
                .anchor
                .as_ref()
                .is_none_or(|path| !self.is_selected(path))
            {
                self.selection.anchor = self
                    .visible
                    .iter()
                    .filter_map(|&index| self.entry(index))
                    .find(|entry| self.is_selected(&entry.path))
                    .map(|entry| entry.path.clone());
                self.selection.range_end = None;
            }
            return;
        }
        // 优先选中补到首个删除位置的条目，列表末尾则往前找。
        let rows = self.visible.iter().copied().enumerate();
        let target = rows
            .clone()
            .skip(position)
            .chain(rows.take(position).rev())
            .find(|&(_, index)| {
                self.entry(index)
                    .is_some_and(|entry| entry.kind != EntryKind::Missing)
            });
        if let Some((position, index)) = target {
            self.select_entry(index, Modifiers::default());
            self.restore_row = None;
            self.reveal_row = Some(position);
        }
    }

    pub(in crate::app) fn selection_len(&self) -> usize {
        self.selection.paths.len()
    }

    pub(in crate::app) fn is_selected(&self, path: &Path) -> bool {
        self.selection.paths.contains(path)
    }

    pub(in crate::app) fn single_selected_entry(&self) -> Option<&Entry> {
        if self.selection_len() != 1 {
            return None;
        }
        let snapshot = self.snapshot()?;
        let path = self.selection.paths.first()?;
        snapshot.directory.entries.get(snapshot.index_of(path)?)
    }

    pub(in crate::app) fn selected_entries_in_display_order(&self) -> impl Iterator<Item = &Entry> {
        self.visible
            .iter()
            .filter_map(|&index| self.entry(index))
            .filter(|entry| self.is_selected(&entry.path))
    }

    /// 批量文件操作跳过最近访问等视图中已失效的条目。
    pub(in crate::app) fn selected_paths_in_display_order(&self) -> impl Iterator<Item = &Path> {
        self.selected_entries_in_display_order()
            .filter(|entry| entry.kind != EntryKind::Missing)
            .map(|entry| entry.path.as_path())
    }

    pub(in crate::app) fn selected_entries(&self) -> impl Iterator<Item = &Entry> {
        let snapshot = self.snapshot();
        let mut indices = self
            .selection
            .paths
            .iter()
            .filter_map(|path| snapshot?.index_of(path))
            .collect::<Vec<_>>();
        // 沿用目录快照顺序，避免为少量选中项扫描整个视图。
        indices.sort_unstable();
        indices
            .into_iter()
            .filter_map(move |index| self.entry(index))
    }

    pub(in crate::app) fn clear_selection(&mut self) {
        self.selection_revision += 1;
        self.selection = Selection::default();
        self.pending_selection = None;
        self.reveal_row = None;
    }

    pub(in crate::app) fn begin_selection_drag(
        &mut self,
        start: Point<Pixels>,
        modifiers: Modifiers,
    ) {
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

    pub(in crate::app) fn selection_drag_active(&self) -> bool {
        self.selection_drag.is_some()
    }

    pub(in crate::app) fn update_selection_drag(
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
        self.selection_revision += 1;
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
        self.pane_restore = None;
        self.pending_selection = None;
        self.reveal_row = None;
        true
    }

    pub(in crate::app) fn selection_drag_bounds(&self) -> Option<Bounds<Pixels>> {
        self.selection_drag
            .as_ref()
            .filter(|drag| drag.revision == self.snapshot_revision)?
            .bounds
    }

    pub(in crate::app) fn finish_selection_drag(&mut self) -> bool {
        self.selection_drag
            .take()
            .is_some_and(|drag| drag.bounds.is_some())
    }

    pub(in crate::app) fn select_all(&mut self) {
        self.select_matching(|_, _| true);
    }

    pub(in crate::app) fn select_matching(&mut self, matches: impl Fn(&Entry, bool) -> bool) {
        let mut paths = BTreeSet::new();
        let mut anchor = None;
        for entry in self.visible.iter().filter_map(|&index| self.entry(index)) {
            if matches(entry, self.is_selected(&entry.path)) {
                anchor.get_or_insert_with(|| entry.path.clone());
                paths.insert(entry.path.clone());
            }
        }
        self.clear_selection();
        self.pane_restore = None;
        self.selection.anchor = anchor;
        self.selection.paths = paths;
    }

    pub(super) fn select_entry(&mut self, index: usize, modifiers: Modifiers) {
        let Some(path) = self.entry(index).map(|entry| entry.path.clone()) else {
            return;
        };
        self.selection_revision += 1;
        self.pane_restore = None;
        self.pending_selection = None;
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

    pub(in crate::app) fn select_file_boundary(&mut self, first: bool) -> bool {
        if self.visible.is_empty() || self.search_error().is_some() {
            return false;
        }
        let target = if first { 0 } else { self.visible.len() - 1 };
        self.select_entry(self.visible[target], Modifiers::default());
        self.restore_row = None;
        self.reveal_row = Some(target);
        true
    }

    pub(super) fn move_selection(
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
        let Some(target) = direction.target(current, self.visible.len(), columns, extend) else {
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

    pub(in crate::app) fn select_for_context_menu(&mut self, index: usize) -> bool {
        if self
            .entry(index)
            .is_none_or(|entry| self.is_selected(&entry.path))
        {
            return false;
        }
        self.select_entry(index, Modifiers::default());
        true
    }

    pub(super) fn prune_selection(&mut self, drop_missing: bool) {
        let DirectoryState::Ready(snapshot) = &self.state else {
            return;
        };
        if self.selection.paths.is_empty()
            && self.selection.anchor.is_none()
            && self.selection_drag.is_none()
        {
            return;
        }
        // 可见列表是快照下标的无重复子集，全量显示时无需再建集合。
        let visible_indices = (self.visible.len() != snapshot.directory.entries.len())
            .then(|| self.visible.iter().copied().collect::<HashSet<_>>());
        let visible = |path: &Path| {
            snapshot.index_of(path).is_some_and(|index| {
                visible_indices
                    .as_ref()
                    .is_none_or(|indices| indices.contains(&index))
                    && (!drop_missing
                        || snapshot.directory.entries[index].kind != EntryKind::Missing)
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
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use daemon::browse::DirectorySnapshot;
    use gpui_kit::{Bounds, Modifiers, point, px, size};
    use vfs::{Directory, Entry, EntryKind};

    use super::super::FilterPhase;
    use super::super::tests::{browser_with_entries, selected_names};
    use super::super::{Browser, DirectoryState, ScrollAnchor};
    use super::{FileSelectionDirection, PendingSelection};
    #[test]
    fn pattern_and_inversion_only_select_visible_rows() {
        let mut browser = browser_with_entries();
        browser.visible = vec![5, 3, 1].into();
        let matcher = globset::Glob::new("[15]").unwrap().compile_matcher();
        browser.select_matching(|entry, _| matcher.is_match(&entry.name));
        assert_eq!(selected_names(&browser), ["1", "5"]);
        assert_eq!(
            browser
                .selected_entries_in_display_order()
                .map(|e| e.name.to_string_lossy())
                .collect::<Vec<_>>(),
            ["5", "1"]
        );
        browser.select_matching(|_, selected| !selected);
        assert_eq!(selected_names(&browser), ["3"]);
        browser.select_all();
        browser.select_matching(|_, selected| !selected);
        assert_eq!(browser.selection_len(), 0);
    }

    fn refresh_entries(browser: &mut Browser, remaining: &[usize]) {
        let entries = remaining
            .iter()
            .map(|&index| browser.entry(index).unwrap().clone())
            .collect();
        let snapshot = DirectorySnapshot::new(Directory {
            entries,
            read_errors: 0,
        });
        browser.replace_snapshot(
            snapshot.into(),
            (0..remaining.len()).collect::<Vec<_>>(),
            None,
        );
    }

    #[test]
    fn published_outputs_replace_selection_in_view_order_after_refresh() {
        let mut browser = browser_with_entries();
        browser.select_entry(0, Modifiers::default());
        browser.pending_selection = Some(PendingSelection::reveal(
            browser.selection_revision,
            ["/2".into(), "/8".into(), "/4".into(), "/absent".into()].into(),
        ));
        refresh_entries(&mut browser, &[5, 8, 0, 2]);
        assert_eq!(selected_names(&browser), ["8", "2"]);
        assert_eq!(browser.selection.anchor.as_deref(), Some(Path::new("/8")));
        assert_eq!(browser.reveal_row, Some(1));
        assert!(browser.selection.range_end.is_none());
    }

    #[test]
    fn output_selection_waits_for_filtering_and_keeps_later_user_input() {
        for change in [false, true] {
            let mut browser = browser_with_entries();
            browser.select_entry(0, Modifiers::default());
            browser.pending_selection = Some(PendingSelection::reveal(
                browser.selection_revision,
                ["/5".into(), "/1".into()].into(),
            ));
            browser.filtering = FilterPhase::Recompute;
            browser.restore_snapshot_position();
            assert_eq!(selected_names(&browser), ["0"]);
            if change {
                browser.select_entry(2, Modifiers::default());
            }
            browser.filtering = FilterPhase::Idle;
            browser.restore_snapshot_position();
            assert_eq!(selected_names(&browser), [if change { "2" } else { "5" }]);
            assert!(browser.pending_selection.is_none());
        }
    }

    #[test]
    fn locate_replaces_multiple_selection_and_rejects_hidden_results() {
        let mut browser = browser_with_entries();
        browser.visible = vec![8, 2, 5].into();
        browser.select_all();
        let before = browser.selection_revision;
        browser.locate(Path::new("/2"));
        assert_eq!(selected_names(&browser), ["2"]);
        assert_eq!(browser.reveal_row, Some(1));
        assert!(browser.selection_revision > before);
        browser.locate(Path::new("/1"));
        assert_eq!(selected_names(&browser), ["2"]);
    }
    #[test]
    fn returning_to_parent_reveals_child_after_loading_or_from_cache() {
        for cached in [true, false] {
            let mut browser = browser_with_entries();
            browser.visible = vec![8, 2, 5].into();
            if !cached {
                browser.filtering = FilterPhase::Search;
            }
            browser.select_returned_folder("/5".into());
            if !cached {
                assert!(browser.pending_selection.is_some());
                browser.filtering = FilterPhase::Idle;
                browser.restore_snapshot_position();
            }
            assert_eq!(selected_names(&browser), ["5"]);
            assert_eq!(browser.reveal_row, Some(2));
        }
    }

    #[test]
    fn returning_preserves_restored_position_and_missing_child_selection() {
        let mut browser = browser_with_entries();
        browser.select_entry(5, Modifiers::default());
        browser.restore_row = Some(super::super::RowRestore {
            position: 2,
            offset_in_item: px(6.),
        });
        browser.select_returned_folder("/5".into());
        browser.select_returned_folder("/missing".into());
        assert_eq!(selected_names(&browser), ["5"]);
        assert_eq!(browser.restore_row.map(|r| r.position), Some(2));
        assert_eq!(browser.reveal_row, None);
    }
    #[test]
    fn unrelated_and_stale_outputs_leave_selection_and_scroll_untouched() {
        let mut browser = browser_with_entries();
        let old_revision = browser.selection_revision;
        browser.select_entry(8, Modifiers::default());
        for (revision, path) in [
            (old_revision, "/2"),
            (browser.selection_revision, "/folder/2"),
        ] {
            browser.pending_selection =
                Some(PendingSelection::reveal(revision, [path.into()].into()));
            browser.restore_snapshot_position();
            assert_eq!(selected_names(&browser), ["8"]);
            assert_eq!(browser.reveal_row, None);
        }
    }

    #[test]
    fn deletion_selects_at_the_first_removed_visible_row_or_the_last_survivor() {
        for (removed, remaining, expected) in [
            (&[5][..], &[8, 2, 0][..], Some(("8", 0))),
            (&[8][..], &[5, 2, 0][..], Some(("2", 1))),
            (&[0][..], &[5, 8, 2][..], Some(("2", 2))),
            (&[8, 0][..], &[5, 2][..], Some(("2", 1))),
            (&[5, 8, 2, 0][..], &[][..], None),
        ] {
            let mut browser = browser_with_entries();
            browser.visible = vec![5, 8, 2, 0].into();
            for &index in removed {
                browser.select_entry(
                    index,
                    Modifiers {
                        control: true,
                        ..Default::default()
                    },
                );
            }
            let paths = removed
                .iter()
                .map(|index| format!("/{index}").into())
                .collect::<Vec<_>>();
            browser.pending_selection = browser.capture_deletion_selection(&paths);
            refresh_entries(&mut browser, remaining);

            assert_eq!(
                selected_names(&browser),
                expected.map_or_else(Vec::new, |(name, _)| vec![name])
            );
            assert_eq!(browser.reveal_row, expected.map(|(_, row)| row));
        }
    }

    #[test]
    fn deletion_keeps_the_selected_items_that_survive() {
        let mut browser = browser_with_entries();
        browser.select_all();
        browser.pending_selection = browser.capture_deletion_selection(&["/0".into()]);
        refresh_entries(&mut browser, &[2, 5, 8]);

        assert_eq!(selected_names(&browser), ["2", "5", "8"]);
        assert_eq!(browser.selection.anchor.as_deref(), Some(Path::new("/2")));
        assert_eq!(browser.reveal_row, None);
    }

    #[test]
    fn deletion_completion_handles_an_earlier_watch_refresh_and_respects_new_input() {
        for clear in [false, true] {
            let mut browser = browser_with_entries();
            browser.select_entry(2, Modifiers::default());
            let deletion = browser.capture_deletion_selection(&["/2".into()]);
            refresh_entries(&mut browser, &[0, 5, 8]);
            assert_eq!(browser.selection_len(), 0);

            if clear {
                browser.clear_selection();
            }
            browser.pending_selection = deletion;
            browser.restore_snapshot_position();

            assert_eq!(
                selected_names(&browser),
                if clear { &[][..] } else { &["5"][..] }
            );
        }
    }

    #[test]
    fn home_and_end_select_the_edges_in_visible_order() {
        let mut browser = browser_with_entries();
        browser.visible = vec![5, 3, 1].into();
        assert!(browser.select_file_boundary(true));
        browser.set_search_pattern(
            "[135]",
            super::super::SearchOptions {
                regex: true,
                ..Default::default()
            },
        );
        assert!(browser.select_file_boundary(true));
        assert_eq!(selected_names(&browser), ["5"]);
        assert_eq!(browser.reveal_row, Some(0));
        assert!(browser.move_selection(FileSelectionDirection::Down, None, false));
        assert_eq!(selected_names(&browser), ["3"]);
        assert!(browser.select_file_boundary(false));
        assert_eq!(selected_names(&browser), ["1"]);
        assert_eq!(browser.reveal_row, Some(2));
        browser.visible = Arc::default();
        assert!(!browser.select_file_boundary(false));
        assert!(!browser.select_file_boundary(true));
    }

    #[test]
    fn arrow_selection_follows_visible_order_and_reveals_the_target() {
        use FileSelectionDirection::{Down, Left, Up};

        let mut browser = browser_with_entries();
        browser.visible = vec![5, 2, 8, 0].into();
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
    fn every_arrow_starts_at_the_first_visible_entry_without_a_selection() {
        use FileSelectionDirection::{Down, Left, Right, Up};

        for columns in [None, Some(3)] {
            for extend in [false, true] {
                for direction in [Up, Down, Left, Right] {
                    let mut browser = browser_with_entries();
                    browser.visible = vec![5, 2, 8, 0].into();
                    assert!(browser.move_selection(direction, columns, extend));
                    assert_eq!(selected_names(&browser), ["5"]);
                    assert_eq!(browser.reveal_row, Some(0));
                }
            }
        }
    }

    #[test]
    fn grid_arrows_keep_the_column_and_clamp_to_the_last_card() {
        use FileSelectionDirection::{Down, Left, Right, Up};

        assert_eq!(Down.target(None, 0, Some(3), false), None);
        assert_eq!(Down.target(Some(2), 5, Some(3), false), Some(4));
        assert_eq!(Up.target(Some(4), 5, Some(3), false), Some(1));
        assert_eq!(Left.target(Some(3), 5, Some(3), false), None);
        assert_eq!(Right.target(Some(2), 5, Some(3), false), None);
        assert_eq!(Right.target(Some(3), 5, Some(3), false), Some(4));
        assert_eq!(Down.target(Some(4), 5, Some(3), false), None);
    }

    #[test]
    fn shift_left_and_right_cross_grid_rows_but_stop_at_directory_edges() {
        use FileSelectionDirection::{Left, Right};

        let mut browser = browser_with_entries();
        browser.visible = vec![5, 0, 8, 2].into();
        for columns in [Some(3), Some(1)] {
            browser.select_entry(8, Modifiers::default());
            assert!(browser.move_selection(Right, columns, true));
            assert_eq!(selected_names(&browser), ["2", "8"]);
            assert_eq!(browser.reveal_row, Some(3));
            assert!(!browser.move_selection(Right, columns, true));
            assert!(browser.move_selection(Left, columns, true));
            assert_eq!(selected_names(&browser), ["8"]);

            browser.select_entry(2, Modifiers::default());
            assert!(browser.move_selection(Left, columns, true));
            assert_eq!(selected_names(&browser), ["2", "8"]);
            assert_eq!(browser.reveal_row, Some(2));
            assert!(browser.move_selection(Left, columns, true));
            assert!(browser.move_selection(Left, columns, true));
            assert!(!browser.move_selection(Left, columns, true));
            assert_eq!(browser.selection_len(), 4);
        }
        assert!(!browser.move_selection(Right, None, true));
    }

    #[test]
    fn shift_arrows_extend_and_contract_the_range_from_its_end() {
        use FileSelectionDirection::{Down, Left, Right, Up};

        let mut browser = browser_with_entries();
        browser.visible = vec![2, 5, 8].into();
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

        browser.visible = Arc::new((0..9).collect());
        browser.select_entry(1, Modifiers::default());
        assert!(browser.move_selection(Down, Some(3), true));
        assert!(browser.move_selection(Right, Some(3), true));
        assert_eq!(selected_names(&browser), ["1", "2", "3", "4", "5"]);
        assert!(browser.move_selection(Left, Some(3), true));
        assert!(browser.move_selection(Up, Some(3), true));
        assert_eq!(selected_names(&browser), ["1"]);
    }

    #[test]
    fn range_selection_follows_reordered_rows() {
        let mut browser = browser_with_entries();
        browser.visible = vec![5, 0, 8, 2].into();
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
        Arc::make_mut(&mut browser.visible).retain(|&index| index != 8);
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
                origin: vfs::EntryOrigin::Local,
                identity: None,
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
            DirectorySnapshot::new(Directory {
                entries,
                read_errors: 0,
            })
            .into(),
        );
        browser.visible = vec![0, 1, 3].into();
        browser.prune_selection(false);

        assert_eq!(selected_names(&browser), ["8", "2", "0"]);
        assert_eq!(browser.selection.anchor.as_deref(), Some(Path::new("/0")));
        assert_eq!(browser.visible_entry_index(Path::new("/8")), Some(0));
        assert_eq!(browser.visible_entry_index(Path::new("/5")), None);
        browser.restore_scroll(&ScrollAnchor {
            path: "/0".into(),
            position: 0,
            offset_in_item: px(0.),
        });
        assert_eq!(browser.restore_row.map(|restore| restore.position), Some(2));
    }
}
