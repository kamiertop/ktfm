use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use daemon::files::TransferMode;
use daemon::job::FileJob;

use gpui_kit::base::ElementExt as _;
use gpui_kit::component::{ActiveTheme, h_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App as GuiApp, AppContext, Bounds, Div, ExternalPaths, Pixels, Stateful, StyleRefinement,
    WeakEntity, Window, px, relative,
};
use settings::config::tab::{Location, SplitLayout};
use uuid::Uuid;

use crate::app::App;
use crate::app::bookmarks::BrowserDrag;
use crate::app::file_area::FileLayout;
use crate::app::preferences::ActivePreferences;

#[derive(Clone, Copy)]
struct SplitDropZone {
    edge: SplitEdge,
    bounds: Bounds<Pixels>,
}

#[derive(Clone)]
pub(in crate::app) struct FileDropTarget {
    pane_id: Uuid,
    layout: FileLayout,
    count: usize,
    viewport: Rc<Cell<Option<Bounds<Pixels>>>>,
    folder_hovered: Rc<Cell<bool>>,
    visible_split: Rc<Cell<Option<SplitDropZone>>>,
    scroll_queued: Rc<Cell<bool>>,
}

impl FileDropTarget {
    pub(in crate::app) fn new(
        pane_id: Uuid,
        layout: FileLayout,
        count: usize,
        folder_hovered: Rc<Cell<bool>>,
    ) -> Self {
        Self {
            pane_id,
            layout,
            count,
            folder_hovered,
            viewport: Rc::new(Cell::new(None)),
            visible_split: Rc::default(),
            scroll_queued: Rc::default(),
        }
    }

    pub(in crate::app) fn measure(&self, bounds: Bounds<Pixels>, window: &Window) {
        // 每帧先清空，由命中的文件夹在绘制分屏热区前标记悬停。
        self.folder_hovered.set(false);
        self.visible_split.set(None);
        self.viewport
            .set(Some(self.layout.content_viewport(bounds, window)));
    }

    fn hovered_viewport(&self, window: &Window) -> Option<Bounds<Pixels>> {
        self.viewport
            .get()
            .filter(|viewport| viewport.contains(&window.mouse_position()))
    }

    fn edge_speed(&self, window: &Window) -> Pixels {
        let Some(viewport) = self.hovered_viewport(window) else {
            return Pixels::ZERO;
        };
        // 内容无需滚动时，边缘仍供原来的拖拽分屏使用。
        if self.layout.drag_content_height(self.count) <= viewport.size.height {
            return Pixels::ZERO;
        }
        drag_speed(
            window.mouse_position().y - viewport.top(),
            viewport.size.height,
        )
    }

    /// 由悬停绘制驱动下一帧，鼠标停住也能滚动，离开或松手后自动停止。
    pub(in crate::app) fn scroll_on_hover(&self, owner: &WeakEntity<App>, window: &Window) {
        if self.edge_speed(window) == Pixels::ZERO || self.scroll_queued.replace(true) {
            return;
        }
        let target = self.clone();
        let owner = owner.clone();
        window.on_next_frame(move |window, cx| {
            target.scroll_queued.set(false);
            let speed = target.edge_speed(window);
            if !cx.has_active_drag() || speed == Pixels::ZERO {
                return;
            }
            let _ = owner.update(cx, |app, cx| {
                if !app.pane_changes_allowed() {
                    return;
                }
                app.with_pane(target.pane_id, |app| {
                    app.scroll_dragged_files(target.layout, speed, window, cx);
                });
            });
        });
    }

    pub(in crate::app) fn drop_internal(
        &self,
        app: &mut App,
        drag: &BrowserDrag,
        window: &mut Window,
        cx: &mut Context<App>,
    ) {
        if let Some(path) = drag.path() {
            if let Some(edge) = self.take_split_edge(window) {
                let directory = matches!(drag, BrowserDrag::Folder(_));
                app.split_for_path(self.pane_id, edge, path, directory, window, cx);
            } else {
                self.transfer_to_current(app, std::slice::from_ref(path), false, window, cx);
            }
        }
    }

    pub(in crate::app) fn drop_external(
        &self,
        app: &mut App,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<App>,
    ) {
        if let [path] = paths
            && let Some(edge) = self.take_split_edge(window)
        {
            app.split_for_external_path(self.pane_id, edge, path.clone(), window, cx);
        } else {
            self.transfer_to_current(app, paths, true, window, cx);
        }
    }

    fn take_split_edge(&self, window: &Window) -> Option<SplitEdge> {
        self.hovered_viewport(window)?;
        let SplitDropZone { edge, bounds } = self.visible_split.take()?;
        bounds.contains(&window.mouse_position()).then_some(edge)
    }

    fn transfer_to_current(
        &self,
        app: &mut App,
        paths: &[PathBuf],
        external: bool,
        window: &mut Window,
        cx: &mut Context<App>,
    ) {
        if self.hovered_viewport(window).is_some() {
            app.with_pane(self.pane_id, |app| {
                if let Some(directory) = app.location().map(Path::to_owned) {
                    transfer_to(app, paths, directory, external, window, cx);
                }
            });
        }
    }
}

fn transfer_to(
    app: &mut App,
    paths: &[PathBuf],
    directory: PathBuf,
    external: bool,
    window: &mut Window,
    cx: &mut Context<App>,
) {
    if !app.pane_changes_allowed() || app.has_regular_file_job() {
        return;
    }
    let mode = transfer_mode(external, window.modifiers().control);
    let duplicate = duplicate_in_place(cx);
    if can_transfer_paths(paths, &directory, mode, duplicate) {
        app.run_file_job(
            FileJob::Transfer {
                sources: paths.to_vec().into(),
                directory,
                mode,
                duplicate_on_same_directory_paste: duplicate,
            },
            window,
            cx,
        );
    }
}

fn duplicate_in_place(cx: &GuiApp) -> bool {
    cx.global::<ActivePreferences>()
        .0
        .operations
        .duplicate_on_same_directory_paste
}

fn transfer_mode(external: bool, control: bool) -> TransferMode {
    if external || control {
        TransferMode::Copy
    } else {
        TransferMode::Move
    }
}

fn can_transfer(source: &Path, directory: &Path, mode: TransferMode, duplicate: bool) -> bool {
    source.is_absolute()
        && source.file_name().is_some()
        && directory.is_absolute()
        && !directory.starts_with(source)
        && (source.parent() != Some(directory) || (mode == TransferMode::Copy && duplicate))
}

fn can_transfer_paths(
    paths: &[PathBuf],
    directory: &Path,
    mode: TransferMode,
    duplicate: bool,
) -> bool {
    !paths.is_empty()
        && paths
            .iter()
            .all(|source| can_transfer(source, directory, mode, duplicate))
}

pub(in crate::app) fn folder_drop_feedback(
    row: Stateful<Div>,
    destination: PathBuf,
    owner: WeakEntity<App>,
    pane_id: Uuid,
    revision: u64,
) -> Stateful<Div> {
    let external_destination = destination.clone();
    let drop_owner = owner.clone();
    let drop_into_folder =
        move |paths: &[PathBuf], external, window: &mut Window, cx: &mut GuiApp| {
            let _ = drop_owner.update(cx, |app, cx| {
                app.with_pane(pane_id, |app| {
                    if app.pane().browser.snapshot_revision == revision {
                        transfer_to(app, paths, destination.clone(), external, window, cx);
                    }
                });
            });
        };
    let drop_internal = drop_into_folder.clone();
    let internal_destination = external_destination.clone();
    let accepts_transfer = move |cx: &GuiApp| {
        owner.upgrade().is_some_and(|app| {
            let app = app.read(cx);
            let Some(index) = app.pane_index(pane_id) else {
                return false;
            };
            let pane = &app.tab().panes[index];
            if pane.browser.snapshot_revision != revision {
                return false;
            }
            pane.folder_drop_hovered.set(true);
            app.pane_changes_allowed() && !app.has_regular_file_job()
        })
    };
    let internal_accepts_transfer = accepts_transfer.clone();
    row.drag_over::<BrowserDrag>(move |style, drag, window, cx| {
        if !internal_accepts_transfer(cx) {
            return style;
        }
        let Some(source) = drag.path() else {
            return style;
        };
        transfer_drop_highlight(
            style,
            &internal_destination,
            std::slice::from_ref(source),
            false,
            window,
            cx,
        )
    })
    .drag_over::<ExternalPaths>(move |style, drag, window, cx| {
        if accepts_transfer(cx) {
            transfer_drop_highlight(style, &external_destination, drag.paths(), true, window, cx)
        } else {
            style
        }
    })
    // 用绘制高亮的同一个元素接收投放，卡片周围的空白交给文件区。
    .on_drop(move |drag: &BrowserDrag, window, cx| {
        if let Some(path) = drag.path() {
            drop_internal(std::slice::from_ref(path), false, window, cx);
        }
    })
    .on_drop(move |drag: &ExternalPaths, window, cx| {
        drop_into_folder(drag.paths(), true, window, cx);
    })
}

fn transfer_drop_highlight(
    style: StyleRefinement,
    destination: &Path,
    paths: &[PathBuf],
    external: bool,
    window: &Window,
    cx: &GuiApp,
) -> StyleRefinement {
    let mode = transfer_mode(external, window.modifiers().control);
    if can_transfer_paths(paths, destination, mode, duplicate_in_place(cx)) {
        let accent = cx.theme().primary;
        style
            .bg(accent.opacity(0.15))
            .border_1()
            .border_color(accent)
    } else {
        style
    }
}

// 只在内容区上下边缘滚动，给矮窗格留出中间的普通投放区域。
const SCROLL_BAND: Pixels = px(40.);
const MIN_SPEED: f32 = 100.;
const MAX_SPEED: f32 = 800.;
const MAX_BAND_RATIO: f32 = 0.2;
fn drag_speed(y: Pixels, height: Pixels) -> Pixels {
    let band = SCROLL_BAND.min(height * MAX_BAND_RATIO);
    if band <= Pixels::ZERO || y < Pixels::ZERO || y > height {
        return Pixels::ZERO;
    }
    let distance = y.min(height - y);
    if distance >= band {
        return Pixels::ZERO;
    }
    let direction = if y < height * 0.5 { -1. } else { 1. };
    px(direction * (MIN_SPEED + (MAX_SPEED - MIN_SPEED) * (1. - distance / band)))
}

const SPLIT_DROP_DELAY: Duration = Duration::from_millis(300);

#[derive(Clone, Copy)]
enum SplitEdge {
    Left,
    Right,
    Top,
    Bottom,
}

impl SplitEdge {
    const ALL: [Self; 4] = [Self::Left, Self::Right, Self::Top, Self::Bottom];

    fn layout(self) -> (SplitLayout, bool) {
        match self {
            Self::Left => (SplitLayout::SideBySide, false),
            Self::Right => (SplitLayout::SideBySide, true),
            Self::Top => (SplitLayout::Stacked, false),
            Self::Bottom => (SplitLayout::Stacked, true),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Left => tr!("pane.split_left"),
            Self::Right => tr!("pane.split_right"),
            Self::Top => tr!("pane.split_up"),
            Self::Bottom => tr!("pane.split_down"),
        }
    }
}

impl App {
    pub(in crate::app) fn split_drop_targets(
        &self,
        target: FileDropTarget,
        cx: &Context<Self>,
    ) -> impl Iterator<Item = impl IntoElement> {
        let pane_id = target.pane_id;
        let can_accept = self.pane_changes_allowed();
        let pane_index = self.pane_index(pane_id);
        let theme = cx.theme();
        let accent = theme.primary;
        let surface = theme.background.blend(accent.opacity(0.19)).opacity(0.94);
        let foreground = theme.foreground;
        let highlight = move |style: StyleRefinement| {
            style
                .opacity(1.)
                .bg(surface)
                .border_color(accent)
                .text_color(foreground)
        };
        SplitEdge::ALL.into_iter().filter_map(move |edge| {
            let index = pane_index?;
            let pane = &self.tab().panes[index];
            let hover = &pane.split_drop_hover[edge as usize];
            if !can_accept || !self.tab().pane_layout.can_split(index, edge.layout().0) {
                hover.set(None);
                return None;
            }
            let bounds = Rc::new(Cell::new(None));
            let measured_bounds = bounds.clone();
            let visual_target = target.clone();
            let visual_hover = hover.clone();
            let reset_hover = hover.clone();
            let highlight_edge = move |style, window: &Window, cx: &GuiApp| {
                if visual_target.hovered_viewport(window).is_none()
                    || visual_target.folder_hovered.get()
                    || visual_target.edge_speed(window) != Pixels::ZERO
                {
                    visual_hover.set(None);
                    return style;
                }

                if let Some(started) = visual_hover.get() {
                    if started.elapsed() >= SPLIT_DROP_DELAY
                        && let Some(bounds) = bounds.get()
                    {
                        visual_target
                            .visible_split
                            .set(Some(SplitDropZone { edge, bounds }));
                        return highlight(style);
                    }
                    return style;
                }

                let started = Instant::now();
                visual_hover.set(Some(started));
                let hover = visual_hover.clone();
                let timer = cx.background_executor().timer(SPLIT_DROP_DELAY);
                window
                    .spawn(cx, async move |cx| {
                        timer.await;
                        if hover.get() == Some(started) {
                            let _ = cx.update(|window, _| window.refresh());
                        }
                    })
                    .detach();
                style
            };
            let highlight_internal = highlight_edge.clone();
            let zone = h_flex()
                .id(("split-edge", edge as usize))
                .absolute()
                .items_center()
                .justify_center();
            // 两侧落点占据角落，上下落点只覆盖中间，避免同一个位置匹配两个方向。
            let zone = match edge {
                SplitEdge::Left => zone.left_0().top_0().bottom_0().w(relative(0.22)),
                SplitEdge::Right => zone.right_0().top_0().bottom_0().w(relative(0.22)),
                SplitEdge::Top => zone
                    .top_0()
                    .left(relative(0.22))
                    .right(relative(0.22))
                    .h(relative(0.24)),
                SplitEdge::Bottom => zone
                    .bottom_0()
                    .left(relative(0.22))
                    .right(relative(0.22))
                    .h(relative(0.24)),
            }
            .on_prepaint(move |bounds, window, cx| {
                measured_bounds.set(Some(bounds));
                if !cx.has_active_drag() || !bounds.contains(&window.mouse_position()) {
                    reset_hover.set(None);
                }
            })
            .opacity(0.)
            .border_2()
            .rounded_md()
            .text_sm()
            .child(edge.label())
            .can_drop(|drag, _, _| {
                matches!(
                    drag.downcast_ref::<BrowserDrag>(),
                    Some(BrowserDrag::Folder(_) | BrowserDrag::File(..))
                ) || drag
                    .downcast_ref::<ExternalPaths>()
                    .is_some_and(|paths| !paths.paths().is_empty())
            })
            .drag_over::<BrowserDrag>(move |style, _, window, cx| {
                highlight_internal(style, window, cx)
            })
            .drag_over::<ExternalPaths>(move |style, paths, window, cx| {
                if paths.paths().len() == 1 {
                    highlight_edge(style, window, cx)
                } else {
                    style
                }
            });
            Some(zone)
        })
    }

    fn split_for_path(
        &mut self,
        pane_id: Uuid,
        edge: SplitEdge,
        path: &Path,
        directory: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (layout, forward) = edge.layout();
        let Some(target) = self.pane_index(pane_id) else {
            return;
        };
        if !path.is_absolute()
            || !self.pane_changes_allowed()
            || !self.tab().pane_layout.can_split(target, layout)
        {
            return;
        }
        let (directory, reveal) = if directory {
            (path.to_owned(), None)
        } else {
            let Some(parent) = path.parent() else { return };
            (parent.to_owned(), Some(path.to_owned()))
        };
        let index = self.tabs[self.active_tab]
            .pane_layout
            .split_adjacent(target, layout, forward);
        self.insert_split_pane(
            index,
            Some(Location::directory(directory)),
            reveal,
            window,
            cx,
        );
    }

    fn split_for_external_path(
        &self,
        pane_id: Uuid,
        edge: SplitEdge,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let lookup = cx.background_spawn(async move {
            let metadata = path.metadata().ok()?;
            (metadata.is_dir() || metadata.is_file()).then_some((path, metadata.is_dir()))
        });
        cx.spawn_in(window, async move |app, cx| {
            if let Some((path, directory)) = lookup.await {
                let _ = app.update_in(cx, |app, window, cx| {
                    app.split_for_path(pane_id, edge, &path, directory, window, cx);
                });
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{TransferMode, can_transfer_paths, transfer_mode};

    #[test]
    fn drag_speed_increases_near_edges_and_stops_outside() {
        use super::{drag_speed, px};
        let speed = |y| drag_speed(px(y), px(400.));
        assert!(speed(0.) < speed(25.) && speed(25.) < px(0.));
        assert_eq!(speed(380.), -speed(20.));
        for y in [-1., 40., 200., 360., 401.] {
            assert_eq!(speed(y), px(0.));
        }
        assert_eq!(drag_speed(px(15.), px(30.)), px(0.));
    }

    #[test]
    fn control_copies_and_external_drops_preserve_the_source() {
        assert_eq!(transfer_mode(false, false), TransferMode::Move);
        assert_eq!(transfer_mode(false, true), TransferMode::Copy);
        assert_eq!(transfer_mode(true, false), TransferMode::Copy);
    }

    #[test]
    fn transfers_require_valid_destinations_for_all_sources() {
        let root = std::env::temp_dir();
        let source = root.join("source");
        let target = root.join("target");
        let paths = [source.clone()];
        assert!(can_transfer_paths(
            &paths,
            &target,
            TransferMode::Move,
            false
        ));
        assert!(!can_transfer_paths(
            &paths,
            &source.join("child"),
            TransferMode::Copy,
            true
        ));
        assert!(!can_transfer_paths(&paths, &root, TransferMode::Move, true));
        assert!(!can_transfer_paths(
            &paths,
            &root,
            TransferMode::Copy,
            false
        ));
        assert!(can_transfer_paths(&paths, &root, TransferMode::Copy, true));
        assert!(!can_transfer_paths(
            &[source, target.clone()],
            &target,
            TransferMode::Move,
            false
        ));
    }
}
