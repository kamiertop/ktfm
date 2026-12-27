use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;

use daemon::browse::{
    ContentFilter, DirectorySnapshot, FileSort, NameMatcher, Previews, SearchMatcher, SearchMode,
    SortColumn, SortDirection,
};
use gpui_kit::{Context, UniformListScrollHandle, Window};
use settings::config::tab::Location;
use vfs::{Directory, hidden_under};

use super::{App, Browser, DirectoryState, FilterPhase, PaneBrowseState, ReadTask, Selection};

const IMMEDIATE_SEARCH_LIMIT: usize = 2_048;

pub(in crate::app) fn is_navigation_path(input: &str) -> bool {
    Path::new(input).is_absolute()
        || input == "~"
        || ["~/", "./", "../"]
            .iter()
            .any(|prefix| input.starts_with(prefix))
}

pub(in crate::app) fn search_term(input: &str) -> &str {
    if is_navigation_path(input) { "" } else { input }
}

#[derive(Clone, Copy)]
pub(in crate::app) enum SearchTarget {
    Address,
    Filter,
    Search,
}

#[derive(Clone, Copy)]
pub(super) enum SearchUpdate {
    Typing,
    Navigation,
    Refresh,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(in crate::app) enum SearchKind {
    #[default]
    FileName,
    Content,
    LocalFilter,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(in crate::app) struct SearchOptions {
    pub case_sensitive: bool,
    pub regex: bool,
    pub mode: SearchKind,
    pub extensions: String,
    pub excluded: String,
    pub git_ignore: bool,
}

impl SearchOptions {
    pub(in crate::app) fn content(&self) -> bool {
        self.mode == SearchKind::Content
    }
    pub(in crate::app) fn toggled(mut self) -> Self {
        self.mode = if self.content() {
            SearchKind::FileName
        } else {
            SearchKind::Content
        };
        self
    }
    pub(in crate::app) fn reset_mode(&mut self) {
        self.mode = SearchKind::FileName;
    }

    pub(in crate::app) fn local_filter(&self) -> bool {
        self.mode == SearchKind::LocalFilter
    }

    pub(in crate::app) fn accepts_paths(&self) -> bool {
        self.mode == SearchKind::FileName
    }

    pub(super) fn recursive(&self, query: &str) -> bool {
        !self.local_filter() && !query.is_empty()
    }

    fn pattern<'a>(&self, input: &'a str) -> &'a str {
        if self.regex || self.content() {
            input
        } else {
            input.trim()
        }
    }
}

pub(super) struct BrowseBeforeSearch {
    snapshot: Arc<DirectorySnapshot>,
    visible: Arc<Vec<usize>>,
    sort: FileSort,
    show_hidden: bool,
}

impl App {
    pub(in crate::app) fn recursive_search(&self) -> bool {
        let browser = &self.pane().browser;
        browser.search_options.recursive(&browser.query) && self.location().is_some()
    }

    pub(in crate::app) fn show_entry_location(&self) -> bool {
        self.recursive_search()
            || matches!(
                self.current_location(),
                Some(Location::Recent | Location::Tag { .. } | Location::Trash)
            )
    }

    pub(in crate::app) fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_location_input(SearchTarget::Search, window, cx);
    }

    pub(in crate::app) fn focus_location_input(
        &mut self,
        target: SearchTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.pane_changes_allowed() {
            cx.propagate();
            return;
        }
        let options = &self.pane().browser.search_options;
        let reset = !matches!(target, SearchTarget::Search) || options.local_filter();
        if reset {
            let mut options = options.clone();
            options.mode = if matches!(target, SearchTarget::Filter) {
                SearchKind::LocalFilter
            } else {
                SearchKind::FileName
            };
            self.reset_path_suggestions();
            self.update_search("", options, cx);
        }
        let path = self
            .location()
            .and_then(Path::to_str)
            .unwrap_or_default()
            .to_owned();
        let pane = self.pane_mut();
        pane.search_open = true;
        pane.search.update(cx, |input, cx| {
            if pane.browser.search_options.local_filter() {
                input.set_value("", window, cx);
            } else if !pane.browser.search_options.content() && (reset || input.value().is_empty())
            {
                input.set_value(path, window, cx);
            }
            input.focus(window, cx);
            input.set_selected_range(0..input.value().len(), cx);
        });
        cx.notify();
    }

    pub(in crate::app) fn cancel_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.pane().search_visible() || !self.pane_changes_allowed() {
            cx.propagate();
            return;
        }
        cx.stop_propagation();
        self.pane_mut().search_open = false;
        self.reset_path_suggestions();
        self.pane()
            .search
            .update(cx, |input, cx| input.set_value("", window, cx));
        let mut options = self.pane().browser.search_options.clone();
        options.reset_mode();
        self.update_search("", options, cx);
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// 点击文件区空白处或切往其他分栏时，收起未输入搜索词的路径编辑框。
    pub(in crate::app) fn dismiss_inactive_search(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.pane().search_open || !self.pane().browser.query.is_empty() {
            return;
        }
        self.pane_mut().search_open = false;
        self.reset_path_suggestions();
        self.pane()
            .search
            .update(cx, |input, cx| input.set_value("", window, cx));
        let mut options = self.pane().browser.search_options.clone();
        options.reset_mode();
        self.update_search("", options, cx);
        cx.notify();
    }

    pub(in crate::app) fn change_search_options(
        &mut self,
        options: SearchOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let search = self.pane().search.clone();
        let query = search.read(cx).value();
        // Ctrl+F 预填的是当前目录，切换内容搜索时不把它当作关键词。
        if options.content()
            && !self.pane().browser.search_options.content()
            && self.location() == Some(Path::new(query.as_ref()))
        {
            search.update(cx, |input, cx| input.set_value("", window, cx));
            self.update_search("", options, cx);
        } else {
            self.update_search(&query, options, cx);
        }
        self.check_path_input(false, window, cx);
        search.update(cx, |input, cx| input.focus(window, cx));
    }

    pub(in crate::app) fn search_directory(&mut self, query: String, cx: &mut Context<Self>) {
        self.update_search(&query, self.pane().browser.search_options.clone(), cx);
    }

    pub(in crate::app) fn update_search(
        &mut self,
        input: &str,
        options: SearchOptions,
        cx: &mut Context<Self>,
    ) {
        // 导航路径留在输入框中，目录搜索只使用关键词。
        let input = if options.accepts_paths() {
            search_term(input)
        } else {
            input
        };
        let query = options.pattern(input);
        let browser = &self.pane().browser;
        if browser.query == query && browser.search_options == options {
            return;
        }
        if browser.query.is_empty() && query.is_empty() {
            self.pane_mut().browser.set_search_pattern(input, options);
            cx.notify();
            return;
        }
        let was_recursive = self.recursive_search();
        if options.recursive(query) && browser.query.is_empty() && self.location().is_some() {
            self.pane_mut().browser.remember_before_search();
        }
        self.pane_mut().browser.set_search_pattern(input, options);
        if self.recursive_search() {
            let browser = &mut self.pane_mut().browser;
            browser.pane_restore = None;
            browser.clear_selection();
            self.start_directory_search(SearchUpdate::Typing, cx);
        } else if was_recursive && let Some(path) = self.location().map(Path::to_owned) {
            self.leave_directory_search(&path, cx);
        } else if self.pane().browser.search_error().is_some() {
            let browser = &mut self.pane_mut().browser;
            browser.filter_task = None;
            browser.stop_child_counts();
            browser.clear_selection();
            browser.replace_visible_order(Vec::new());
            browser.filtering = FilterPhase::Idle;
            cx.notify();
        } else {
            self.filter_directory(!self.pane().browser.query.is_empty(), false, cx);
        }
    }

    fn leave_directory_search(&mut self, path: &Path, cx: &mut Context<Self>) {
        let browser = &mut self.pane_mut().browser;
        browser.reset_entries();
        browser.clear_selection();
        let restore = browser
            .search_origin
            .take()
            .map(|position| PaneBrowseState {
                position,
                ..PaneBrowseState::default()
            });
        browser.pane_restore = None;
        browser.filtering = FilterPhase::Idle;
        self.watch_directory(path, cx);
        let browser = &mut self.pane_mut().browser;
        if let Some(base) = browser.search_base.take() {
            browser.pane_restore = restore;
            let changed = base.sort != browser.sort || base.show_hidden != browser.show_hidden;
            let mut visible = base.visible;
            if !browser.show_hidden && base.show_hidden {
                Arc::make_mut(&mut visible)
                    .retain(|&index| !base.snapshot.directory.entries[index].is_hidden());
            }
            if changed {
                browser.state = DirectoryState::Ready(base.snapshot);
                browser.visible = visible;
                self.filter_directory(false, true, cx);
            } else {
                self.replace_snapshot(base.snapshot, visible, None);
            }
            cx.notify();
        } else {
            browser.state = DirectoryState::Loading {
                show_message: false,
            };
            self.restore_cached_directory(path);
            // 缓存可能缺少原选区，等新快照就绪再恢复。
            self.pane_mut().browser.pane_restore = restore;
        }
        // 切换监听时可能丢掉等待合并的事件，退出搜索后始终核对目录。
        self.refresh_directory(cx);
    }

    pub(super) fn refresh_directory_search(&mut self, cx: &mut Context<Self>) {
        self.start_directory_search(SearchUpdate::Refresh, cx);
    }

    pub(super) fn hide_search_results(&mut self) {
        if !self.pane().browser.show_hidden
            && let Some(root) = self.location().map(Path::to_owned)
        {
            let browser = &mut self.pane_mut().browser;
            if let DirectoryState::Ready(snapshot) = &browser.state {
                let anchor = browser.scroll_anchor();
                let previous_len = browser.visible.len();
                Arc::make_mut(&mut browser.visible)
                    .retain(|&index| !hidden_under(&root, &snapshot.directory.entries[index].path));
                if browser.visible.len() != previous_len {
                    browser.snapshot_revision += 1;
                    browser.reset_grid_scroll();
                    browser.prune_selection(false);
                    if let Some(anchor) = anchor {
                        browser.restore_scroll(&anchor);
                    }
                }
            }
        }
    }

    pub(super) fn start_directory_search(&mut self, update: SearchUpdate, cx: &mut Context<Self>) {
        let Some(root) = self.location().map(Path::to_owned) else {
            return;
        };
        self.watch_directory(&root, cx);
        let pane = self.pane_mut();
        let pane_id = pane.id;
        let browser = &mut pane.browser;
        browser.cached_refresh = None;
        let Ok(matcher) = browser.matcher.clone() else {
            browser.reset_entries();
            browser.filtering = FilterPhase::Idle;
            browser.state = DirectoryState::Ready(Arc::new(empty_snapshot()));
            cx.notify();
            return;
        };
        let options = browser.search_options.clone();
        let name_matcher = matcher.name();
        let mut provisional = HashSet::new();
        let keep_results = matches!(update, SearchUpdate::Refresh)
            && matches!(browser.state, DirectoryState::Ready(_));
        let previous_snapshot = match &browser.state {
            DirectoryState::Ready(snapshot) if keep_results => Some(snapshot.clone()),
            _ => None,
        };
        if keep_results {
            browser.read_task = None;
            browser.refresh_pending = false;
            browser.filter_task = None;
            browser.stop_child_counts();
        } else {
            let entries = browser
                .search_base
                .as_ref()
                .filter(|_| !options.content())
                .map_or_else(Vec::new, |base| {
                    base.snapshot
                        .directory
                        .entries
                        .iter()
                        .take(IMMEDIATE_SEARCH_LIMIT)
                        .filter(|entry| browser.show_hidden || !entry.is_hidden())
                        .filter(|entry| name_matcher.matches(&entry.name))
                        .cloned()
                        .collect()
                });
            provisional.extend(entries.iter().map(|entry| entry.path.clone()));
            browser.reset_entries();
            browser.selection = Selection::default();
            Arc::make_mut(&mut browser.visible).extend(0..entries.len());
            browser.state = DirectoryState::Ready(Arc::new(DirectorySnapshot::new(Directory {
                entries,
                read_errors: 0,
            })));
        }
        browser.filtering = FilterPhase::Search;

        let cancelled = Arc::new(AtomicBool::new(false));
        let request = cancelled.clone();
        let show_hidden = browser.show_hidden;
        let executor = cx.background_executor().clone();
        let task = cx.spawn(async move |app, cx| {
            if matches!(update, SearchUpdate::Typing) {
                executor.timer(Duration::from_millis(150)).await;
            }
            let read_cancelled = request.clone();
            let (send, batches) = async_channel::bounded(2);
            let work = executor.spawn(async move {
                let mut replacement = keep_results.then(empty_snapshot);
                let publish = |batch, previews: Previews| {
                    if let Some(snapshot) = &mut replacement {
                        snapshot.append(batch);
                        snapshot.previews.extend(previews);
                        true
                    } else {
                        send.send_blocking((batch, previews)).is_ok()
                    }
                };
                let split = |value: &str| {
                    value
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect()
                };
                let filter = ContentFilter {
                    extensions: split(&options.extensions),
                    excluded: split(&options.excluded),
                    git_ignore: options.git_ignore,
                };
                matcher.search_filtered(&root, show_hidden, &read_cancelled, &filter, publish)?;
                Ok::<_, std::io::Error>(replacement)
            });
            while let Ok((batch, previews)) = batches.recv().await {
                if request.load(Relaxed) {
                    return;
                }
                for entry in &batch.entries {
                    provisional.remove(&entry.path);
                }
                let applied = app.update(cx, |app, cx| {
                    app.with_pane(pane_id, |app| {
                        let browser = &mut app.pane_mut().browser;
                        browser.append_search_batch(batch, previews);
                        cx.notify();
                    })
                });
                if !matches!(applied, Ok(Some(()))) {
                    return;
                }
            }
            // 刷新期间继续显示旧结果，等新快照排好序再一次性替换。
            let result = match work.await {
                Ok(Some(snapshot)) => {
                    let Some((sort, previous_counts)) = app
                        .update(cx, |app, _| {
                            app.with_pane(pane_id, |app| {
                                let browser = &app.pane().browser;
                                let sort = browser.search_sort();
                                (sort, browser.child_counts_for_sort(sort))
                            })
                        })
                        .ok()
                        .flatten()
                    else {
                        return;
                    };
                    let snapshot = Arc::new(snapshot);
                    let read_snapshot = snapshot.clone();
                    let sort_cancelled = request.clone();
                    let (visible, counts, unchanged) = executor
                        .spawn(async move {
                            let counts = previous_counts.map(|(previous, counts)| {
                                read_snapshot.remap_child_counts(&previous, &counts)
                            });
                            let visible = read_snapshot.visible_entries(
                                Some(&NameMatcher::All),
                                true,
                                sort,
                                counts.as_ref().unwrap_or(&HashMap::new()),
                                &sort_cancelled,
                            );
                            let unchanged = previous_snapshot.is_some_and(|previous| {
                                previous.directory == read_snapshot.directory
                                    && previous.previews == read_snapshot.previews
                            });
                            (visible, counts, unchanged)
                        })
                        .await;
                    Ok(Some((snapshot, visible, counts, sort, unchanged)))
                }
                Ok(None) => Ok(None),
                Err(error) => Err(error),
            };
            let _ = app.update(cx, |app, cx| {
                app.with_pane(pane_id, |app| {
                    if request.load(Relaxed) {
                        return;
                    }
                    let browser = &mut app.pane_mut().browser;
                    browser.read_task = None;
                    let pending = std::mem::take(&mut browser.refresh_pending);
                    match result {
                        Ok(Some((snapshot, visible, counts, sort, unchanged))) => {
                            let sort_changed = browser.search_sort() != sort;
                            if unchanged && !sort_changed && *browser.visible == visible {
                                browser.filtering = FilterPhase::Idle;
                                app.restore_snapshot_position();
                            } else {
                                app.replace_snapshot(snapshot, visible, counts);
                            }
                            if !pending && sort_changed {
                                app.filter_directory(false, true, cx);
                            } else if !pending {
                                app.remember_directory_view();
                            }
                        }
                        Ok(None) => {
                            if !provisional.is_empty() {
                                browser.remove_unconfirmed(&provisional);
                            }
                            if !pending {
                                app.filter_directory(false, true, cx);
                            }
                        }
                        Err(error) if !pending => {
                            browser.filtering = FilterPhase::Idle;
                            browser.visible = Arc::default();
                            browser.clear_selection();
                            browser.state = DirectoryState::Failed(error.to_string());
                        }
                        Err(_) => {}
                    }
                    if pending {
                        app.refresh_directory_search(cx);
                    }
                    cx.notify();
                });
            });
        });
        browser.read_task = Some(ReadTask {
            cancelled,
            _task: task,
        });
        cx.notify();
    }
}

fn empty_snapshot() -> DirectorySnapshot {
    DirectorySnapshot::new(Directory {
        entries: Vec::new(),
        read_errors: 0,
    })
}

impl Browser {
    fn remember_before_search(&mut self) {
        self.search_origin = Some(self.take_browse_position());
        // 刚退出本地过滤时，旧的可见行可能仍在等待后台重算。
        self.search_base = match &self.state {
            DirectoryState::Ready(snapshot)
                if self.coverage == super::SnapshotCoverage::Complete
                    && self.filtering == FilterPhase::Idle =>
            {
                Some(BrowseBeforeSearch {
                    snapshot: snapshot.clone(),
                    visible: std::mem::take(&mut self.visible),
                    sort: self.sort,
                    show_hidden: self.show_hidden,
                })
            }
            _ => None,
        };
    }

    pub(in crate::app) fn set_search_pattern(&mut self, input: &str, options: SearchOptions) {
        self.selection_revision += 1;
        options.pattern(input).clone_into(&mut self.query);
        self.matcher = SearchMatcher::new(
            if options.content() {
                SearchMode::Content
            } else {
                SearchMode::FileName
            },
            &self.query,
            options.case_sensitive,
            options.regex,
        );
        self.search_options = options;
    }

    pub(in crate::app) fn search_error(&self) -> Option<&str> {
        self.matcher.as_ref().err().map(String::as_str)
    }

    pub(super) fn reset_entries(&mut self) {
        self.snapshot_revision += 1;
        self.coverage = super::SnapshotCoverage::Complete;
        self.validated_watch_revision = None;
        self.read_task = None;
        self.cached_refresh = None;
        self.refresh_pending = false;
        self.filter_task = None;
        self.stop_child_counts();
        self.child_counts.clear();
        self.visible = Arc::default();
        self.scroll = UniformListScrollHandle::new();
        self.reset_grid_scroll();
        self.restore_row = None;
        self.reveal_row = None;
    }

    pub(super) fn search_sort(&self) -> FileSort {
        if self.sort.is_default() {
            FileSort::new(SortColumn::Name, SortDirection::Ascending)
        } else {
            self.sort
        }
    }

    fn remove_unconfirmed(&mut self, paths: &HashSet<PathBuf>) {
        let anchor = self.scroll_anchor();
        let DirectoryState::Ready(snapshot) = &mut self.state else {
            return;
        };
        let snapshot = Arc::make_mut(snapshot);
        snapshot.remove_paths(paths);
        self.snapshot_revision += 1;
        self.visible = Arc::new((0..snapshot.directory.entries.len()).collect());
        self.prune_selection(false);
        if let Some(anchor) = anchor {
            self.restore_scroll(&anchor);
        }
    }

    fn append_search_batch(&mut self, batch: Directory, previews: Previews) {
        let DirectoryState::Ready(snapshot) = &mut self.state else {
            return;
        };
        // 通常原地追加；若仍有读者，保留其看到的旧版本。
        let snapshot = Arc::make_mut(snapshot);
        let start = snapshot.directory.entries.len();
        snapshot.append(batch);
        snapshot.previews.extend(previews);
        Arc::make_mut(&mut self.visible).extend(start..snapshot.directory.entries.len());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vfs::{Entry, EntryKind};

    #[test]
    fn recursive_search_does_not_save_stale_filtered_rows() {
        let mut browser = super::super::tests::browser_with_entries();
        browser.filtering = FilterPhase::Recompute;
        browser.remember_before_search();
        assert!(browser.search_base.is_none());
        assert_eq!(*browser.visible, [0, 2, 5, 8]);
        browser.filtering = FilterPhase::Idle;
        browser.remember_before_search();
        assert_eq!(*browser.search_base.unwrap().visible, [0, 2, 5, 8]);
    }

    #[test]
    fn local_filter_stays_in_the_folder_until_reset() {
        let mut options = SearchOptions {
            mode: SearchKind::LocalFilter,
            ..SearchOptions::default()
        };
        assert!(!options.accepts_paths());
        assert!(!options.recursive("report"));
        options.reset_mode();
        assert!(options.recursive("report"));
        assert!(!options.recursive(""));
    }

    #[test]
    fn navigation_paths_are_distinct_from_search_terms() {
        let absolute = std::env::current_dir().expect("应能读取测试工作目录");
        assert!(is_navigation_path(
            absolute.to_str().expect("测试路径应是 UTF-8")
        ));
        for path in ["~", "~/documents", "./notes", "../notes"] {
            assert!(is_navigation_path(path));
            assert_eq!(search_term(path), "");
        }
        for term in ["", ".", "report.pdf", "annual report", "report.*"] {
            assert!(!is_navigation_path(term));
            assert_eq!(search_term(term), term);
        }
    }

    #[test]
    fn confirmed_search_hits_replace_cached_entries_without_duplicates() {
        let entry = |path: &str, size| Entry {
            origin: vfs::EntryOrigin::Local,
            identity: None,
            path: path.into(),
            name: Path::new(path).file_name().unwrap().into(),
            kind: EntryKind::File,
            size: Some(size),
            modified: None,
            created: None,
            accessed: None,
            access: None,
        };
        let mut browser = Browser::new(false);
        browser.state = DirectoryState::Ready(Arc::new(DirectorySnapshot::new(Directory {
            entries: vec![entry("/root/stale", 0), entry("/root/hit", 0)],
            read_errors: 0,
        })));
        browser.visible = vec![0, 1].into();
        let DirectoryState::Ready(reader) = &browser.state else {
            unreachable!()
        };
        let reader = reader.clone();
        browser.append_search_batch(
            Directory {
                entries: vec![entry("/root/hit", 10), entry("/root/child/hit", 20)],
                read_errors: 0,
            },
            HashMap::new(),
        );
        assert_eq!(*browser.visible, [0, 1, 2]);
        assert_eq!(browser.entry(1).unwrap().size, Some(10));
        assert_eq!(reader.directory.entries[1].size, Some(0));
        let DirectoryState::Ready(reader) = &browser.state else {
            unreachable!()
        };
        let reader = reader.clone();

        browser.remove_unconfirmed(&HashSet::from([PathBuf::from("/root/stale")]));
        assert_eq!(*browser.visible, [0, 1]);
        assert_eq!(reader.directory.entries.len(), 3);
        assert_eq!(browser.visible_entry_index(Path::new("/root/hit")), Some(0));
        assert_eq!(
            browser.visible_entry_index(Path::new("/root/child/hit")),
            Some(1)
        );
        assert_eq!(browser.visible_entry_index(Path::new("/root/stale")), None);
    }

    #[test]
    fn hidden_filter_applies_below_the_search_root() {
        let root = Path::new("/.private/root");
        assert!(!hidden_under(root, &root.join("child/hit")));
        assert!(hidden_under(root, &root.join(".child/deeper/hit")));
        assert!(hidden_under(root, &root.join("child/.hit")));
    }
}
