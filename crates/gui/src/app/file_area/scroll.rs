use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::base::ScrollbarHandle;
use gpui_kit::{
    Bounds, Context, Focusable, ListOffset, ListState, Pixels, Point, ScrollEvent, Size,
    WeakEntity, Window, point, px, size,
};
use settings::config::view::ViewMode;
use uuid::Uuid;

use super::{App, FileLayout, GRID_MARGIN};
use crate::app::panes::clamp_zoom_step;

const ZOOM_SCROLL_STEP: Pixels = px(48.);
const ZOOM_SCROLL_INTERVAL: Duration = Duration::from_millis(100);

const WHEEL_LINE_HEIGHT: Pixels = px(20.);
const WHEEL_RESPONSE: f32 = 14.;
const WHEEL_REST_DISTANCE: Pixels = px(0.35);

#[derive(Clone, Copy)]
pub(in crate::app) struct WheelScroll {
    scope: WheelScrollScope,
    sequence: Instant,
    last_update: Instant,
    position: Pixels,
    target: Pixels,
    velocity: f32,
}

impl WheelScroll {
    fn advance(&mut self, now: Instant, limit: Pixels) -> bool {
        let dt = now
            .saturating_duration_since(self.last_update)
            .as_secs_f32()
            .min(0.1);
        self.last_update = now;
        self.target = self.target.clamp(Pixels::ZERO, limit);
        // 临界阻尼的闭式解按真实时间推进，连续拨轮只改变目标，保留当前速度。
        let displacement = (self.position - self.target).as_f32();
        let slope = self.velocity + WHEEL_RESPONSE * displacement;
        let decay = (-WHEEL_RESPONSE * dt).exp();
        let position = self.target + px((displacement + slope * dt) * decay);
        self.position = position.clamp(Pixels::ZERO, limit);
        self.velocity = if position == self.position {
            (self.velocity - WHEEL_RESPONSE * slope * dt) * decay
        } else {
            0.
        };
        let at_rest = (self.position - self.target).abs() <= WHEEL_REST_DISTANCE
            && self.velocity.abs() <= WHEEL_RESPONSE * WHEEL_REST_DISTANCE.as_f32();
        if at_rest {
            self.position = self.target;
            self.velocity = 0.;
        }
        at_rest
    }

    fn push(&mut self, delta: Pixels, now: Instant, limit: Pixels) {
        self.advance(now, limit);
        let remaining = (self.target - self.position).as_f32();
        let base = if remaining * delta.as_f32() > 0. {
            self.target
        } else {
            self.position
        };
        self.target = (base + delta).clamp(Pixels::ZERO, limit);
    }
}

#[derive(Clone, Copy, PartialEq)]
struct WheelScrollScope {
    pane_id: Uuid,
    tab_id: Uuid,
    revision: u64,
    zoom: i8,
    mode: ViewMode,
    layout: FileLayout,
    row_height: Pixels,
}

impl WheelScrollScope {
    fn next_frame(self, sequence: Instant, owner: &WeakEntity<App>, window: &Window) {
        let owner = owner.clone();
        window.on_next_frame(move |window, cx| {
            let _ = owner.update(cx, |app, cx| {
                app.with_pane(self.pane_id, |app| {
                    self.advance(sequence, app, &owner, window, cx)
                });
            });
        });
    }

    fn advance(
        self,
        sequence: Instant,
        app: &mut App,
        owner: &WeakEntity<App>,
        window: &Window,
        cx: &mut Context<App>,
    ) {
        let pane = &mut app.panes[app.pane_target];
        let tab_id = pane.active_tab_id();
        let browser = &mut pane.browser;
        let Some(motion) = browser
            .wheel_scroll
            .as_mut()
            .filter(|motion| motion.sequence == sequence && motion.scope == self)
        else {
            return;
        };
        if tab_id != self.tab_id
            || browser.snapshot_revision != self.revision
            || pane.zoom_step != self.zoom
            || pane.view_mode != self.mode
        {
            browser.wheel_scroll = None;
            return;
        }
        let (moved, done) = if self.mode == ViewMode::Grid {
            let list = &browser.grid_scroll;
            let limit = grid_max_scroll(list, self.row_height);
            let done = motion.advance(Instant::now(), limit);
            let distance =
                wheel_paint_position(motion.position, done, limit, window.scale_factor());
            let moved = distance != grid_scroll_distance(list, self.row_height);
            if moved {
                scroll_grid_to(list, self.row_height, distance);
            }
            (moved, done)
        } else {
            let scroll = &browser.scroll.0.borrow().base_handle;
            let limit = scroll.max_offset().y;
            let done = motion.advance(Instant::now(), limit);
            let distance =
                wheel_paint_position(motion.position, done, limit, window.scale_factor());
            let previous = scroll.offset();
            let moved = -distance != previous.y;
            if moved {
                scroll.set_offset(point(previous.x, -distance));
            }
            (moved, done)
        };
        if done {
            browser.wheel_scroll = None;
        } else {
            self.next_frame(sequence, owner, window);
        }
        if !(moved || done && self.mode == ViewMode::Grid) {
            return;
        }
        if let (ViewMode::List, Some(table)) = (self.mode, &pane.file_table) {
            table.update(cx, |_, cx| cx.notify());
        } else {
            if self.mode == ViewMode::Grid {
                app.schedule_grid_viewport(self.layout, self.row_height, window.scale_factor(), cx);
            }
            cx.notify();
        }
    }
}

fn wheel_paint_position(position: Pixels, done: bool, limit: Pixels, scale: f32) -> Pixels {
    if done {
        position
    } else {
        // 不为不足一个设备像素的位移重绘，保留物理状态中的小数。
        px((position.as_f32() * scale).round() / scale).min(limit)
    }
}

fn grid_scroll_distance(list: &ListState, row_height: Pixels) -> Pixels {
    let top = list.logical_scroll_top();
    row_height * top.item_ix + top.offset_in_item
}

fn grid_max_scroll(list: &ListState, row_height: Pixels) -> Pixels {
    (row_height * list.item_count() + GRID_MARGIN * 2. - list.viewport_bounds().size.height)
        .max(Pixels::ZERO)
}

fn scroll_grid_to(list: &ListState, row_height: Pixels, distance: Pixels) {
    // 用固定行高换算逻辑行，避免依赖列表的内部测量状态。
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let row = (distance / row_height).floor() as usize;
    list.scroll_to(ListOffset {
        item_ix: row,
        offset_in_item: distance - row_height * row,
    });
}

#[derive(Clone)]
pub(super) struct ObservedGridScrollbar {
    pub(super) list: ListState,
    pub(super) row_height: Pixels,
    pub(super) rows: usize,
    pub(super) changed: Rc<dyn Fn()>,
}

impl ObservedGridScrollbar {
    fn max_offset(&self) -> Pixels {
        (self.content_size().height - self.viewport_bounds().size.height).max(Pixels::ZERO)
    }
}

impl ScrollbarHandle for ObservedGridScrollbar {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.list.viewport_bounds()
    }

    fn offset(&self) -> Point<Pixels> {
        point(
            Pixels::ZERO,
            -grid_scroll_distance(&self.list, self.row_height).min(self.max_offset()),
        )
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        let distance = (-offset.y).clamp(Pixels::ZERO, self.max_offset());
        scroll_grid_to(&self.list, self.row_height, distance);
        (self.changed)();
    }

    fn content_size(&self) -> Size<Pixels> {
        size(Pixels::ZERO, self.row_height * self.rows + GRID_MARGIN * 2.)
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

impl App {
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

    fn scroll_file_zoom(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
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

    pub(super) fn handle_file_wheel_scroll(
        &mut self,
        event: &ScrollEvent,
        layout: FileLayout,
        row_height: Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if event.control || event.delta.precise() || cx.reduce_motion() {
            self.panes[self.pane_target].browser.wheel_scroll = None;
            if event.control {
                self.scroll_file_zoom(event, cx);
            }
            return;
        }

        let delta = -event.delta.pixel_delta(WHEEL_LINE_HEIGHT).y;
        if delta == Pixels::ZERO || !delta.as_f32().is_finite() {
            return;
        }
        let pane = &mut self.panes[self.pane_target];
        let scope = WheelScrollScope {
            pane_id: pane.id,
            tab_id: pane.active_tab_id(),
            revision: pane.browser.snapshot_revision,
            zoom: pane.zoom_step,
            mode: pane.view_mode,
            layout,
            row_height,
        };
        let browser = &mut pane.browser;
        let (bounds, offset, limit) = if pane.view_mode == ViewMode::Grid {
            (
                browser.grid_scroll.viewport_bounds(),
                grid_scroll_distance(&browser.grid_scroll, row_height),
                grid_max_scroll(&browser.grid_scroll, row_height),
            )
        } else {
            let scroll = &browser.scroll.0.borrow().base_handle;
            (scroll.bounds(), -scroll.offset().y, scroll.max_offset().y)
        };
        if !bounds.contains(&event.position) {
            return;
        }
        cx.stop_propagation();
        let now = Instant::now();
        let previous = browser.wheel_scroll.filter(|motion| motion.scope == scope);
        let mut motion = previous.unwrap_or(WheelScroll {
            scope,
            sequence: now,
            last_update: now,
            position: offset.clamp(Pixels::ZERO, limit),
            target: offset.clamp(Pixels::ZERO, limit),
            velocity: 0.,
        });
        motion.push(delta, now, limit);
        if previous.is_none() && motion.target == motion.position {
            return;
        }
        browser.wheel_scroll = Some(motion);
        if previous.is_none() {
            scope.next_frame(motion.sequence, &cx.weak_entity(), window);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Duration, FileLayout, Instant, ViewMode, px, wheel_zoom_steps};

    #[test]
    fn wheel_scroll_preserves_velocity_and_settles_at_the_target() {
        let start = Instant::now();
        let mut motion = super::WheelScroll {
            scope: super::WheelScrollScope {
                pane_id: uuid::Uuid::nil(),
                tab_id: uuid::Uuid::nil(),
                revision: 0,
                zoom: 0,
                mode: ViewMode::List,
                layout: FileLayout::new(ViewMode::List, 0, px(800.)),
                row_height: px(24.),
            },
            sequence: start,
            last_update: start,
            position: px(10.),
            target: px(10.),
            velocity: 0.,
        };
        let limit = px(200.);
        motion.push(px(60.), start, limit);
        let next_frame = start + Duration::from_millis(32);
        assert!(!motion.advance(next_frame, limit));
        assert!(motion.position > px(10.) && motion.position < px(70.));
        let velocity = motion.velocity;
        motion.push(px(60.), next_frame, limit);
        assert_eq!(motion.target, px(130.));
        assert!((motion.velocity - velocity).abs() < f32::EPSILON);

        let mut direct = motion;
        direct.advance(start + Duration::from_millis(96), limit);
        motion.advance(start + Duration::from_millis(64), limit);
        motion.advance(start + Duration::from_millis(96), limit);
        assert!((motion.position - direct.position).abs() < px(0.001));

        motion.push(px(-500.), start + Duration::from_millis(96), limit);
        assert_eq!(motion.target, px(0.));
        assert!(motion.velocity > 0.);
        for frame in 7..60 {
            motion.advance(start + Duration::from_millis(frame * 16), limit);
        }
        assert_eq!(motion.position, px(0.));
        assert!(motion.velocity.abs() < f32::EPSILON);
    }

    #[test]
    fn scrollbar_offset_reports_a_viewport_change_without_rendering_rows() {
        use gpui_kit::base::ScrollbarHandle as _;

        let updates = std::rc::Rc::new(std::cell::Cell::new(0));
        let observed = updates.clone();
        let scrollbar = super::ObservedGridScrollbar {
            list: gpui_kit::ListState::new(10, gpui_kit::ListAlignment::Top, px(0.)),
            row_height: px(80.),
            rows: 10,
            changed: std::rc::Rc::new(move || observed.set(observed.get() + 1)),
        };
        let initial_height = scrollbar.content_size().height;
        assert_eq!(initial_height, px(836.));
        scrollbar.set_offset(gpui_kit::point(px(0.), px(-80.)));
        assert_eq!(updates.get(), 1);
        assert_eq!(scrollbar.list.logical_scroll_top().item_ix, 1);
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
