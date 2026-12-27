//! 定位面板共享目录快照，只为可见行生成显示名称。
use super::App;
use crate::app::browser::{DirectoryState, FilterPhase};
use daemon::browse::{DirectorySnapshot, NameMatcher};
use gpui_kit::{
    AnyElement, ScrollStrategy, Task, UniformListScrollHandle, Window,
    component::{ActiveTheme, input::InputEvent},
    div,
    prelude::*,
    px, uniform_list,
};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::{sync::Arc, time::Duration};

#[derive(Clone)]
enum LocatorSource {
    Snapshot(Arc<DirectorySnapshot>),
    // 递归搜索尚在追加结果时，只保留路径，避免下一批写入复制整个快照。
    Search(Arc<Vec<PathBuf>>),
}

impl LocatorSource {
    fn path(&self, index: usize) -> &Path {
        match self {
            Self::Snapshot(snapshot) => &snapshot.directory.entries[index].path,
            Self::Search(paths) => &paths[index],
        }
    }

    fn name(&self, index: usize) -> &OsStr {
        match self {
            Self::Snapshot(snapshot) => &snapshot.directory.entries[index].name,
            Self::Search(paths) => paths[index].file_name().unwrap_or(paths[index].as_os_str()),
        }
    }
}

pub(super) struct Locator {
    source: LocatorSource,
    visible: Arc<Vec<usize>>,
    results: Arc<Vec<usize>>,
    selected: usize,
    scroll: UniformListScrollHandle,
    revision: u64,
    work: Option<Task<()>>,
}
impl Locator {
    pub(super) fn move_selection(&mut self, forward: bool) {
        let count = self.results.len();
        if count == 0 {
            return;
        }
        self.selected = if forward {
            (self.selected + 1) % count
        } else {
            (self.selected + count - 1) % count
        };
        self.scroll
            .scroll_to_item(self.selected, ScrollStrategy::Nearest);
    }

    pub(super) fn view(&self, cx: &Context<App>) -> AnyElement {
        if self.results.is_empty() {
            return div()
                .p_2()
                .child(if self.work.is_some() {
                    tr!("palette.locating")
                } else {
                    tr!("browser.no_matches")
                })
                .into_any_element();
        }
        let hover = cx.theme().list_hover;
        let active = cx.theme().primary;
        let foreground = cx.theme().primary_foreground;
        let selected = self.selected;
        let source = self.source.clone();
        let results = self.results.clone();
        let owner = cx.weak_entity();
        let revision = self.revision;
        uniform_list(
            ("locate-results", revision),
            results.len(),
            move |range, _, _| {
                range
                    .map(|row| {
                        let i = results[row];
                        let name = source.name(i);
                        let owner = owner.clone();
                        div()
                            .id(("locate", i))
                            .h(px(32.))
                            .px_2()
                            .flex()
                            .items_center()
                            .cursor_pointer()
                            .rounded_md()
                            .when(row == selected, |d| {
                                d.bg(active)
                                    .text_color(foreground)
                                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            })
                            .when(row != selected, |d| d.hover(|s| s.bg(hover)))
                            .child(div().truncate().child(name.to_string_lossy().into_owned()))
                            .on_click(move |_, w, cx| {
                                let _ = owner
                                    .update(cx, |app, cx| app.locate_result(row, revision, w, cx));
                            })
                    })
                    .collect()
            },
        )
        .track_scroll(&self.scroll)
        .h(px(320.))
        .w_full()
        .into_any_element()
    }
}

impl App {
    pub(super) fn open_locator(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let b = &self.pane().browser;
        let DirectoryState::Ready(snapshot) = &b.state else {
            return;
        };
        let source = if b.filtering == FilterPhase::Search && self.recursive_search() {
            LocatorSource::Search(Arc::new(
                snapshot
                    .directory
                    .entries
                    .iter()
                    .map(|e| e.path.clone())
                    .collect(),
            ))
        } else {
            LocatorSource::Snapshot(snapshot.clone())
        };
        let visible = b.visible.clone();
        let locator = Locator {
            source,
            results: visible.clone(),
            visible,
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            revision: 0,
            work: None,
        };
        self.open_palette(Vec::new(), w, cx);
        if let Some(p) = &mut self.palette {
            p.locator = Some(locator);
        }
    }

    fn locate_result(&mut self, row: usize, revision: u64, w: &mut Window, cx: &mut Context<Self>) {
        let Some(l) = self.palette.as_ref().and_then(|p| p.locator.as_ref()) else {
            return;
        };
        if l.revision != revision {
            return;
        }
        let Some(&i) = l.results.get(row) else {
            return;
        };
        let path = l.source.path(i).to_owned();
        self.close_palette(w, cx);
        self.pane_mut().browser.locate(&path);
        self.refresh_selected_size(cx);
    }

    pub(super) fn locator_event(
        &mut self,
        event: &InputEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = &mut self.palette else {
            return;
        };
        let Some(l) = &mut p.locator else {
            return;
        };
        if matches!(
            event,
            InputEvent::PressEnter {
                secondary: false,
                shift: false
            }
        ) && !l.results.is_empty()
        {
            let revision = l.revision;
            let row = l.selected;
            self.locate_result(row, revision, w, cx);
            return;
        }
        if !matches!(event, InputEvent::Change) {
            return;
        }
        let query = p.input.read(cx).value().trim().to_lowercase();
        let id = p.input.entity_id();
        l.selected = 0;
        l.scroll = UniformListScrollHandle::new();
        l.revision += 1;
        let revision = l.revision;
        l.work = None;
        cx.notify();
        if query.is_empty() {
            l.results = l.visible.clone();
            return;
        }
        l.results = Arc::default();
        let visible = l.visible.clone();
        let source = l.source.clone();
        let executor = cx.background_executor().clone();
        l.work = Some(cx.spawn(async move |owner, cx| {
            executor.timer(Duration::from_millis(75)).await;
            let results = executor
                .spawn(async move {
                    let matcher = NameMatcher::CaseInsensitiveLiteral(query);
                    visible
                        .iter()
                        .copied()
                        .filter(|&i| matcher.matches(source.name(i)))
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = owner.update(cx, |app, cx| {
                if let Some(p) = &mut app.palette
                    && p.input.entity_id() == id
                    && let Some(l) = &mut p.locator
                    && l.revision == revision
                {
                    l.results = Arc::new(results);
                    l.work = None;
                    cx.notify();
                }
            });
        }));
    }
}
