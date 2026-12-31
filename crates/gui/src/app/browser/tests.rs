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
    browser.visible = vec![0, 2, 5, 8].into();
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
    browser.visible = vec![0, 2, 5, 8].into();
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
    assert!(Arc::ptr_eq(&cached.visible, &browser.visible));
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
fn moving_files_invalidates_cached_source_and_destination_before_returning() {
    use daemon::files::TransferMode;
    use daemon::job::{ItemResult, JobKind, JobResult};

    let browser = browser_with_entries();
    let DirectoryState::Ready(snapshot) = &browser.state else {
        panic!("测试目录应已加载");
    };
    let mut cache = RecentDirectories::default();
    for path in ["/src", "/dest", "/other"] {
        cache.insert(RecentDirectory {
            path: path.into(),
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
    }
    assert!(cache.get(Path::new("/src"), &browser).is_some());
    cache.invalidate_job(&JobResult {
        kind: JobKind::Transfer {
            mode: TransferMode::Move,
        },
        items: snapshot
            .directory
            .entries
            .iter()
            .map(|entry| ItemResult {
                source: Some(Path::new("/src").join(&entry.name)),
                target: Some(Path::new("/dest").join(&entry.name)),
                result: Ok(()),
            })
            .collect(),
        undo: Vec::new(),
    });
    assert!(cache.get(Path::new("/src"), &browser).is_none());
    assert!(cache.get(Path::new("/dest"), &browser).is_none());
    assert!(cache.get(Path::new("/other"), &browser).is_some());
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
    Arc::make_mut(&mut visible).reverse();
    browser.replace_snapshot(snapshot, visible, None);
    assert!(browser.restore_row.is_none());
}

#[test]
fn grid_scrollbar_uses_all_row_heights_after_initial_enumeration() {
    let mut browser = browser_with_entries();
    browser.coverage = super::SnapshotCoverage::Partial;
    Arc::make_mut(&mut browser.visible).truncate(4);
    browser.prepare_grid_scroll(3, px(100.), px(80.));
    assert!(!browser.scrollbar_ready());

    Arc::make_mut(&mut browser.visible).extend([4, 5, 6, 7, 8]);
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
    browser.visible = vec![0, 1, 2, 3, 4].into();
    browser.prepare_grid_scroll(3, px(100.), px(80.));
    browser.grid_scroll.scroll_to(gpui_kit::ListOffset {
        item_ix: 1,
        offset_in_item: px(12.),
    });
    Arc::make_mut(&mut browser.visible).extend([5, 6, 7, 8]);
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

#[test]
fn selected_size_keeps_last_value_while_folder_keeps_changing() {
    use super::{AtomicBool, ReadTask, SelectedSize, SizeRead};
    use gpui_kit::Task;

    let read = |path: &str, size, busy: bool| SizeRead {
        path: path.into(),
        revision: 1,
        size,
        task: busy.then(|| ReadTask {
            cancelled: Arc::new(AtomicBool::new(false)),
            _task: Task::ready(()),
        }),
    };
    let next = |previous: &SizeRead, path: &str, revision| {
        SizeRead::pending_size(Some(previous), Path::new(path), revision)
    };
    let ready = read("/d/a", SelectedSize::Ready(7), false);

    // 快照未变：沿用现有结果。
    assert!(next(&ready, "/d/a", 1).is_none());
    // 快照刷新：重算期间仍显示旧大小，而不是回到“正在计算”。
    assert!(matches!(
        next(&ready, "/d/a", 2),
        Some(SelectedSize::Ready(7))
    ));
    // 换了条目：旧大小不能套用到新条目上。
    assert!(matches!(
        next(&ready, "/d/b", 2),
        Some(SelectedSize::Loading)
    ));
    assert!(matches!(
        SizeRead::pending_size(None, Path::new("/d/a"), 2),
        Some(SelectedSize::Loading)
    ));
    // 计算尚未结束时快照又刷新：不打断进行中的计算。
    assert!(next(&read("/d/a", SelectedSize::Loading, true), "/d/a", 2).is_none());
    // 上次读取失败：重算期间显示“正在计算”。
    assert!(matches!(
        next(&read("/d/a", SelectedSize::Unavailable, false), "/d/a", 2),
        Some(SelectedSize::Loading)
    ));
}
