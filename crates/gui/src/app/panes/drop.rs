use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use daemon::files::TransferMode;
use daemon::job::FileJob;

use gpui_kit::component::{ActiveTheme, h_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    App as GuiApp, AppContext, Bounds, Div, ExternalPaths, Pixels, Stateful, StyleRefinement,
    WeakEntity, Window, relative,
};
use settings::config::tab::{Location, SplitLayout};
use uuid::Uuid;
use vfs::{EntryKind, EntryOrigin};

use crate::app::App;
use crate::app::bookmarks::BrowserDrag;
use crate::app::file_area::FileLayout;
use crate::app::preferences::ActivePreferences;

#[derive(Clone)]
pub(in crate::app) struct FileDropTarget {
    pane_id: Uuid,
    layout: FileLayout,
    viewport: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl FileDropTarget {
    pub(in crate::app) fn new(pane_id: Uuid, layout: FileLayout) -> Self {
        Self {
            pane_id,
            layout,
            viewport: Rc::new(Cell::new(None)),
        }
    }

    pub(in crate::app) fn measure(&self, bounds: Bounds<Pixels>, window: &Window) {
        self.viewport
            .set(Some(self.layout.content_viewport(bounds, window)));
    }

    fn hovered_viewport(&self, window: &Window) -> Option<Bounds<Pixels>> {
        self.viewport
            .get()
            .filter(|viewport| viewport.contains(&window.mouse_position()))
    }

    fn folder_at<'a>(&self, app: &'a App, window: &Window) -> Option<&'a Path> {
        let viewport = self.hovered_viewport(window)?;
        let browser = &app.panes[app.pane_index(self.pane_id)?].browser;
        App::measure_selection_hitboxes(browser, self.layout, viewport, window);
        let position = window.mouse_position();
        let index = browser
            .selection_hitboxes
            .borrow()
            .iter()
            .find_map(|&(index, bounds)| bounds.contains(&position).then_some(index))?;
        let entry = browser.entry(index)?;
        (entry.kind == EntryKind::Directory && matches!(entry.origin, EntryOrigin::Local))
            .then_some(entry.path.as_path())
    }

    pub(in crate::app) fn transfer(
        &self,
        app: &mut App,
        paths: &[PathBuf],
        external: bool,
        window: &mut Window,
        cx: &mut Context<App>,
    ) {
        if self.hovered_viewport(window).is_none()
            || !app.pane_changes_allowed()
            || app.has_regular_file_job()
        {
            return;
        }
        let folder = self.folder_at(app, window).map(Path::to_owned);
        let mode = transfer_mode(external, window.modifiers().control);
        let duplicate = duplicate_in_place(cx);
        app.with_pane(self.pane_id, |app| {
            let Some(directory) = folder.or_else(|| app.location().map(Path::to_owned)) else {
                return;
            };
            if !can_transfer_paths(paths, &directory, mode, duplicate) {
                return;
            }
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
        });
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
) -> Stateful<Div> {
    let external_destination = destination.clone();
    let accepts_transfer = move |cx: &GuiApp| {
        owner.upgrade().is_some_and(|app| {
            let app = app.read(cx);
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
            &destination,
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

#[derive(Clone, Copy)]
enum SplitEdge {
    Left,
    Right,
    Top,
    Bottom,
}

impl SplitEdge {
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
            Self::Left => "向左分屏",
            Self::Right => "向右分屏",
            Self::Top => "向上分屏",
            Self::Bottom => "向下分屏",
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
        let owner = cx.weak_entity();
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
        [
            SplitEdge::Left,
            SplitEdge::Right,
            SplitEdge::Top,
            SplitEdge::Bottom,
        ]
        .into_iter()
        .filter(move |edge| {
            can_accept
                && pane_index
                    .is_some_and(|index| self.pane_layout.can_split(index, edge.layout().0))
        })
        .map(move |edge| {
            let internal_target = target.clone();
            let external_target = target.clone();
            let visual_target = target.clone();
            let owner = owner.clone();
            let highlight_edge = move |style, window: &Window, cx: &GuiApp| {
                if visual_target.hovered_viewport(window).is_some()
                    && owner
                        .upgrade()
                        .is_some_and(|app| visual_target.folder_at(app.read(cx), window).is_none())
                {
                    highlight(style)
                } else {
                    style
                }
            };
            let highlight_internal = highlight_edge.clone();
            let zone = h_flex()
                .id(edge.label())
                .absolute()
                .items_center()
                .justify_center();
            // 两侧落点占据角落，上下落点只覆盖中间，避免同一个位置匹配两个方向。
            match edge {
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
            })
            .on_drop(cx.listener(move |app, drag: &BrowserDrag, window, cx| {
                if internal_target.hovered_viewport(window).is_none() {
                    return;
                }
                if internal_target.folder_at(app, window).is_some() {
                    if let Some(path) = drag.path() {
                        internal_target.transfer(
                            app,
                            std::slice::from_ref(path),
                            false,
                            window,
                            cx,
                        );
                    }
                    return;
                }
                match drag {
                    BrowserDrag::Folder(path) => {
                        app.split_for_path(pane_id, edge, path, true, window, cx)
                    }
                    BrowserDrag::File(path, _) => {
                        app.split_for_path(pane_id, edge, path, false, window, cx)
                    }
                    BrowserDrag::Existing { .. } => {}
                }
            }))
            .on_drop(cx.listener(move |app, paths: &ExternalPaths, window, cx| {
                if external_target.hovered_viewport(window).is_none() {
                    return;
                }
                if let [path] = paths.paths()
                    && external_target.folder_at(app, window).is_none()
                {
                    app.split_for_external_path(pane_id, edge, path.clone(), window, cx);
                } else {
                    external_target.transfer(app, paths.paths(), true, window, cx);
                }
            }))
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
            || !self.pane_layout.can_split(target, layout)
        {
            return;
        }
        let (directory, reveal) = if directory {
            (path.to_owned(), None)
        } else {
            let Some(parent) = path.parent() else { return };
            (parent.to_owned(), Some(path.to_owned()))
        };
        let index = self.pane_layout.split_adjacent(target, layout, forward);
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
