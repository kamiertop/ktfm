use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::base::{ElementExt as _, ResizeHandleRenderer};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::resizable::{
    ResizablePanelGroup, h_resizable, resizable_panel, resize_handle_appearance, v_resizable,
};
use gpui_kit::component::{ActiveTheme, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, AppContext, Axis, Bounds, Div, Entity, MouseButton, MouseDownEvent, Pixels,
    SharedString, Size, Stateful, Window, canvas, div, fill, point, px, size,
};
use settings::config::tab::{Location, PaneColumn, SplitLayout};
use settings::config::view::ViewMode;
use uuid::Uuid;

use super::App;
use super::breadcrumb::BreadcrumbScroll;
use super::browser::{Browser, PendingSelection};
use super::embed_terminal::{PaneTerminal, TerminalResize};
use super::file_table::FileTable;
use super::path_editor::PathEditor;
use super::preferences::ActivePreferences;
use super::tabs::PaneNavigation;
use super::tags::TagChange;
use crate::style::{SIDEBAR_MAX_WIDTH, SIDEBAR_MIN_WIDTH, TITLE_BAR_HEIGHT, pane_focus_color};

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
    pub(super) navigation: PaneNavigation,
    pub(super) terminal: PaneTerminal,
    pub(super) locked: bool,
    pub(super) navigation_revision: u64,
    pub(super) search: Entity<InputState>,
    pub(super) filters: [Entity<InputState>; 2],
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

    pub(super) fn new(
        navigation: PaneNavigation,
        window: &mut Window,
        cx: &mut Context<App>,
    ) -> Self {
        let id = Uuid::new_v4();
        let view = &cx.global::<ActivePreferences>().0.view;
        let view_mode = view.view_mode;
        let show_hidden = navigation.show_hidden;
        let search = cx.new(|cx| crate::i18n::input("pane.search_hint", window, cx));
        let filters = ["pane.extensions_hint", "pane.excluded_hint"].map(|hint| {
            let field = cx.new(|cx| crate::i18n::input(hint, window, cx));
            cx.subscribe(&field, move |app, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    app.with_pane(id, |app| {
                        let pane = app.pane();
                        let mut options = pane.browser.search_options.clone();
                        if options.content() {
                            options.extensions = pane.filters[0].read(cx).value().to_string();
                            options.excluded = pane.filters[1].read(cx).value().to_string();
                            let query = pane.search.read(cx).value();
                            app.update_search(&query, options, cx);
                        }
                    });
                }
            })
            .detach();
            field
        });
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
            navigation,
            terminal: PaneTerminal::default(),
            locked: false,
            navigation_revision: 0,
            search,
            filters,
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
}

impl App {
    // 后台操作可以临时指定目标窗格，用户焦点独立保存。
    pub(super) fn with_pane<R>(&mut self, id: Uuid, f: impl FnOnce(&mut Self) -> R) -> Option<R> {
        let index = self.pane_index(id)?;
        let previous = self.pane().id;
        let active = self.tab().focused_pane().id;
        self.pane_target = index;
        let result = f(self);
        // 布局变更可能移动或删除旧窗格；回调主动切换焦点时保留新目标。
        self.pane_target = if self.tab().focused_pane().id == active {
            self.pane_index(previous).unwrap_or(self.tab().active_pane)
        } else {
            self.tab().active_pane
        };
        Some(result)
    }

    pub(super) fn pane_mut(&mut self) -> &mut BrowserPane {
        &mut self.tabs[self.active_tab].panes[self.pane_target]
    }

    pub(super) fn pane(&self) -> &BrowserPane {
        &self.tab().panes[self.pane_target]
    }

    pub(super) fn is_active_split_pane(&self) -> bool {
        self.tab().panes.len() > 1 && self.pane_target == self.tab().active_pane
    }

    pub(super) fn visible_thumbnail_panes(&self) -> Vec<Uuid> {
        std::iter::once(self.tab().focused_pane())
            .chain(
                self.tab()
                    .panes
                    .iter()
                    .enumerate()
                    .filter_map(|(index, pane)| (index != self.tab().active_pane).then_some(pane)),
            )
            .filter(|pane| pane.view_mode == ViewMode::Grid)
            .map(|pane| pane.id)
            .collect()
    }

    pub(super) fn ordered_panes(&self) -> impl Iterator<Item = &BrowserPane> {
        self.tab().panes.iter()
    }

    pub(super) fn pane_index(&self, id: Uuid) -> Option<usize> {
        self.tab().panes.iter().position(|pane| pane.id == id)
    }

    pub(super) fn select_pane(&mut self, index: usize) {
        for pane in &mut self.tabs[self.active_tab].panes {
            pane.browser.finish_selection_drag();
        }
        self.tabs[self.active_tab].active_pane = index;
        self.pane_target = index;
    }

    pub(super) fn pane_changes_allowed(&self) -> bool {
        #[cfg(target_os = "linux")]
        if self.open_with.is_some() {
            return false;
        }
        self.palette.is_none()
            && self.workspace_dialog.is_none()
            && self.file_name_editor.is_none()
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
        self.tab()
            .pane_layout
            .can_split(self.tab().active_pane, layout)
    }

    pub(super) fn can_open_in_split(&self) -> bool {
        self.pane_changes_allowed()
            && self
                .tab()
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
        let Some(layout) = self.tab().pane_layout.open_split_layout(self.pane_target) else {
            return;
        };
        let index =
            self.tabs[self.active_tab]
                .pane_layout
                .split_adjacent(self.pane_target, layout, true);
        self.insert_split_pane(index, Some(Location::directory(path)), None, window, cx);
    }

    pub(super) fn can_merge_vertical(&self) -> bool {
        let tab = self.tab();
        let (column, _) = tab.pane_layout.pane_column(tab.active_pane);
        tab.pane_layout.columns[column].rows == 2
    }

    pub(super) fn can_merge_horizontal(&self) -> bool {
        self.tab().pane_layout.columns.len() > 1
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
        let tab = &mut self.tabs[self.active_tab];
        let index = tab.pane_layout.split(tab.active_pane, layout, forward);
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
        let pane = BrowserPane::new(PaneNavigation::new(location), window, cx);
        let tab = &mut self.tabs[self.active_tab];
        let (column, col_start) = tab.pane_layout.pane_column(index);
        // 仅清除尺寸确实发生变化的窗格缓存：上下分栏不影响其它列的宽度。
        if tab.pane_layout.columns[column].rows == 2 {
            let col_count = tab.pane_layout.columns[column].pane_count();
            for existing in &mut tab.panes[col_start..col_start + col_count - 1] {
                existing.measured_size = None;
            }
        } else {
            for existing in &mut tab.panes {
                existing.measured_size = None;
            }
        }
        tab.panes.insert(index, pane);
        self.select_pane(index);
        self.load_directory(window, cx);
        let browser = &mut self.pane_mut().browser;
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

    pub(super) fn focus_pane(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index != self.tab().active_pane && self.pane_changes_allowed() {
            self.dismiss_inactive_search(window, cx);
            self.select_pane(index);
            window.focus(&self.focus, cx);
            self.save_workspace(cx);
        }
    }

    pub(super) fn close_current_pane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.request_close_pane(self.tab().active_pane, window, cx);
    }

    fn request_close_pane(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.pane_changes_allowed() || self.tab().panes.len() == 1 || window.has_active_prompt()
        {
            return;
        }
        let tab = self.tab();
        let target = &tab.panes[index];
        if !target.terminal.has_running_command(cx) {
            self.remove_pane(index, window, cx);
            return;
        }
        let focused = tab.focused_pane().id;
        let target_id = target.id;
        self.prompt_close_terminal(
            super::terminal_close_dialog::TerminalCloseTarget::Pane {
                index,
                focused,
                target_id,
            },
            window,
            cx,
        );
    }

    pub(super) fn remove_pane(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = &mut self.tabs[self.active_tab];
        let previous_columns = tab.pane_layout.columns.len();
        let (column, _) = tab.pane_layout.pane_column(index);
        let Some(active) = tab.pane_layout.close_pane(index, tab.active_pane) else {
            return;
        };
        let pane = tab.panes.remove(index);
        if tab.pane_layout.columns.len() == previous_columns {
            let start: usize = tab.pane_layout.columns[..column]
                .iter()
                .map(PaneColumn::pane_count)
                .sum();
            let count = tab.pane_layout.columns[column].pane_count();
            for existing in &mut tab.panes[start..start + count] {
                existing.measured_size = None;
            }
        } else {
            for existing in &mut tab.panes {
                existing.measured_size = None;
            }
        }
        self.select_pane(active);
        self.thumbnails.release_pane(pane.id);
        window.focus(&self.focus, cx);
        self.save_workspace(cx);
    }

    pub(super) fn merge_current_column(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self
            .neighbor(SplitLayout::Stacked, true)
            .or_else(|| self.neighbor(SplitLayout::Stacked, false))
        {
            self.request_close_pane(index, window, cx);
        }
    }

    pub(super) fn merge_horizontal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(index) = self
            .neighbor(SplitLayout::SideBySide, true)
            .or_else(|| self.neighbor(SplitLayout::SideBySide, false))
        {
            self.request_close_pane(index, window, cx);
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
            .tab()
            .panes
            .iter()
            .filter(|pane| pane.id != self.tab().focused_pane().id)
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
        self.tab()
            .pane_layout
            .neighbor(self.tab().active_pane, layout, forward)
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
        if self.tab().panes.len() == 1 {
            return self
                .browser_pane(size(width, height), false, window, cx)
                .into_any_element();
        }

        let ids: Vec<_> = self.ordered_panes().map(|pane| pane.id).collect();
        let columns = self.tab().pane_layout.columns.clone();
        let widths = column_extents(width, &columns);
        let column_minimum = MIN_COLUMN_WIDTH.min(width / columns.len() as f32);
        // 外层列分组仅在列数变化时重建，避免单列上下分栏重置并抖动相邻列。
        let group_id =
            SharedString::from(format!("browser-split-{}-{}", self.tab().id, columns.len()));
        let focused = Rc::new(Cell::new(None));
        let divider = split_divider(focused.clone());
        let mut area = self
            .resizable_group(h_resizable(group_id), SplitGroup::Columns, cx)
            .with_handle_appearance(divider.clone());
        let mut start = 0;
        for (index, column) in columns.into_iter().enumerate() {
            let width = widths[index];
            let minimum = MIN_ROW_HEIGHT.min(height / column.rows as f32);
            let top = (height * column.top_ratio).clamp(minimum, (height - minimum).max(minimum));
            let mut rows = self
                .resizable_group(v_resizable("browser-column"), SplitGroup::Rows(index), cx)
                .with_handle_appearance(divider.clone());
            for row in 0..column.rows {
                let height = match (column.rows, row) {
                    (1, _) => height,
                    (_, 0) => top,
                    _ => height - top,
                };
                let id = ids[start];
                let pane = self
                    .with_pane(id, |app| {
                        let active = app.is_active_split_pane();
                        app.browser_pane(size(width, height), true, window, cx)
                            .when(active, |pane| {
                                let focused = focused.clone();
                                pane.on_prepaint(move |bounds, _, _| focused.set(Some(bounds)))
                            })
                    })
                    .expect("窗格存在");
                start += 1;
                rows = rows.child(
                    resizable_panel()
                        .size(height)
                        .size_range(minimum..Pixels::MAX)
                        .child(pane),
                );
            }
            area = area.child(
                resizable_panel()
                    .size(width)
                    .size_range(column_minimum..Pixels::MAX)
                    .child(rows),
            );
        }
        let accent = pane_focus_color(cx.theme().mode);
        let top_highlight = focused.clone();
        // 分屏组填满侧栏之后剩余的空间，避免按整窗宽度重新分配窗格。
        div()
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(area)
            .child(
                canvas(
                    |_, _, _| {},
                    move |area, (), window, _| {
                        let Some(pane) = top_highlight.get() else {
                            return;
                        };
                        // 顶行窗格的上边框复用标题栏底边框位置，与左右高亮分隔线连成一体。
                        // 左侧分隔线落在当前窗格首像素，因此左边不再外扩。
                        if pane.top() <= area.top() + px(1.) {
                            let left = pane.left().max(area.left());
                            let right = (pane.right() + px(1.)).min(area.right());
                            let segment = Bounds::from_corners(
                                point(left, area.top() - px(1.)),
                                point(right, area.top()),
                            );
                            if !segment.is_empty() {
                                window.paint_quad(fill(segment, accent));
                            }
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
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
        let tab_id = self.tab().id;
        let pane_ids: Vec<_> = self.tab().panes.iter().map(|pane| pane.id).collect();
        group.on_resize(move |state, _, cx| {
            let sizes = state.read(cx).sizes().clone();
            let total: Pixels = sizes.iter().copied().sum();
            if total <= px(0.) {
                return;
            }
            let _ = owner.update(cx, |app, cx| {
                let tab = &mut app.tabs[app.active_tab];
                // 延迟到达的尺寸不能写入另一个标签或已重排的窗格。
                if tab.id != tab_id
                    || !tab
                        .panes
                        .iter()
                        .map(|pane| pane.id)
                        .eq(pane_ids.iter().copied())
                {
                    return;
                }
                match target {
                    SplitGroup::Columns => {
                        for (column, size) in tab.pane_layout.columns.iter_mut().zip(&sizes) {
                            column.width_ratio = *size / total;
                        }
                    }
                    SplitGroup::Rows(column) => {
                        tab.pane_layout.columns[column].top_ratio = sizes[0] / total;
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let pane = self.pane();
        let id = pane.id;
        let measured_size = pane.measured_size;
        let size = measured_size.filter(|_| split).unwrap_or(size);
        let owner = cx.weak_entity();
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
                        // 网格列数使用组件实际分配的尺寸。
                        let owner = owner.clone();
                        window.defer(cx, move |_, cx| {
                            let _ = owner.update(cx, |app, cx| {
                                if let Some(index) = app.pane_index(id) {
                                    app.tabs[app.active_tab].panes[index].measured_size =
                                        Some(bounds.size);
                                    cx.notify();
                                }
                            });
                        });
                    })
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
                                && index != app.tab().active_pane
                            {
                                if app.pane_changes_allowed() {
                                    app.focus_pane(index, window, cx);
                                } else {
                                    cx.stop_propagation();
                                }
                            }
                        },
                    ))
            })
            .when(!split, Styled::flex_1)
            .on_drag_move::<TerminalResize>(cx.listener(move |app, event, window, cx| {
                if app.pane().id == id {
                    app.resize_embedded_terminal(event, window, cx);
                }
            }))
            .child(self.file_area(size.width, window, cx))
            .children(self.embedded_terminal_panel(size.height))
    }
}

// 只改分隔线的绘制，保留组件原有的拖动热区。所有窗格预绘制完成后再读取焦点范围。
fn split_divider(focused: Rc<Cell<Option<Bounds<Pixels>>>>) -> ResizeHandleRenderer {
    let standard = resize_handle_appearance();
    Rc::new(move |handle, window, cx| {
        let vertical = handle.axis() == Axis::Horizontal;
        let focused = focused.clone();
        let accent = pane_focus_color(cx.theme().mode);
        Some(
            div()
                .relative()
                .flex_none()
                .when(vertical, |line| line.w(px(1.)).h_full())
                .when(!vertical, |line| line.h(px(1.)).w_full())
                .children(standard(handle, window, cx))
                .child(
                    canvas(
                        |_, _, _| {},
                        move |line, (), window, _| {
                            if let Some(pane) = focused.get() {
                                // 分隔线位于右侧或下侧窗格的首像素，仅沿分隔线法线方向扩展 1px，
                                // 避免在十字/T 字交界处向相邻窗格突出。
                                let region = if vertical {
                                    Bounds::from_corners(
                                        point(pane.left(), pane.top()),
                                        point(pane.right() + px(1.), pane.bottom()),
                                    )
                                } else {
                                    Bounds::from_corners(
                                        point(pane.left(), pane.top()),
                                        point(pane.right(), pane.bottom() + px(1.)),
                                    )
                                };
                                let segment = line.intersect(&region);
                                if !segment.is_empty() {
                                    window.paint_quad(fill(segment, accent));
                                }
                            }
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
                .into_any_element(),
        )
    })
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
    use super::pane_extents;
    use gpui_kit::px;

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
