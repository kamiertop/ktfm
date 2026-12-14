use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::base::ElementExt as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::resizable::{
    ResizablePanelGroup, h_resizable, resizable_panel, v_resizable,
};
use gpui_kit::component::{ActiveTheme, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, AppContext, Bounds, CursorStyle, Div, Entity, MouseButton, MouseDownEvent, Pixels,
    SharedString, Size, Stateful, Window, div, px, size,
};
use settings::config::tab::{GridSession, Location, PaneColumn, SplitLayout};
use settings::config::view::ViewMode;
use uuid::Uuid;

use super::App;
use super::breadcrumb::BreadcrumbScroll;
use super::browser::{Browser, PendingSelection};
use super::embed_terminal::TerminalResize;
use super::file_table::FileTable;
use super::path_editor::PathEditor;
use super::preferences::ActivePreferences;
use super::tabs::{BrowserTab, PageDrag, restore_tab_items};
use super::tags::TagChange;
use crate::style::{SIDEBAR_MAX_WIDTH, SIDEBAR_MIN_WIDTH, TITLE_BAR_HEIGHT};

const MAX_COLUMNS: usize = 3;
const MAX_PANES: usize = 6;

const GRID_ZOOM_SIZES: [Pixels; 17] = [
    px(48.),
    px(52.),
    px(56.),
    px(60.),
    px(64.),
    px(72.),
    px(80.),
    px(88.),
    px(96.),
    px(114.),
    px(132.),
    px(150.),
    px(168.),
    px(190.),
    px(212.),
    px(234.),
    px(256.),
];
const LIST_ZOOM_SIZES: [Pixels; 9] = [
    px(16.),
    px(20.),
    px(24.),
    px(28.),
    px(32.),
    px(40.),
    px(48.),
    px(56.),
    px(64.),
];
const FINE_STEPS_PER_LEGACY_STEP: i8 = 4;

fn zoom_sizes(mode: ViewMode) -> &'static [Pixels] {
    match mode {
        ViewMode::Grid => &GRID_ZOOM_SIZES,
        ViewMode::List => &LIST_ZOOM_SIZES,
    }
}

pub(super) fn clamp_zoom_step(mode: ViewMode, step: i8) -> i8 {
    let midpoint = i8::try_from(zoom_sizes(mode).len() / 2).unwrap_or(i8::MAX);
    step.clamp(-midpoint, midpoint)
}

pub(super) fn zoom_icon_size(mode: ViewMode, step: i8) -> Pixels {
    let sizes = zoom_sizes(mode);
    let index = (sizes.len() / 2).saturating_add_signed(isize::from(clamp_zoom_step(mode, step)));
    sizes[index]
}

fn restored_zoom_step(mode: ViewMode, step: i8, fine_zoom_steps: bool) -> i8 {
    let step = if fine_zoom_steps {
        step
    } else {
        step.saturating_mul(FINE_STEPS_PER_LEGACY_STEP)
    };
    clamp_zoom_step(mode, step)
}

mod drop;
pub(super) use drop::{FileDropTarget, folder_drop_feedback};
mod layout;
pub(super) use layout::PaneLayout;
const MIN_COLUMN_WIDTH: Pixels = px(200.);
const MIN_ROW_HEIGHT: Pixels = px(140.);

pub(super) struct BrowserPane {
    pub(super) id: Uuid,
    pub(super) folder_drop_hovered: Rc<Cell<bool>>,
    split_drop_hover: [Rc<Cell<Option<std::time::Instant>>>; 4],
    measured_size: Option<Size<Pixels>>,
    pub(super) tabs: Vec<BrowserTab>,
    pub(super) active_tab: usize,
    pub(super) navigation_revision: u64,
    pub(super) search: Entity<InputState>,
    pub(super) search_open: bool,
    pub(super) browser: Browser,
    pub(super) breadcrumb_scroll: BreadcrumbScroll,
    pub(super) path_editor: PathEditor,
    pub(super) file_table: Option<Entity<FileTable>>,
    pub(super) view_mode: ViewMode,
    pub(super) zoom_step: i8,
    pub(super) last_drag_scroll: Option<std::time::Instant>,
    pub(super) zoom_scroll: Option<(std::time::Instant, f32)>,
}

impl BrowserPane {
    pub(super) fn search_visible(&self) -> bool {
        self.search_open || !self.browser.query.is_empty()
    }

    pub(super) fn active_tab_id(&self) -> Uuid {
        self.tabs[self.active_tab].id
    }

    pub(super) fn restore_view(
        &mut self,
        mode: Option<ViewMode>,
        zoom_step: i8,
        fine_zoom_steps: bool,
    ) {
        if let Some(mode) = mode {
            self.view_mode = mode;
        }
        self.zoom_step = restored_zoom_step(self.view_mode, zoom_step, fine_zoom_steps);
    }

    pub(super) fn new(
        tabs: Vec<BrowserTab>,
        active_tab: usize,
        window: &mut Window,
        cx: &mut Context<App>,
    ) -> Self {
        let id = Uuid::new_v4();
        let view = &cx.global::<ActivePreferences>().0.view;
        let view_mode = view.view_mode;
        let show_hidden = tabs[active_tab].show_hidden;
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("输入路径或搜索文件"));
        cx.observe(&search, move |app, search, cx| {
            let query = search.read(cx).value().to_string();
            app.with_pane(id, |app| app.search_directory(query, cx));
        })
        .detach();
        cx.subscribe_in(&search, window, move |app, _, event, window, cx| {
            app.with_pane(id, |app| match event {
                InputEvent::Change => app.check_path_input(false, window, cx),
                InputEvent::PressEnter {
                    secondary: false,
                    shift: false,
                } => {
                    app.check_path_input(true, window, cx);
                }
                InputEvent::Blur => {
                    app.reset_path_suggestions();
                    cx.notify();
                }
                _ => {}
            });
        })
        .detach();
        Self {
            id,
            measured_size: None,
            folder_drop_hovered: Rc::default(),
            split_drop_hover: Default::default(),
            tabs,
            active_tab,
            navigation_revision: 0,
            search,
            search_open: false,
            browser: Browser::new(show_hidden),
            breadcrumb_scroll: BreadcrumbScroll::default(),
            path_editor: PathEditor::default(),
            file_table: None,
            view_mode,
            zoom_step: 0,
            last_drag_scroll: None,
            zoom_scroll: None,
        }
    }
}

#[derive(Clone, Copy)]
enum SplitGroup {
    Columns,
    Rows(usize),
    RowPanes(usize, usize),
}

impl App {
    // 后台操作可以临时指定目标窗格，用户焦点独立保存。
    pub(super) fn with_pane<R>(&mut self, id: Uuid, f: impl FnOnce(&mut Self) -> R) -> Option<R> {
        let index = self.pane_index(id)?;
        let previous = self.pane().id;
        let active = self.panes[self.active_pane].id;
        self.pane_target = index;
        let result = f(self);
        // 布局变更可能移动或删除旧窗格；回调主动切换焦点时保留新目标。
        self.pane_target = if self.panes[self.active_pane].id == active {
            self.pane_index(previous).unwrap_or(self.active_pane)
        } else {
            self.active_pane
        };
        Some(result)
    }

    pub(super) fn pane(&self) -> &BrowserPane {
        &self.panes[self.pane_target]
    }

    pub(super) fn visible_thumbnail_tabs(&self) -> Vec<Uuid> {
        std::iter::once(&self.panes[self.active_pane])
            .chain(
                self.panes
                    .iter()
                    .enumerate()
                    .filter_map(|(index, pane)| (index != self.active_pane).then_some(pane)),
            )
            .filter(|pane| pane.view_mode == ViewMode::Grid)
            .map(BrowserPane::active_tab_id)
            .collect()
    }

    pub(super) fn ordered_panes(&self) -> impl Iterator<Item = &BrowserPane> {
        self.panes.iter()
    }

    pub(super) fn pane_index(&self, id: Uuid) -> Option<usize> {
        self.panes.iter().position(|pane| pane.id == id)
    }

    pub(super) fn select_pane(&mut self, index: usize) {
        for pane in &mut self.panes {
            pane.browser.finish_selection_drag();
        }
        self.active_pane = index;
        self.pane_target = index;
    }

    pub(super) fn pane_changes_allowed(&self) -> bool {
        #[cfg(target_os = "linux")]
        if self.open_with.is_some() {
            return false;
        }
        self.file_name_editor.is_none()
            && self.file_properties.is_none()
            && self.trash_confirmation.is_none()
            && self.trash_failure_prompt.is_none()
            && !self.file_jobs.iter().any(|job| job.copy_conflict.is_some())
            && self.tag_editor.is_none()
            && self.bookmark_rename.is_none()
            && self.bookmark_properties.is_none()
            && self.volume_unlock.is_none()
    }

    pub(super) fn can_split(&self, layout: SplitLayout) -> bool {
        self.pane_layout.can_split(self.active_pane, layout)
    }

    pub(super) fn can_open_in_split(&self) -> bool {
        self.pane_changes_allowed()
            && self
                .pane_layout
                .open_split_layout(self.pane_target)
                .is_some()
    }

    pub(super) fn open_in_split(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.pane_changes_allowed() {
            return;
        }
        let Some(layout) = self.pane_layout.open_split_layout(self.pane_target) else {
            return;
        };
        let index = self
            .pane_layout
            .split_adjacent(self.pane_target, layout, true);
        self.insert_split_pane(index, Some(Location::directory(path)), None, window, cx);
    }

    pub(super) fn can_merge_vertical(&self) -> bool {
        self.pane_layout.columns[self.pane_layout.pane_column(self.active_pane).0].rows == 2
    }

    pub(super) fn can_merge_horizontal(&self) -> bool {
        let (column, row, _) = self.pane_layout.pane_row(self.active_pane);
        let current = &self.pane_layout.columns[column];
        current.row_panes[row] > 1 || self.pane_layout.columns.len() > 1
    }

    pub(super) fn open_split(
        &mut self,
        layout: SplitLayout,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.pane_changes_allowed() || !self.can_split(layout) {
            return;
        }
        let index = self.pane_layout.split(self.active_pane, layout, forward);
        self.insert_split_pane(index, self.current_location().cloned(), None, window, cx);
    }

    fn insert_split_pane(
        &mut self,
        index: usize,
        location: Option<Location>,
        reveal: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = BrowserTab::new(Uuid::new_v4(), location);
        let pane = BrowserPane::new(vec![tab], 0, window, cx);
        self.panes.insert(index, pane);
        self.select_pane(index);
        self.load_directory(window, cx);
        let browser = &mut self.panes[index].browser;
        if let Some(path) = reveal {
            let visible = browser.visible_entry_index(&path).is_some();
            browser.pending_selection = Some(PendingSelection::reveal(
                browser.selection_revision,
                [path].into(),
            ));
            if visible {
                browser.restore_snapshot_position();
            }
        }
        window.focus(&self.focus, cx);
        self.save_workspace(cx);
    }

    pub(super) fn restore_split(
        &mut self,
        grid: Option<GridSession>,
        fine_zoom_steps: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(grid) = grid else { return };
        let Some(layout) = PaneLayout::restore(grid.columns, grid.panes.len() + 1) else {
            // 布局异常时，仍可在主窗格打开保存的标签。
            for pane in grid.panes {
                let (tabs, _) = restore_tab_items(
                    &pane.tabs,
                    pane.active,
                    self.tag_state.read(cx).loaded_tags(),
                    None,
                );
                self.panes[self.pane_target].tabs.extend(tabs);
            }
            return;
        };
        self.pane_layout = layout;
        for pane in grid.panes {
            let (tabs, selected) = restore_tab_items(
                &pane.tabs,
                pane.active,
                self.tag_state.read(cx).loaded_tags(),
                self.home().map(ToOwned::to_owned),
            );
            let mut restored = BrowserPane::new(tabs, selected, window, cx);
            restored.restore_view(pane.view_mode, pane.zoom_step, fine_zoom_steps);
            self.panes.push(restored);
        }
        let inactive: Vec<_> = self
            .panes
            .iter()
            .filter(|pane| pane.id != self.panes[self.active_pane].id)
            .map(|pane| pane.id)
            .collect();
        for id in inactive {
            self.with_pane(id, |app| app.load_directory(window, cx));
        }
        self.select_pane(grid.active_index.min(self.panes.len() - 1));
    }

    pub(super) fn focus_pane(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index != self.active_pane && self.pane_changes_allowed() {
            self.select_pane(index);
            window.focus(&self.focus, cx);
            self.save_workspace(cx);
        }
    }

    fn merge_neighbor(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.pane_changes_allowed() {
            return;
        }
        let id = self.ordered_panes().nth(index).expect("相邻窗格存在").id;
        self.with_pane(id, |app| app.remember_active_tab(cx));
        let (column, row, _) = self.pane_layout.pane_row(index);
        self.pane_layout.remove_pane(column, row);
        let mut pane = self.panes.remove(index);
        self.select_pane(self.active_pane - usize::from(index < self.active_pane));
        let remember = cx.global::<ActivePreferences>().0.view.remember_tab_state;
        for tab in &mut pane.tabs {
            self.thumbnails.release_tab(tab.id);
            tab.release_resident_view(remember);
        }
        self.panes[self.pane_target].tabs.extend(pane.tabs);
        window.focus(&self.focus, cx);
        self.save_workspace(cx);
    }

    pub(super) fn merge_current_column(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self
            .neighbor(SplitLayout::Stacked, true)
            .or_else(|| self.neighbor(SplitLayout::Stacked, false))
        {
            self.merge_neighbor(index, window, cx);
        }
    }

    pub(super) fn merge_horizontal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (column, row, start) = self.pane_layout.pane_row(self.active_pane);
        let count = self.pane_layout.columns[column].row_panes[row];
        let index = if count > 1 {
            // 行内有分栏时，先合并同行窗格。
            if self.active_pane + 1 < start + count {
                Some(self.active_pane + 1)
            } else {
                Some(self.active_pane - 1)
            }
        } else {
            self.neighbor(SplitLayout::SideBySide, true)
                .or_else(|| self.neighbor(SplitLayout::SideBySide, false))
        };
        if let Some(index) = index {
            self.merge_neighbor(index, window, cx);
        }
    }

    pub(super) fn close_split(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.pane_changes_allowed() || self.panes.len() == 1 {
            return;
        }
        let inactive: Vec<_> = self
            .panes
            .iter()
            .filter(|pane| pane.id != self.panes[self.active_pane].id)
            .map(|pane| pane.id)
            .collect();
        for id in inactive {
            self.with_pane(id, |app| app.remember_active_tab(cx));
        }
        let mut active = self.panes.remove(self.active_pane);
        let remember = cx.global::<ActivePreferences>().0.view.remember_tab_state;
        for mut pane in self.panes.drain(..) {
            for tab in &mut pane.tabs {
                self.thumbnails.release_tab(tab.id);
                tab.release_resident_view(remember);
            }
            active.tabs.extend(pane.tabs);
        }
        self.panes.push(active);
        self.select_pane(0);
        self.pane_layout = PaneLayout::default();
        window.focus(&self.focus, cx);
        self.save_workspace(cx);
    }

    pub(super) fn close_empty_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.panes.len() > 1 && self.pane_changes_allowed() {
            let (column, row, start) = self.pane_layout.pane_row(self.active_pane);
            let layout = self.pane_layout.columns[column];
            let index = if layout.row_panes[row] > 1 {
                self.active_pane.min(start + layout.row_panes[row] - 2)
            } else if layout.rows == 2 {
                if row == 0 {
                    start
                } else {
                    start - layout.row_panes[0]
                }
            } else {
                self.active_pane.min(self.panes.len() - 2)
            };
            self.pane_layout.remove_pane(column, row);
            let pane = self.panes.remove(self.active_pane);
            for tab in &pane.tabs {
                self.thumbnails.release_tab(tab.id);
            }
            self.select_pane(index);
            window.focus(&self.focus, cx);
            self.save_workspace(cx);
        }
    }

    pub(super) fn sync_tags_in_panes(
        &mut self,
        event: &TagChange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sync_tag_change(event, window, cx);
        let inactive: Vec<_> = self
            .panes
            .iter()
            .filter(|pane| pane.id != self.panes[self.active_pane].id)
            .map(|pane| pane.id)
            .collect();
        for id in inactive {
            self.with_pane(id, |app| app.sync_tag_change(event, window, cx));
        }
        self.save_workspace(cx);
    }

    pub(super) fn focus_split_pane(
        &mut self,
        layout: SplitLayout,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.neighbor(layout, forward) {
            self.focus_pane(index, window, cx);
        }
    }

    fn neighbor(&self, layout: SplitLayout, forward: bool) -> Option<usize> {
        self.pane_layout.neighbor(self.active_pane, layout, forward)
    }

    // 行、列和单行窗格数量均由分屏上限约束，可精确转换为布局比例。
    #[allow(clippy::cast_precision_loss)]
    pub(super) fn browser_panes(
        &mut self,
        available: Size<Pixels>,
        border_width: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let width = available.width.max(px(0.));
        let height = (available.height - TITLE_BAR_HEIGHT - border_width * 2.).max(px(0.));
        if self.panes.len() == 1 {
            return self
                .browser_pane(size(width, height), false, true, window, cx)
                .into_any_element();
        }

        let active = self.panes[self.pane_target].id;
        let ids: Vec<_> = self.ordered_panes().map(|pane| pane.id).collect();
        let columns = self.pane_layout.columns.clone();
        let widths = column_extents(width, &columns);
        let column_minimum = MIN_COLUMN_WIDTH.min(width / columns.len() as f32);
        let structure: Vec<_> = columns
            .iter()
            .map(|column| (column.rows, column.row_panes))
            .collect();
        // 分屏结构变化时，组件按新布局的比例重新初始化尺寸。
        let group_id = SharedString::from(format!("browser-split-{ids:?}-{structure:?}"));
        let mut area = self.resizable_group(h_resizable(group_id), SplitGroup::Columns, cx);
        let mut start = 0;
        for (index, column) in columns.into_iter().enumerate() {
            let width = widths[index];
            let minimum = MIN_ROW_HEIGHT.min(height / column.rows as f32);
            let top = (height * column.top_ratio).clamp(minimum, (height - minimum).max(minimum));
            let mut rows =
                self.resizable_group(v_resizable("browser-column"), SplitGroup::Rows(index), cx);
            for row in 0..column.rows {
                let height = match (column.rows, row) {
                    (1, _) => height,
                    (_, 0) => top,
                    _ => height - top,
                };
                let count = column.row_panes[row];
                let row_ids = &ids[start..start + count];
                // 内层最小宽度总和须能放进外层列的最小宽度。
                let row_minimum = px(100.).min(column_minimum / count as f32);
                let widths = row_extents(width, row_minimum, count, column.row_ratios[row]);
                let mut line = self.resizable_group(
                    h_resizable(("browser-row", row)),
                    SplitGroup::RowPanes(index, row),
                    cx,
                );
                for (position, &id) in row_ids.iter().enumerate() {
                    let pane = self
                        .with_pane(id, |app| {
                            app.browser_pane(
                                size(widths[position], height),
                                true,
                                id == active,
                                window,
                                cx,
                            )
                        })
                        .expect("窗格存在");
                    line = line.child(
                        resizable_panel()
                            .size(widths[position])
                            .size_range(row_minimum..Pixels::MAX)
                            .child(pane),
                    );
                }
                start += count;
                rows = rows.child(
                    resizable_panel()
                        .size(height)
                        .size_range(minimum..Pixels::MAX)
                        .child(line),
                );
            }
            area = area.child(
                resizable_panel()
                    .size(width)
                    .size_range(column_minimum..Pixels::MAX)
                    .child(rows),
            );
        }
        // 分屏组填满侧栏之后剩余的空间，避免按整窗宽度重新分配窗格。
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(area)
            .into_any_element()
    }

    pub(super) fn sidebar_and_panes(
        &mut self,
        border_width: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let viewport = window.viewport_size();
        let sidebar_width = self
            .sidebar_resizable_state
            .read(cx)
            .sizes()
            .first()
            .copied()
            .unwrap_or(self.sidebar_width);
        let available = size(
            (viewport.width - sidebar_width - border_width * 2.).max(px(0.)),
            viewport.height,
        );
        let owner = cx.weak_entity();
        h_resizable("sidebar-layout")
            .with_state(&self.sidebar_resizable_state)
            // 分隔线由侧栏右边框绘制，与标题栏边框对齐。
            .with_handle_appearance(Rc::new(|_, _, _| Some(gpui_kit::Empty.into_any_element())))
            .on_resize(move |state, _, cx| {
                let Some(width) = state.read(cx).sizes().first().copied() else {
                    return;
                };
                let _ = owner.update(cx, |app, cx| {
                    if app.sidebar_width != width {
                        app.sidebar_width = width;
                        crate::app::window_geometry::GeometrySaver::schedule_sidebar_width(
                            width.as_f32(),
                            cx,
                        );
                        cx.notify();
                    }
                });
            })
            .child(
                resizable_panel()
                    .size(sidebar_width)
                    .size_range(SIDEBAR_MIN_WIDTH..SIDEBAR_MAX_WIDTH)
                    .fixed()
                    .child(self.sidebar(cx)),
            )
            .child(
                resizable_panel()
                    .bg(cx.theme().background)
                    .child(self.browser_panes(available, border_width, window, cx)),
            )
    }

    fn resizable_group(
        &self,
        group: ResizablePanelGroup,
        target: SplitGroup,
        cx: &Context<Self>,
    ) -> ResizablePanelGroup {
        let owner = cx.weak_entity();
        group.on_resize(move |state, _, cx| {
            let sizes = state.read(cx).sizes().clone();
            let total: Pixels = sizes.iter().copied().sum();
            if total <= px(0.) {
                return;
            }
            let _ = owner.update(cx, |app, cx| {
                match target {
                    SplitGroup::Columns => {
                        for (column, size) in app.pane_layout.columns.iter_mut().zip(&sizes) {
                            column.width_ratio = *size / total;
                        }
                    }
                    SplitGroup::Rows(column) => {
                        app.pane_layout.columns[column].top_ratio = sizes[0] / total;
                    }
                    SplitGroup::RowPanes(column, row) => {
                        let ratios = &mut app.pane_layout.columns[column].row_ratios[row];
                        for (ratio, size) in ratios.iter_mut().zip(&sizes) {
                            *ratio = *size / total;
                        }
                    }
                }
                app.save_workspace(cx);
                cx.notify();
            });
        })
    }

    fn browser_pane(
        &mut self,
        size: Size<Pixels>,
        split: bool,
        active: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let pane = &self.panes[self.pane_target];
        let id = pane.id;
        let measured_size = pane.measured_size;
        let size = measured_size.filter(|_| split).unwrap_or(size);
        let owner = cx.weak_entity();
        let theme = cx.theme();
        let top_border = if active { theme.primary } else { theme.border };
        let tab_bar_bounds = Rc::new(Cell::new(None::<Bounds<Pixels>>));
        let mouse_down_tab_bounds = tab_bar_bounds.clone();
        v_flex()
            .id(SharedString::from(id.to_string()))
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .when(split, |pane| {
                pane.size_full()
                    .on_prepaint(move |bounds, window, cx| {
                        if measured_size == Some(bounds.size) {
                            return;
                        }
                        // 网格列数和标签宽度使用组件实际分配的尺寸。
                        let owner = owner.clone();
                        window.defer(cx, move |_, cx| {
                            let _ = owner.update(cx, |app, cx| {
                                if let Some(index) = app.pane_index(id) {
                                    app.panes[index].measured_size = Some(bounds.size);
                                    cx.notify();
                                }
                            });
                        });
                    })
                    .child(
                        div()
                            .id("pane-drag-handle")
                            .h(px(8.))
                            .flex_shrink_0()
                            .flex()
                            .justify_center()
                            .items_center()
                            .cursor(CursorStyle::OpenHand)
                            .on_drag(
                                PageDrag {
                                    pane: id,
                                    tab: None,
                                },
                                Self::page_drag_preview("分栏".into(), cx),
                            )
                            .child(div().w(px(32.)).h(px(3.)).rounded_full().bg(top_border)),
                    )
                    .capture_any_mouse_down(cx.listener(
                        move |app, event: &MouseDownEvent, window, cx| {
                            if let MouseButton::Navigate(button) = event.button
                                && super::keymap::mouse_history_direction(
                                    &cx.global::<ActivePreferences>().0.shortcuts,
                                    button,
                                )
                                .is_none()
                            {
                                return;
                            }
                            if let Some(index) = app.pane_index(id)
                                && index != app.active_pane
                            {
                                if !app.pane_changes_allowed() {
                                    cx.stop_propagation();
                                } else if event.button != MouseButton::Left
                                    || !mouse_down_tab_bounds
                                        .get()
                                        .is_some_and(|bounds| bounds.contains(&event.position))
                                {
                                    app.focus_pane(index, window, cx);
                                }
                            }
                        },
                    ))
            })
            .when(!split, Styled::flex_1)
            .on_drag_move::<TerminalResize>(cx.listener(move |app, event, window, cx| {
                if app.panes[app.pane_target].id == id {
                    app.resize_embedded_terminal(event, window, cx);
                }
            }))
            .when(split || self.show_tab_bar(), |pane| {
                // 标签栏的左键点击同时选择窗格和标签，按下时不用先高亮旧标签。
                pane.child(
                    self.tab_bar(size.width, cx)
                        .on_prepaint(move |bounds, _, _| {
                            tab_bar_bounds.set(Some(bounds));
                        }),
                )
            })
            .child(self.file_area(size.width, window, cx))
            .children(self.embedded_terminal_panel(size.height))
    }
}

// 单行最多有三个窗格，数量可精确转换为 f32。
#[allow(clippy::cast_precision_loss)]
fn row_extents(width: Pixels, minimum: Pixels, count: usize, ratios: [f32; 3]) -> [Pixels; 3] {
    let sum: f32 = ratios[..count].iter().sum();
    let ratios = if sum.is_finite() && sum > 0. && ratios.iter().all(|ratio| *ratio >= 0.) {
        ratios.map(|ratio| ratio / sum)
    } else {
        [1. / count as f32; 3]
    };
    pane_extents(width, minimum, count, ratios)
}

fn column_extents(width: Pixels, columns: &[PaneColumn]) -> [Pixels; MAX_COLUMNS] {
    let mut ratios = [0.; MAX_COLUMNS];
    for (ratio, column) in ratios.iter_mut().zip(columns) {
        *ratio = column.width_ratio;
    }
    pane_extents(width, MIN_COLUMN_WIDTH, columns.len(), ratios)
}

// 尺寸分配最多处理三项，计数可精确转换为 f32。
#[allow(clippy::cast_precision_loss)]
fn pane_extents(extent: Pixels, minimum: Pixels, count: usize, ratios: [f32; 3]) -> [Pixels; 3] {
    let available = extent.max(px(0.));
    let minimum = minimum.min(available / count as f32);
    let mut sizes = [px(0.); 3];
    let mut remaining = available;
    for (index, size) in sizes[..count - 1].iter_mut().enumerate() {
        let upper = remaining - minimum * (count - index - 1) as f32;
        *size = (available * ratios[index]).clamp(minimum, upper.max(minimum));
        remaining -= *size;
    }
    sizes[count - 1] = remaining.max(px(0.));
    sizes
}

#[cfg(test)]
mod tests {
    use super::{ViewMode, pane_extents, restored_zoom_step, zoom_icon_size};
    use gpui_kit::px;

    #[test]
    fn zoom_restore_keeps_legacy_sizes_and_preserves_fine_steps() {
        for (mode, legacy_sizes) in [
            (ViewMode::Grid, &[48., 64., 96., 168., 256.][..]),
            (ViewMode::List, &[16., 32., 64.][..]),
        ] {
            let default_index = i8::try_from(legacy_sizes.len() / 2).unwrap();
            for (index, &expected) in legacy_sizes.iter().enumerate() {
                let step =
                    restored_zoom_step(mode, i8::try_from(index).unwrap() - default_index, false);
                assert_eq!(zoom_icon_size(mode, step), px(expected));
            }
            assert_eq!(restored_zoom_step(mode, -1, true), -1);
            assert_eq!(restored_zoom_step(mode, 1, true), 1);
        }
    }

    #[test]
    fn three_panes_share_space_equally_including_narrow_windows() {
        for extent in [px(430.), px(1200.)] {
            let sizes = pane_extents(extent, px(200.), 3, [1. / 3.; 3]);
            let expected = extent / 3.;
            assert!(
                sizes
                    .into_iter()
                    .all(|size| size > expected - px(0.01) && size < expected + px(0.01))
            );
        }
    }
}
