use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::base::ScrollbarHandle;
use gpui_kit::{
    Bounds, Context, Focusable, ListState, Pixels, Point, ScrollEvent, Size, Window, px, size,
};
use settings::config::view::ViewMode;

use super::{App, FileLayout};
use crate::app::panes::clamp_zoom_step;

const ZOOM_SCROLL_STEP: Pixels = px(48.);
const ZOOM_SCROLL_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Clone)]
pub(super) struct ObservedGridScrollbar {
    pub(super) list: ListState,
    pub(super) row_height: Pixels,
    pub(super) margin: Pixels,
    pub(super) rows: usize,
    pub(super) changed: Rc<dyn Fn()>,
}

impl ScrollbarHandle for ObservedGridScrollbar {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.list.viewport_bounds()
    }

    fn offset(&self) -> Point<Pixels> {
        let max_offset =
            (self.content_size().height - self.viewport_bounds().size.height).max(Pixels::ZERO);
        let offset = self
            .list
            .scroll_px_offset_for_scrollbar()
            .y
            .max(-max_offset);
        gpui_kit::point(Pixels::ZERO, offset)
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        self.list.set_offset_from_scrollbar(offset);
        (self.changed)();
    }

    fn content_size(&self) -> Size<Pixels> {
        size(Pixels::ZERO, self.row_height * self.rows + self.margin * 2.)
    }

    fn start_drag(&self) {
        self.list.start_drag();
    }

    fn end_drag(&self) {
        self.list.end_drag();
        (self.changed)();
    }
}

fn wheel_zoom_steps(scroll: &mut Option<(Instant, f32)>, now: Instant, delta: f32) -> i8 {
    let (started, remainder) = scroll
        .filter(|(start, amount)| {
            now.duration_since(*start) < ZOOM_SCROLL_INTERVAL && amount.signum() == delta.signum()
        })
        .unwrap_or((now, 0.));
    // 平台可能把一格滚轮上报为多行，每个事件最多缩放一档。
    let remainder = remainder + delta.clamp(-1., 1.);
    // 单次滚动增量及累积余量均有界，只取其中的整档。
    #[allow(clippy::cast_possible_truncation)]
    let steps = remainder.trunc() as i8;
    *scroll = (steps == 0).then_some((started, remainder));
    steps
}

fn drag_offset(current: Pixels, delta: Pixels, max: Pixels) -> Option<Pixels> {
    let next = (current - delta).clamp(-max, Pixels::ZERO);
    (next != current).then_some(next)
}

impl App {
    pub(in crate::app) fn scroll_dragged_files(
        &mut self,
        layout: FileLayout,
        speed: Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let pane = &mut self.panes[self.pane_target];
        let browser = &pane.browser;
        if browser.visible.is_empty() || layout.grid != (pane.view_mode == ViewMode::Grid) {
            return;
        }
        let now = Instant::now();
        let seconds = pane
            .last_drag_scroll
            .replace(now)
            .map(|time| now.duration_since(time).as_secs_f32())
            .filter(|dt| *dt < 0.1)
            .unwrap_or(1. / 60.);
        let delta = speed * seconds;
        if layout.grid {
            let scroll = &browser.grid_scroll;
            let offset = scroll.scroll_px_offset_for_scrollbar();
            let max = (layout.content_height(browser.visible.len())
                - scroll.viewport_bounds().size.height)
                .max(Pixels::ZERO);
            let Some(y) = drag_offset(offset.y, delta, max) else {
                return;
            };
            scroll.set_offset_from_scrollbar(Point::new(offset.x, y));
            self.schedule_grid_viewport(layout, window.scale_factor(), cx);
        } else {
            let scroll = &browser.scroll.0.borrow().base_handle;
            let offset = scroll.offset();
            let Some(y) = drag_offset(offset.y, delta, scroll.max_offset().y) else {
                return;
            };
            scroll.set_offset(Point::new(offset.x, y));
        }
        cx.notify();
    }

    pub(in crate::app) fn file_zoom_shortcut(
        &mut self,
        steps: i8,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.pane();
        let list_focused = pane.view_mode == ViewMode::List
            && pane
                .file_table
                .as_ref()
                .is_some_and(|table| table.read(cx).focus_handle(cx).contains_focused(window, cx));
        if (self.focus.is_focused(window) || list_focused) && self.pane_changes_allowed() {
            cx.stop_propagation();
            self.zoom_file_view(steps, cx);
        }
    }

    /// 键盘切换网格/列表视图的分发入口（Alt+1/2 之类，由键绑定触发）。
    ///
    /// 焦点在输入框或对话框打开时不拦截也不切换，避免抢走输入框的按键。
    pub(in crate::app) fn view_mode_shortcut(
        &mut self,
        mode: ViewMode,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.pane();
        let list_focused = pane.view_mode == ViewMode::List
            && pane
                .file_table
                .as_ref()
                .is_some_and(|table| table.read(cx).focus_handle(cx).contains_focused(window, cx));
        if (self.focus.is_focused(window) || list_focused) && self.pane_changes_allowed() {
            cx.stop_propagation();
            self.set_view_mode(mode, cx);
        }
    }

    fn zoom_file_view(&mut self, steps: i8, cx: &mut Context<Self>) {
        let pane = &mut self.panes[self.pane_target];
        let step = clamp_zoom_step(pane.view_mode, pane.zoom_step.saturating_add(steps));
        if pane.zoom_step != step {
            if pane.view_mode == ViewMode::List {
                pane.browser.preserve_scroll_anchor();
            }
            pane.zoom_step = step;
            self.save_workspace(cx);
        }
    }

    pub(super) fn scroll_file_zoom(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        if !self.pane_changes_allowed() {
            return;
        }
        let delta = event.delta.pixel_delta(ZOOM_SCROLL_STEP).y / ZOOM_SCROLL_STEP;
        if delta == 0. || !delta.is_finite() {
            return;
        }
        cx.stop_propagation();
        let scroll = &mut self.panes[self.pane_target].zoom_scroll;
        let steps = wheel_zoom_steps(scroll, Instant::now(), delta);
        if steps != 0 {
            self.zoom_file_view(steps, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Duration, Instant, px, wheel_zoom_steps};

    #[test]
    fn drag_scroll_clamps_to_bounds_and_stops_when_full() {
        use super::drag_offset;
        assert_eq!(drag_offset(px(-4.), px(-9.), px(100.)), Some(px(0.)));
        assert_eq!(drag_offset(px(-96.), px(9.), px(100.)), Some(px(-100.)));
        assert_eq!(drag_offset(px(-100.), px(9.), px(100.)), None);
        assert_eq!(drag_offset(px(0.), px(9.), px(0.)), None);
    }

    #[test]
    fn scrollbar_offset_reports_a_viewport_change_without_rendering_rows() {
        use gpui_kit::base::ScrollbarHandle as _;

        let updates = std::rc::Rc::new(std::cell::Cell::new(0));
        let observed = updates.clone();
        let scrollbar = super::ObservedGridScrollbar {
            list: gpui_kit::ListState::new(10, gpui_kit::ListAlignment::Top, px(0.)),
            row_height: px(80.),
            margin: px(18.),
            rows: 10,
            changed: std::rc::Rc::new(move || observed.set(observed.get() + 1)),
        };
        let initial_height = scrollbar.content_size().height;
        assert_eq!(initial_height, px(836.));
        scrollbar.set_offset(gpui_kit::point(px(0.), px(-80.)));
        assert_eq!(updates.get(), 1);
        assert_eq!(scrollbar.content_size().height, initial_height);
        scrollbar.end_drag();
        assert_eq!(updates.get(), 2);
    }

    #[test]
    fn wheel_zoom_accumulates_only_recent_movement_in_one_direction() {
        let start = Instant::now();
        let mut scroll = None;
        assert_eq!(wheel_zoom_steps(&mut scroll, start, 3.), 1);
        assert_eq!(wheel_zoom_steps(&mut scroll, start, 0.75), 0);
        assert_eq!(wheel_zoom_steps(&mut scroll, start, -0.25), 0);
        assert_eq!(wheel_zoom_steps(&mut scroll, start, -0.75), -1);
        assert_eq!(wheel_zoom_steps(&mut scroll, start, 0.75), 0);

        let later = start + Duration::from_millis(100);
        assert_eq!(wheel_zoom_steps(&mut scroll, later, 0.25), 0);
        assert_eq!(wheel_zoom_steps(&mut scroll, later, 0.75), 1);
    }
}
