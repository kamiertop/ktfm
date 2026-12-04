use std::cell::Cell;
use std::collections::HashMap;
use std::collections::hash_map::Entry as CellEntry;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use daemon::files::TransferMode;
use daemon::job::JobKind;
use gpui_kit::assets::IconName;

use gpui_kit::base::{
    Disableable as _, ElementExt, Scrollbar, ScrollbarHandle, ScrollbarMode, Selectable as _,
};
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::ContextMenuExt;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, BorderStyle, Bounds, ClickEvent, ClipboardItem, DispatchPhase, Entity, Focusable,
    HitboxBehavior, ListOffset, ListState, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ObjectFit, Pixels, Point, Render, RenderImage, Role, ScrollEvent, ScrollStrategy,
    SharedString, Size, StyleRefinement, UniformListScrollHandle, WeakEntity, Window, canvas, div,
    img, list, point, px, quad, size,
};
use settings::command::AppCommand;
use settings::config::terminal::TerminalMode;
use settings::config::view::ViewMode;
use uuid::Uuid;
use vfs::{Entry, EntryKind, EntryOrigin};

use super::App;
use super::bookmarks::BookmarkDrag;
use super::browser::{DirectoryState, FilterPhase, SelectedSize};
use super::file_icon::file_icon;
use super::file_operations::{FileAction, FileClipboard, clipboard_marker};
use super::file_table::{HEADER_HEIGHT, RIGHT_CLICK_WIDTH, SCROLLBAR_WIDTH, file_columns_controls};
use super::menu::file_menu_trigger;
use super::panes::{clamp_zoom_step, zoom_icon_size};
use super::preferences::ActivePreferences;
use super::thumbnails::{FAILED_RETRY, ThumbnailKey, ThumbnailPriority, Thumbnails};
use super::workspace::WorkspaceWriter;
use crate::components::{icon_button, truncated_text, with_anchored_tooltip};
use crate::model::entry_appearance;
use crate::style::file_selection_color;
use sys::desktop_thumbnail::DesktopThumbnailSize;

// 网格列宽按窗格宽度计算，背景点击使用卡片之间的空隙。
const GRID_MARGIN: Pixels = px(18.);
// 网格之间的距离
const GRID_GAP: Pixels = px(18.);
const GRID_ICON_SIDE_SPACE: Pixels = px(18.);
const GRID_CARD_PADDING: Pixels = px(6.);
const GRID_CARD_RADIUS: Pixels = px(12.);
const GRID_LABEL_GAP: Pixels = px(6.);
pub(super) const PENDING_CUT_OPACITY: f32 = 0.5;
const ZOOM_SCROLL_STEP: Pixels = px(48.);
const ZOOM_SCROLL_INTERVAL: Duration = Duration::from_millis(100);

fn grid_row_height(icon_size: Pixels, show_source: bool) -> Pixels {
    let source = if show_source { px(14.) } else { Pixels::ZERO };
    icon_size + GRID_CARD_PADDING * 2. + GRID_LABEL_GAP + px(54.) + source + GRID_GAP
}

/// 视口前后的预取条目上限，避免一口气加载整个目录。
const GRID_PREFETCH_LIMIT: usize = 96;

#[derive(Debug, PartialEq, Eq)]
struct GridThumbnailRanges {
    visible: Range<usize>,
    nearby: Range<usize>,
}

fn grid_thumbnail_ranges(
    top: ListOffset,
    height: Pixels,
    row_height: Pixels,
    columns: usize,
    count: usize,
) -> GridThumbnailRanges {
    let end = height + top.offset_in_item;
    let mut rows = 1;
    let mut measured = row_height;
    while measured < end && (top.item_ix + rows) * columns < count {
        rows += 1;
        measured += row_height;
    }
    let start = (top.item_ix * columns).min(count);
    let end = ((top.item_ix + rows) * columns).min(count);
    let ahead = ((end - start) * 2).clamp(columns, GRID_PREFETCH_LIMIT.max(columns));
    let behind = (ahead / 3).max(columns);
    GridThumbnailRanges {
        visible: start..end,
        nearby: start.saturating_sub(behind)..(end + ahead).min(count),
    }
}

const WHEEL_LINE_HEIGHT: Pixels = px(20.);
const WHEEL_RESPONSE: f32 = 14.;
const WHEEL_REST_DISTANCE: Pixels = px(0.35);

#[derive(Clone, Copy)]
pub(super) struct WheelScroll {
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
struct ObservedGridScrollbar {
    list: ListState,
    row_height: Pixels,
    rows: usize,
    changed: Rc<dyn Fn()>,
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

struct GridThumbnailViewport {
    visible: Range<usize>,
    nearby: Range<usize>,
    preference_revision: u64,
    updated: Instant,
}

#[derive(Default)]
pub(super) struct GridBindings {
    layout: Option<(u64, Pixels, bool)>,
    cells: HashMap<PathBuf, GridCell>,
    resolution: u16,
    viewport: Option<GridThumbnailViewport>,
    // 合并同一轮布局和滚动通知发起的视口更新。
    viewport_pending: bool,
    resident_revision: Option<(u64, u16)>,
}

impl GridBindings {
    pub(super) fn carry_revision(&mut self, previous: u64, next: u64) {
        self.viewport_pending = false;
        if let Some((revision, _, _)) = &mut self.layout
            && *revision == previous
        {
            *revision = next;
        }
    }

    fn prepare(&mut self, revision: u64, icon_size: Pixels, show_source: bool, resolution: u16) {
        let next = (revision, icon_size, show_source);
        if self.layout == Some(next) && self.resolution == resolution {
            return;
        }
        // 路径对应的预览跨排序和文件变更保留，版本只使视口订阅失效。
        if self.resolution != resolution
            || self
                .layout
                .is_some_and(|(_, _, source)| source != show_source)
        {
            self.cells.clear();
        }
        self.viewport = None;
        self.layout = Some(next);
        self.resolution = resolution;
    }

    fn bind(
        &mut self,
        position: usize,
        file: &Entry,
        thumbnails: &mut Thumbnails,
        cx: &mut Context<App>,
    ) -> &GridCell {
        let (_, icon_size, show_source) = self.layout.expect("网格已设置绑定参数");
        if self.cells.get(&file.path).is_some_and(|cell| {
            cell.kind == file.kind
                && cell.key.as_ref().map_or_else(
                    || !cell.previewable || file.modified.is_none() || file.size.is_none(),
                    |key| key.matches_entry(file),
                )
        }) {
            let cell = self.cells.get_mut(&file.path).expect("已找到文件卡片");
            cell.position = position;
            if cell.icon_size != icon_size {
                cell.icon_size = icon_size;
                cell.preview.update(cx, |preview, cx| {
                    preview.icon_size = icon_size;
                    cx.notify();
                });
            }
            return cell;
        }
        let (icon, _, previewable) =
            entry_appearance(file.kind, file.display_path().unwrap_or(&file.path));
        let key = previewable
            .then(|| ThumbnailKey::new(file))
            .flatten()
            .map(|key| key.at_resolution(self.resolution));
        // 绑定时就带上内存缓存里的缩略图，首帧直接显示封面；留到 `on_prepaint` 再命中缓存的话，
        // 绘制期间的通知不会安排新帧，封面要等下一次无关重绘才出现。
        let image = key
            .as_ref()
            .map_or_else(Weak::new, |key| thumbnails.cached_image(key));
        let preview = cx.new(|_| GridPreview {
            fallback: icon,
            path: file.path.clone(),
            kind: file.kind,
            icon_size,
            image,
            availability: if key.is_some() {
                PreviewAvailability::Loading
            } else {
                PreviewAvailability::Unavailable
            },
        });
        if let Some(key) = key.as_ref() {
            thumbnails.track_preview(key, &preview);
        }
        let owner = cx.weak_entity();
        let card = cx.new(|_| GridCard {
            owner,
            state: None,
            preview: preview.clone(),
        });
        let cell = GridCell {
            card,
            name: file.name.to_string_lossy().into_owned().into(),
            source: show_source
                .then(|| entry_source(file))
                .flatten()
                .map(Into::into),
            preview,
            key,
            icon_size,
            kind: file.kind,
            previewable,
            position,
        };
        match self.cells.entry(file.path.clone()) {
            CellEntry::Occupied(mut entry) => {
                entry.insert(cell);
                entry.into_mut()
            }
            CellEntry::Vacant(entry) => entry.insert(cell),
        }
    }
}

struct GridCell {
    card: Entity<GridCard>,
    kind: EntryKind,
    previewable: bool,
    position: usize,
    name: SharedString,
    source: Option<SharedString>,
    preview: Entity<GridPreview>,
    key: Option<ThumbnailKey>,
    icon_size: Pixels,
}

pub(super) struct GridPreview {
    fallback: IconName,
    path: PathBuf,
    kind: EntryKind,
    icon_size: Pixels,
    image: Weak<RenderImage>,
    availability: PreviewAvailability,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PreviewAvailability {
    Loading,
    Unavailable,
}

impl GridPreview {
    pub(super) fn show_thumbnail(
        entity: &Entity<Self>,
        image: &Arc<RenderImage>,
        cx: &mut Context<App>,
    ) {
        entity.update(cx, |preview, cx| {
            let image = Arc::downgrade(image);
            if !preview.image.ptr_eq(&image) {
                preview.image = image;
                cx.notify();
            }
        });
    }

    pub(super) fn set_availability(
        entity: &Entity<Self>,
        availability: PreviewAvailability,
        cx: &mut Context<App>,
    ) {
        entity.update(cx, |preview, cx| {
            if preview.availability != availability || preview.image.upgrade().is_some() {
                preview.image = Weak::new();
                preview.availability = availability;
                cx.notify();
            }
        });
    }
}

impl Render for GridPreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(image) = self.image.upgrade() {
            // `img` 会把图片固有宽高比写进 aspect_ratio；本视图经 `cached` 嵌入后作为根节点布局，
            // Taffy 会按该比例把竖图撑到 icon_size 之外，盖住下方的文件名。
            // 元素框固定为 1:1，等比缩放交给 Contain 在框内完成；尺寸跟随 `cached` 给定的边界。
            img(image)
                .size_full()
                .aspect_square()
                .object_fit(ObjectFit::Contain)
                .into_any_element()
        } else if self.availability == PreviewAvailability::Unavailable {
            div()
                .size_full()
                .child(file_icon(
                    self.kind,
                    &self.path,
                    self.fallback,
                    self.icon_size,
                    window,
                    cx,
                ))
                .into_any_element()
        } else {
            // 冷缓存解码期间保持稳定的底色，避免先闪过一个文件类型图标。
            div()
                .size_full()
                .rounded(px(6.))
                .bg(cx.theme().muted)
                .into_any_element()
        }
    }
}

pub(super) fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    // KiB 以上只显示一位小数，允许浮点近似。
    #[allow(clippy::cast_precision_loss)]
    let mut value = bytes as f64 / 1024.;
    let mut unit = "KiB";
    for next_unit in ["MiB", "GiB", "TiB", "PiB", "EiB"] {
        if value < 1024. {
            break;
        }
        value /= 1024.;
        unit = next_unit;
    }
    format!("{value:.1} {unit}")
}

pub(super) fn entry_source(entry: &Entry) -> Option<String> {
    if matches!(
        entry.origin,
        EntryOrigin::Trash {
            original_path: None,
            ..
        }
    ) {
        return Some("原位置未知".to_owned());
    }
    let parent = entry.display_path()?.parent()?;
    Some(parent.to_string_lossy().into_owned())
}

#[derive(Clone, Copy, PartialEq)]
struct FileLayout {
    grid: bool,
    icon_size: Pixels,
    tile_width: Pixels,
    slot_width: Pixels,
    columns: usize,
}

impl FileLayout {
    fn new(mode: ViewMode, step: i8, width: Pixels) -> Self {
        let grid = mode == ViewMode::Grid;
        let mut icon_size = zoom_icon_size(mode, step);
        if !grid {
            return Self {
                grid,
                icon_size,
                tile_width: px(0.),
                slot_width: px(0.),
                columns: 1,
            };
        }
        let content_width = (width - GRID_MARGIN * 2.).max(px(1.));
        let tile_width =
            (icon_size + (GRID_ICON_SIDE_SPACE + GRID_CARD_PADDING) * 2.).min(content_width);
        // 按能放下的整列数布局，至少保留一列。
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let columns = ((content_width + GRID_GAP) / (tile_width + GRID_GAP))
            .floor()
            .max(1.) as usize;
        icon_size = icon_size.min((tile_width - GRID_CARD_PADDING * 2.).max(px(1.)));
        // 列数受视口宽度限制，在像素布局中可精确表示。
        #[allow(clippy::cast_precision_loss)]
        let slot_width = (content_width - GRID_GAP * (columns - 1)) / columns as f32;
        Self {
            grid,
            icon_size,
            tile_width,
            slot_width,
            columns,
        }
    }

    fn row_height(self) -> Pixels {
        self.icon_size + px(24.)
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

fn next_view_mode(mode: ViewMode) -> (ViewMode, IconName, &'static str) {
    match mode {
        ViewMode::List => (ViewMode::Grid, IconName::Rows3, "切换到网格视图"),
        ViewMode::Grid => (ViewMode::List, IconName::LayoutGrid, "切换到列表视图"),
    }
}

fn hidden_files_control(show_hidden: bool) -> (IconName, &'static str) {
    if show_hidden {
        (IconName::Eye, "隐藏隐藏文件")
    } else {
        (IconName::EyeOff, "显示隐藏文件")
    }
}

impl App {
    pub(super) fn file_zoom_shortcut(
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
    pub(super) fn view_mode_shortcut(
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

    fn handle_file_wheel_scroll(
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

    pub(super) fn file_area(
        &mut self,
        width: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.refresh_selected_size(cx);
        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, theme.border);
        let pane = &self.panes[self.pane_target];
        let pane_id = pane.id;
        let browser = &pane.browser;
        let count = browser.visible.len();
        let layout = FileLayout::new(pane.view_mode, pane.zoom_step, width);
        let selected = browser.selection_len();
        let selection_details = browser.single_selected_entry().map(|entry| {
            let size = match browser.selected_size() {
                Some(SelectedSize::Ready(bytes)) => format_size(*bytes),
                Some(SelectedSize::Loading) => "正在计算大小…".to_owned(),
                _ => "大小未知".to_owned(),
            };
            (size, entry.name.clone())
        });

        let filtering_search = browser.filtering == FilterPhase::Search;
        let recursive_search = self.recursive_search();
        let search_label = if recursive_search {
            "正在搜索…"
        } else {
            "正在筛选…"
        };
        let (message, status) = match &self.panes[self.pane_target].browser.state {
            DirectoryState::Unavailable => (Some("无法定位主文件夹".to_owned()), String::new()),
            DirectoryState::Loading { show_message } => (
                show_message.then(|| {
                    if self.in_trash() {
                        "正在读取回收站…"
                    } else {
                        "正在读取目录…"
                    }
                    .to_owned()
                }),
                String::new(),
            ),
            DirectoryState::Failed(error) => {
                let message = if recursive_search {
                    "无法搜索目录"
                } else if self.in_trash() {
                    "无法读取回收站"
                } else {
                    "无法读取目录"
                };
                (Some(format!("{message}：{error}")), String::new())
            }
            DirectoryState::Ready(snapshot) => {
                let directory = &snapshot.directory;
                let message = if browser.search_error().is_some() {
                    Some("正则表达式无效")
                } else if filtering_search && count == 0 {
                    Some(search_label)
                } else if self.at_trash_root()
                    && directory.entries.is_empty()
                    && directory.read_errors == 0
                {
                    Some("回收站是空的")
                } else if count == 0 && self.panes[self.pane_target].browser.query.is_empty() {
                    Some("没有可显示的项目")
                } else if count == 0 {
                    Some("没有匹配的项目")
                } else {
                    None
                };
                let mut status = if recursive_search {
                    format!("{count} 个结果")
                } else {
                    format!("{count} 个项目")
                };
                if selected > 1 {
                    status.push_str(&format!(" · 已选中 {selected} 项"));
                }
                if let Some(job) = self.file_job {
                    status.push_str(match job {
                        JobKind::Create => " · 正在新建…",
                        JobKind::Rename => " · 正在重命名…",
                        JobKind::Transfer {
                            mode: TransferMode::Copy,
                        }
                        | JobKind::TransferFromTrash {
                            mode: TransferMode::Copy,
                        } => " · 正在复制…",
                        JobKind::Transfer {
                            mode: TransferMode::Move,
                        }
                        | JobKind::TransferFromTrash {
                            mode: TransferMode::Move,
                        } => " · 正在移动…",
                        JobKind::Trash => " · 正在移到回收站…",
                        JobKind::RestoreTrash => " · 正在还原…",
                        JobKind::DeleteFromTrash => " · 正在彻底删除…",
                        JobKind::EmptyTrash => " · 正在清空回收站…",
                    });
                }
                if filtering_search {
                    status.push_str(" · ");
                    status.push_str(search_label);
                }
                if directory.read_errors > 0 {
                    status.push_str(&format!(" · {} 项读取失败", directory.read_errors));
                }
                (message.map(str::to_owned), status)
            }
        };

        let row_height = grid_row_height(layout.icon_size, self.show_entry_location());
        let browser = &mut self.panes[self.pane_target].browser;
        let positioning = browser.restore_row.is_some() || browser.reveal_row.is_some();
        if positioning {
            browser.wheel_scroll = None;
        }
        if layout.grid {
            browser.stop_child_counts();
            browser.prepare_grid_scroll(layout.columns, layout.tile_width, row_height);
            if let Some(restore) = browser.restore_row.take() {
                browser.grid_scroll.scroll_to(ListOffset {
                    item_ix: restore.position / layout.columns,
                    offset_in_item: restore.offset_in_item,
                });
            }
            if let Some(position) = browser.reveal_row.take() {
                let item_ix = position / layout.columns;
                if browser.grid_scroll.bounds_for_item(item_ix).is_some() {
                    browser.grid_scroll.scroll_to_reveal_item(item_ix);
                } else {
                    browser.grid_scroll.scroll_to(ListOffset {
                        item_ix,
                        offset_in_item: px(0.),
                    });
                }
            }
        } else {
            browser.scroll_layout = Some((1, layout.row_height()));
            if let Some(restore) = browser.restore_row.take() {
                browser
                    .scroll
                    .scroll_to_item_strict(restore.position, ScrollStrategy::Top);
            }
            if let Some(row) = browser.reveal_row.take() {
                browser.scroll.scroll_to_item(row, ScrollStrategy::Nearest);
            }
        }
        if layout.grid && positioning {
            self.schedule_grid_viewport(layout, row_height, window.scale_factor(), cx);
        }
        let mut message = message;
        let file_table = (!layout.grid)
            .then(|| self.file_list_table(width, layout.icon_size, message.take(), window, cx));
        let owner = cx.weak_entity();
        let zoom_owner = owner.clone();
        let status_error = self.panes[self.pane_target]
            .browser
            .action_error
            .clone()
            .or_else(|| self.workspace_error.clone())
            .or_else(|| self.tag_error.clone())
            .or_else(|| self.tag_state.read(cx).load_error().map(str::to_owned))
            .or_else(|| cx.global::<WorkspaceWriter>().session_error());
        let status_has_error = status_error.is_some();
        let status_foreground = cx.theme().foreground;
        let status_hover = cx.theme().list_hover;
        let selection_color = cx.theme().primary;
        let selection_bounds = self.pane().browser.selection_drag_bounds();

        v_flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(self.path_breadcrumb(width, window, cx))
            .child(
                div()
                    .id("file-area-entries")
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        if this.pane().id == pane_id
                            && !event.modifiers().control
                            && !event.modifiers().shift
                        {
                            window.focus(&this.focus, cx);
                            this.click_file_area_background(event.click_count(), window, cx);
                        }
                    }))
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .child(self.selection_drag_input(layout, row_height, cx))
                    .child(
                        canvas(
                            |bounds, window, _| {
                                window.insert_hitbox(bounds, HitboxBehavior::Normal)
                            },
                            move |_, hitbox, window, _| {
                                // 先处理缩放与滚轮步进，让触控板像素滚动直接交给列表。
                                let pointer_owner = zoom_owner.clone();
                                let pointer_hitbox = hitbox.id;
                                window.on_mouse_event(
                                    move |_: &MouseDownEvent, phase, window, cx| {
                                        if phase == DispatchPhase::Capture
                                            && pointer_hitbox.is_hovered(window)
                                        {
                                            let _ = pointer_owner.update(cx, |app, _| {
                                                app.with_pane(pane_id, |app| {
                                                    app.panes[app.pane_target]
                                                        .browser
                                                        .wheel_scroll = None;
                                                });
                                            });
                                        }
                                    },
                                );
                                window.on_mouse_event(
                                    move |event: &ScrollEvent, phase, window, cx| {
                                        if phase != DispatchPhase::Capture
                                            || !hitbox.should_handle_scroll(window)
                                        {
                                            return;
                                        }
                                        let _ = zoom_owner.update(cx, |app, cx| {
                                            app.with_pane(pane_id, |app| {
                                                app.handle_file_wheel_scroll(
                                                    event, layout, row_height, window, cx,
                                                );
                                            });
                                        });
                                    },
                                );
                            },
                        )
                        .absolute()
                        .inset_0(),
                    )
                    .when_some(message, |content, message| {
                        content.child(
                            v_flex()
                                .size_full()
                                .items_center()
                                .justify_center()
                                .px_4()
                                .text_color(muted)
                                .child(message),
                        )
                    })
                    .when(count > 0 && layout.grid, |content| {
                        let pane = self.pane();
                        let scroll = &pane.browser.grid_scroll;
                        let request = self.grid_viewport_observer(
                            layout,
                            row_height,
                            window.scale_factor(),
                            cx,
                        );
                        let wheel_request = request.clone();
                        scroll.set_scroll_handler(move |_, _, cx| wheel_request(cx));
                        let app = cx.to_async();
                        // 合并滑块回调，在异步上下文中读取更新后的偏移。
                        let queued = Rc::new(Cell::new(false));
                        let scrollbar = ObservedGridScrollbar {
                            list: scroll.clone(),
                            row_height,
                            rows: count.div_ceil(layout.columns),
                            changed: Rc::new(move || {
                                if queued.replace(true) {
                                    return;
                                }
                                let queued = queued.clone();
                                let request = request.clone();
                                app.spawn(async move |cx| {
                                    queued.set(false);
                                    cx.update(|cx| request(cx));
                                })
                                .detach();
                            }),
                        };
                        content
                            .child(
                                list(
                                    scroll.clone(),
                                    cx.processor(move |this, row, window, cx| {
                                        this.with_pane(pane_id, |this| {
                                            this.file_row(row, layout, row_height, window, cx)
                                                .into_any_element()
                                        })
                                        .unwrap_or_else(|| div().into_any_element())
                                    }),
                                )
                                .size_full()
                                .p(GRID_MARGIN),
                            )
                            .when(pane.browser.scrollbar_ready(), |content| {
                                content.child(
                                    div().absolute().inset_0().child(
                                        Scrollbar::vertical(&scrollbar)
                                            .id("file-grid-scrollbar")
                                            .viewport_from_layout()
                                            .mode(ScrollbarMode::Always),
                                    ),
                                )
                            })
                    })
                    .children(file_table)
                    .when_some(selection_bounds, |area, selection| {
                        area.child(
                            canvas(
                                |_, _, _| {},
                                move |bounds, (), window, _| {
                                    window.paint_quad(quad(
                                        selection.intersect(&bounds),
                                        px(0.),
                                        selection_color.opacity(0.16),
                                        px(1.),
                                        selection_color,
                                        BorderStyle::Solid,
                                    ));
                                },
                            )
                            .absolute()
                            .inset_0(),
                        )
                    })
                    .map(|area| {
                        if !self.in_trash() && self.location().is_none() && count == 0 {
                            return area.into_any_element();
                        }
                        area.context_menu(move |menu, _, cx| {
                            if let Some(app) = owner.upgrade()
                                && app.read(cx).pane().id == pane_id
                            {
                                app.read(cx).build_file_background_menu(menu, &owner, cx)
                            } else {
                                menu
                            }
                        })
                        .into_any_element()
                    }),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .min_w_0()
                    .gap_2()
                    .pl_2()
                    .pr_5()
                    .py_1()
                    .when(width < px(190.), Styled::pr_2)
                    .when(width < px(85.), |bar| bar.px(px(1.)).gap_0p5())
                    .border_t_1()
                    .border_color(border)
                    .text_sm()
                    .text_color(muted)
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .gap_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .child(status_error.unwrap_or(status)),
                            )
                            .when_some(
                                selection_details.filter(|_| !status_has_error),
                                |bar, (size, name)| {
                                    let display_name = name.to_string_lossy().into_owned();
                                    let clipboard_name = name.into_string().ok();
                                    let label = if clipboard_name.is_some() {
                                        "复制名称"
                                    } else {
                                        "无法复制名称：文件名不是有效的 UTF-8 文本"
                                    };
                                    let name = h_flex()
                                        .id("copy-selected-name")
                                        .min_w_0()
                                        .gap_1()
                                        .px_1()
                                        .rounded_sm()
                                        .text_color(status_foreground)
                                        .when_some(clipboard_name, |name, text| {
                                            name.role(Role::Button)
                                                .cursor_pointer()
                                                .hover(|style| style.bg(status_hover))
                                                .on_click(move |_, _, cx| {
                                                    cx.write_to_clipboard(
                                                        ClipboardItem::new_string(text.clone()),
                                                    );
                                                })
                                                .child(
                                                    Icon::new(IconName::Copy)
                                                        .size(px(12.))
                                                        .flex_shrink_0(),
                                                )
                                        })
                                        .child(div().min_w_0().truncate().child(display_name))
                                        .tooltip(move |window, cx| {
                                            Tooltip::new(label).build(window, cx)
                                        });
                                    bar.child(
                                        div()
                                            .flex_shrink_0()
                                            .border_l_1()
                                            .border_color(border)
                                            .pl_2()
                                            .child(size),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .border_l_1()
                                            .border_color(border)
                                            .pl_2()
                                            .child(name),
                                    )
                                },
                            ),
                    )
                    .child(self.file_status_tools(width, cx)),
            )
    }

    fn click_file_area_background(
        &mut self,
        click_count: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let command = cx
            .global::<ActivePreferences>()
            .0
            .actions
            .blank_double_click
            .to_command();
        self.panes[self.pane_target].browser.clear_selection();
        cx.notify();
        if click_count != 2 {
            return;
        }
        match command {
            Some(AppCommand::RefreshCurrentDir) => self.refresh_directory(cx),
            Some(AppCommand::NavigateUp) => {
                if let Some(parent) = self.parent_location() {
                    self.visit(parent, window, cx);
                }
            }
            _ => {}
        }
    }

    // 滚动层会平移旧行的绘制记录，命中几何在手势发生时按当前偏移计算。
    fn measure_selection_hitboxes(
        browser: &super::browser::Browser,
        layout: FileLayout,
        grid_row_height: Pixels,
        viewport: Bounds<Pixels>,
    ) {
        let mut hitboxes = browser.selection_hitboxes.borrow_mut();
        hitboxes.clear();
        let (mut row, mut y, row_height, card_height, left, card_width, column_step) =
            if layout.grid {
                let top = browser.grid_scroll.logical_scroll_top();
                let bounds = browser.grid_scroll.viewport_bounds();
                (
                    top.item_ix,
                    bounds.top() + GRID_MARGIN - top.offset_in_item,
                    grid_row_height,
                    grid_row_height - GRID_GAP,
                    bounds.left() + GRID_MARGIN + (layout.slot_width - layout.tile_width) / 2.,
                    layout.tile_width,
                    layout.slot_width + GRID_GAP,
                )
            } else {
                let height = layout.row_height();
                let offset = -browser.scroll.0.borrow().base_handle.offset().y;
                // 仅把仍可能与视口相交的行加入命中范围。
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let first = (offset / height).floor().max(0.) as usize;
                (
                    first,
                    viewport.top() + height * first - offset,
                    height,
                    height,
                    viewport.left(),
                    (viewport.size.width - RIGHT_CLICK_WIDTH).max(Pixels::ZERO),
                    Pixels::ZERO,
                )
            };
        while y < viewport.bottom() && row * layout.columns < browser.visible.len() {
            let first = row * layout.columns;
            let right = (first + layout.columns).min(browser.visible.len());
            for (column, &index) in browser.visible[first..right].iter().enumerate() {
                let origin = point(left + column_step * column, y);
                let bounds =
                    Bounds::from_corners(origin, point(origin.x + card_width, y + card_height))
                        .intersect(&viewport);
                if bounds.size.height > Pixels::ZERO && bounds.size.width > Pixels::ZERO {
                    hitboxes.push((index, bounds));
                }
            }
            row += 1;
            y += row_height;
        }
    }

    fn selection_drag_input(
        &self,
        layout: FileLayout,
        grid_row_height: Pixels,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let pane_id = self.pane().id;
        let owner = cx.weak_entity();
        canvas(
            move |bounds, window, _| {
                // 表头和滚动条保留原有的鼠标交互。
                let header = if layout.grid { px(0.) } else { HEADER_HEIGHT };
                let viewport = Bounds::from_corners(
                    point(bounds.left(), (bounds.top() + header).min(bounds.bottom())),
                    point(
                        (bounds.right() - SCROLLBAR_WIDTH).max(bounds.left()),
                        bounds.bottom(),
                    ),
                )
                .intersect(&window.content_mask().bounds);
                window.insert_hitbox(viewport, HitboxBehavior::Normal)
            },
            move |_, hitbox, window, _| {
                let viewport = hitbox.bounds;
                let down_owner = owner.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture
                        || event.button != MouseButton::Left
                        || !hitbox.is_hovered(window)
                    {
                        return;
                    }
                    let _ = down_owner.update(cx, |app, _| {
                        if app.pane().id != pane_id || !app.pane_changes_allowed() {
                            return;
                        }
                        let browser = &mut app.panes[app.pane_target].browser;
                        Self::measure_selection_hitboxes(
                            browser,
                            layout,
                            grid_row_height,
                            viewport,
                        );
                        let over_entry = browser
                            .selection_hitboxes
                            .borrow()
                            .iter()
                            .any(|(_, bounds)| bounds.contains(&event.position));
                        if !over_entry {
                            browser.begin_selection_drag(event.position, event.modifiers);
                        }
                    });
                });

                let move_owner = owner.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let _ = move_owner.update(cx, |app, cx| {
                        if app.pane().id != pane_id {
                            return;
                        }
                        let browser = &mut app.panes[app.pane_target].browser;
                        let changed = if event.dragging() && browser.selection_drag_active() {
                            Self::measure_selection_hitboxes(
                                browser,
                                layout,
                                grid_row_height,
                                viewport,
                            );
                            browser.update_selection_drag(event.position, viewport)
                        } else {
                            browser.finish_selection_drag()
                        };
                        if changed {
                            cx.notify();
                        }
                    });
                });

                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    // 先让控件清除按下状态，再阻止外层把框选当作空白点击。
                    if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                        return;
                    }
                    let _ = owner.update(cx, |app, cx| {
                        if app.pane().id != pane_id {
                            return;
                        }
                        let browser = &mut app.panes[app.pane_target].browser;
                        browser.update_selection_drag(event.position, viewport);
                        if browser.finish_selection_drag() {
                            window.focus(&app.focus, cx);
                            window.prevent_default();
                            cx.stop_propagation();
                            cx.notify();
                        }
                    });
                });
            },
        )
        .absolute()
        .inset_0()
    }

    pub(super) fn copy_path_button(
        &self,
        path: Option<PathBuf>,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let label = "复制路径";
        with_anchored_tooltip(
            "copy-path",
            icon_button("copy-full-path", IconName::Copy, label)
                .small()
                .when(compact, |button| button.with_size(px(20.)))
                .disabled(path.is_none())
                .on_click(cx.listener(move |this, _, _, cx| {
                    let Some(path) = path.as_deref() else { return };
                    if let Some(text) = path.to_str() {
                        cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
                        this.panes[this.pane_target].browser.action_error = None;
                    } else {
                        this.panes[this.pane_target].browser.action_error =
                            Some("无法复制路径：文件名不是有效的 UTF-8 文本".into());
                    }
                    cx.notify();
                })),
            label,
        )
    }

    fn file_status_tools(&self, width: Pixels, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let pane = self.pane();
        let pane_id = pane.id;
        let list = pane.view_mode == ViewMode::List;
        let in_trash = self.in_trash();
        let at_trash_root = self.at_trash_root();
        let compact = width < px(190.);
        let tight = width < px(85.);
        let external = cx.global::<ActivePreferences>().0.terminal.mode == TerminalMode::External;
        let terminal_visible = !external && self.embedded_terminal_visible();
        let terminal_label = if external {
            "打开外部终端"
        } else if terminal_visible {
            "隐藏内嵌终端"
        } else {
            "打开内嵌终端"
        };
        let owner = cx.weak_entity();
        h_flex()
            .flex_shrink_0()
            .gap_1()
            .when(tight, |tools| tools.gap(px(1.)))
            .when(!in_trash, |tools| {
                tools.child(with_anchored_tooltip(
                    "file-status-terminal",
                    icon_button(
                        "file-status-terminal-trigger",
                        IconName::SquareTerminal,
                        terminal_label,
                    )
                    .small()
                    .when(tight, |button| button.with_size(px(16.)))
                    .selected(terminal_visible)
                    .toggled(terminal_visible)
                    .disabled(external && self.location().is_none())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.with_pane(pane_id, |this| this.toggle_terminal(window, cx));
                    })),
                    terminal_label,
                ))
            })
            .when(!compact, |tools| {
                tools
                    .child(self.view_switch_button(cx))
                    .when(!at_trash_root, |tools| {
                        tools.child(self.hidden_files_button(cx))
                    })
            })
            .when(at_trash_root, |tools| {
                tools.children(
                    [
                        (
                            FileAction::RestoreTrash,
                            IconName::RotateCcw,
                            "还原",
                            self.can_restore_trash(),
                        ),
                        (
                            FileAction::EmptyTrash,
                            IconName::Trash,
                            "清空回收站",
                            self.can_empty_trash(),
                        ),
                    ]
                    .into_iter()
                    .map(|(action, icon, label, enabled)| {
                        with_anchored_tooltip(
                            label,
                            icon_button(label, icon, label)
                                .small()
                                .when(tight, |button| button.with_size(px(16.)))
                                .disabled(!enabled)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.with_pane(pane_id, |this| {
                                        this.file_action(action, None, window, cx)
                                    });
                                })),
                            label,
                        )
                    }),
                )
            })
            .when(!in_trash, |tools| {
                tools.child(with_anchored_tooltip(
                    "file-status-properties",
                    icon_button("file-status-properties-trigger", IconName::Info, "属性")
                        .small()
                        .when(tight, |button| button.with_size(px(16.)))
                        .disabled(
                            pane.browser.single_selected_entry().is_none()
                                && self.location().is_none(),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.with_pane(pane_id, |this| this.open_status_properties(window, cx));
                        })),
                    "属性",
                ))
            })
            .when(compact || list, |tools| {
                tools.child(
                    Popover::new("file-status-more")
                        .anchor(Anchor::BottomRight)
                        .trigger(
                            icon_button(
                                "file-status-more-trigger",
                                IconName::Ellipsis,
                                if compact {
                                    "更多文件浏览操作"
                                } else {
                                    "列表列设置"
                                },
                            )
                            .small()
                            .when(tight, |button| button.with_size(px(16.))),
                        )
                        .content(move |_, _, cx| {
                            let app = owner.upgrade();
                            let status_actions = app.and_then(|app| {
                                let app = app.read(cx);
                                let pane = app.panes.iter().find(|pane| pane.id == pane_id)?;
                                Some((pane.view_mode, pane.browser.show_hidden))
                            });
                            let mut panel = v_flex().gap_2().min_w(px(174.));
                            if let Some((mode, show_hidden)) = status_actions.filter(|_| compact) {
                                let pane_owner = owner.clone();
                                let (next, _, label) = next_view_mode(mode);
                                panel = panel.child(
                                    Button::new("switch-view").small().label(label).on_click(
                                        move |_, _, cx| {
                                            let _ = pane_owner.update(cx, |app, cx| {
                                                app.with_pane(pane_id, |app| {
                                                    app.set_view_mode(next, cx)
                                                });
                                            });
                                        },
                                    ),
                                );
                                if !at_trash_root {
                                    let pane_owner = owner.clone();
                                    panel = panel.child(
                                        Button::new("toggle-hidden")
                                            .small()
                                            .label(hidden_files_control(show_hidden).1)
                                            .on_click(move |_, _, cx| {
                                                let _ = pane_owner.update(cx, |app, cx| {
                                                    app.with_pane(pane_id, |app| {
                                                        app.set_show_hidden_files(!show_hidden, cx)
                                                    });
                                                });
                                            }),
                                    );
                                }
                            }
                            panel.when(
                                status_actions.map_or(list, |(mode, _)| mode == ViewMode::List),
                                |panel| {
                                    panel
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(cx.theme().muted_foreground)
                                                .child("列表列设置"),
                                        )
                                        .child(
                                            div()
                                                .max_h(px(230.))
                                                .child(file_columns_controls(cx))
                                                .overflow_y_scrollbar(),
                                        )
                                },
                            )
                        }),
                )
            })
    }

    fn hidden_files_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let show_hidden = self.panes[self.pane_target].browser.show_hidden;
        let (icon, label) = hidden_files_control(show_hidden);
        with_anchored_tooltip(
            "hidden-files",
            icon_button("toggle-hidden-files", icon, label)
                .small()
                .selected(show_hidden)
                .toggled(show_hidden)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.set_show_hidden_files(
                        !this.panes[this.pane_target].browser.show_hidden,
                        cx,
                    );
                })),
            label,
        )
    }

    fn view_switch_button(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (mode, icon, label) = next_view_mode(self.pane().view_mode);

        with_anchored_tooltip(
            "file-view-mode",
            icon_button("switch-file-view", icon, label)
                .small()
                .on_click(cx.listener(move |this, _, _, cx| this.set_view_mode(mode, cx))),
            label,
        )
    }

    pub(super) fn set_view_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        let pane = &mut self.panes[self.pane_target];
        if pane.view_mode != mode {
            self.thumbnails.release_tab(pane.active_tab_id());
            pane.view_mode = mode;
            pane.browser.stop_child_counts();
            pane.zoom_step = clamp_zoom_step(mode, pane.zoom_step);
            pane.browser.scroll = UniformListScrollHandle::new();
            pane.browser.reset_grid_scroll();
            self.thumbnails.pump(&self.visible_thumbnail_tabs(), cx);
            self.save_workspace(cx);
        }
    }

    fn update_grid_thumbnails(
        &mut self,
        GridThumbnailRanges { visible, nearby }: GridThumbnailRanges,
        layout: FileLayout,
        scale: f32,
        cx: &mut Context<Self>,
    ) {
        let show_source = self.show_entry_location();
        let size = DesktopThumbnailSize::for_scale(scale);
        let pane = &mut self.panes[self.pane_target];
        let tab_id = pane.active_tab_id();
        let browser = &mut pane.browser;
        let DirectoryState::Ready(snapshot) = &browser.state else {
            return;
        };
        let bindings = &mut browser.grid_bindings;
        bindings.prepare(
            browser.snapshot_revision,
            layout.icon_size,
            show_source,
            size.pixels(),
        );
        let revision = (browser.snapshot_revision, size.pixels());
        if bindings.resident_revision != Some(revision) {
            self.thumbnails
                .retain_tab_files(tab_id, |key| key.belongs_to(snapshot, size.pixels()));
            bindings.resident_revision = Some(revision);
        }
        let preference_revision = self.thumbnails.preference_revision();
        if bindings.viewport.as_ref().is_some_and(|previous| {
            previous.visible == visible
                && previous.nearby == nearby
                && previous.preference_revision == preference_revision
                && previous.updated.elapsed() < FAILED_RETRY
        }) {
            return;
        }
        bindings.viewport = Some(GridThumbnailViewport {
            visible: visible.clone(),
            nearby: nearby.clone(),
            preference_revision,
            updated: Instant::now(),
        });
        // 额外保留列表测量用的边缘行，避免滚动时反复创建这些实体。
        let retained =
            nearby.start.saturating_sub(GRID_PREFETCH_LIMIT)..nearby.end + GRID_PREFETCH_LIMIT;
        bindings
            .cells
            .retain(|_, cell| retained.contains(&cell.position));
        let entries = visible
            .clone()
            .map(|position| (position, true))
            .chain((visible.end..nearby.end).map(|position| (position, false)))
            .chain(
                (nearby.start..visible.start)
                    .rev()
                    .map(|position| (position, false)),
            );
        let mut priorities = HashMap::new();
        for (order, (position, is_visible)) in entries.enumerate() {
            let priority = ThumbnailPriority {
                visible: is_visible,
                order,
            };
            let entry = &snapshot.directory.entries[browser.visible[position]];
            let cell = bindings.cells.get(&entry.path);
            if let Some(cell) = cell
                && let Some(key) = &cell.key
                && key.matches_entry(entry)
            {
                priorities.insert(key.clone(), priority);
                self.thumbnails
                    .request(key, size, tab_id, Some(&cell.preview), cx);
            } else if entry_appearance(entry.kind, entry.display_path().unwrap_or(&entry.path)).2
                && let Some(key) = ThumbnailKey::new(entry)
            {
                let key = key.at_resolution(size.pixels());
                self.thumbnails.request(&key, size, tab_id, None, cx);
                priorities.insert(key, priority);
            }
        }
        tracing::trace!(target: "ktfm_perf", first = visible.start, last = visible.end, ahead = nearby.end, "缩略图视口更新");
        self.thumbnails.update_viewport(tab_id, priorities);
        self.thumbnails.pump(&self.visible_thumbnail_tabs(), cx);
    }

    fn grid_viewport_observer(
        &self,
        layout: FileLayout,
        row_height: Pixels,
        scale: f32,
        cx: &Context<Self>,
    ) -> Rc<impl Fn(&mut gpui_kit::App) + use<>> {
        let pane = self.pane();
        let pane_id = pane.id;
        let tab_id = pane.active_tab_id();
        let revision = pane.browser.snapshot_revision;
        let owner = cx.weak_entity();
        Rc::new(move |cx: &mut gpui_kit::App| {
            let _ = owner.update(cx, |app, cx| {
                app.with_pane(pane_id, |app| {
                    let pane = app.pane();
                    if pane.active_tab_id() == tab_id
                        && pane.browser.snapshot_revision == revision
                        && pane.view_mode == ViewMode::Grid
                    {
                        app.schedule_grid_viewport(layout, row_height, scale, cx);
                    }
                });
            });
        })
    }

    fn schedule_grid_viewport(
        &mut self,
        layout: FileLayout,
        row_height: Pixels,
        scale: f32,
        cx: &mut Context<Self>,
    ) {
        let pane = &mut self.panes[self.pane_target];
        if std::mem::replace(&mut pane.browser.grid_bindings.viewport_pending, true) {
            return;
        }
        let pane_id = pane.id;
        let tab_id = pane.active_tab_id();
        let revision = pane.browser.snapshot_revision;
        // 一轮布局中新绑定的行只提交一次预取，保留行仅平移时无需新建任务。
        let owner = cx.weak_entity();
        cx.defer(move |cx| {
            let _ = owner.update(cx, |app, cx| {
                app.with_pane(pane_id, |app| {
                    let pane = &mut app.panes[app.pane_target];
                    if pane.active_tab_id() != tab_id {
                        return;
                    }
                    pane.browser.grid_bindings.viewport_pending = false;
                    if pane.browser.snapshot_revision != revision
                        || pane.view_mode != ViewMode::Grid
                    {
                        return;
                    }
                    let scroll = &pane.browser.grid_scroll;
                    let viewport = grid_thumbnail_ranges(
                        scroll.logical_scroll_top(),
                        scroll.viewport_bounds().size.height,
                        row_height,
                        layout.columns,
                        pane.browser.visible.len(),
                    );
                    app.update_grid_thumbnails(viewport, layout, scale, cx);
                });
            });
        });
    }

    fn file_row(
        &mut self,
        row: usize,
        layout: FileLayout,
        row_height: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        self.schedule_grid_viewport(layout, row_height, window.scale_factor(), cx);
        let start = row * layout.columns;
        let browser = &mut self.panes[self.pane_target].browser;
        let end = (start + layout.columns).min(browser.visible.len());
        h_flex()
            .id(("file-row", row))
            .w_full()
            .h(row_height)
            .items_start()
            .gap(GRID_GAP)
            .pb(GRID_GAP)
            .children((start..end).filter_map(|position| {
                let index = self.panes[self.pane_target].browser.visible[position];
                let entry = self.file_entry(position, index, layout, window, cx)?;
                // 等宽列槽铺满视口，卡片居中；两侧空白由文件区处理点击。
                Some(
                    h_flex()
                        .w(layout.slot_width)
                        .flex_shrink_0()
                        .justify_center()
                        .child(entry),
                )
            }))
    }

    fn file_entry(
        &mut self,
        position: usize,
        index: usize,
        layout: FileLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::AnyElement> {
        let show_source = self.show_entry_location();
        let pane = &mut self.panes[self.pane_target];
        let DirectoryState::Ready(directory) = &pane.browser.state else {
            return None;
        };
        let file = directory.directory.entries.get(index)?;
        let FileLayout {
            tile_width,
            icon_size,
            ..
        } = layout;
        let pane_id = pane.id;
        let snapshot_revision = pane.browser.snapshot_revision;
        let resolution = DesktopThumbnailSize::for_scale(window.scale_factor()).pixels();
        let bindings = &mut pane.browser.grid_bindings;
        bindings.prepare(snapshot_revision, icon_size, show_source, resolution);
        let cell = bindings.bind(position, file, &mut self.thumbnails, cx);
        let card = cell.card.clone();
        let name = cell.name.clone();
        let source = cell.source.clone();
        let pane = self.pane();
        let file = pane.browser.entry(index)?;
        let rename_anchor = self.file_rename_anchor(pane_id, &file.path);
        let clipboard_mode = cx.global::<FileClipboard>().mode_for_path(&file.path);
        let state = GridCardState {
            name,
            source,
            tile_width,
            icon_size,
            pane_id,
            snapshot_revision,
            index,
            clipboard_mode,
            directory: file.kind == EntryKind::Directory,
            folder_path: (file.kind == EntryKind::Directory && !self.in_trash())
                .then(|| file.path.clone()),
            selected: pane.browser.is_selected(&file.path),
        };
        if card.read(cx).state.as_ref() != Some(&state) {
            card.update(cx, |card, cx| {
                card.state = Some(state);
                cx.notify();
            });
        }
        let height = grid_row_height(icon_size, show_source) - GRID_GAP;
        Some(
            div()
                .w(tile_width)
                .h(height)
                .when_some(rename_anchor, ElementExt::on_prepaint)
                .child(card.cached(StyleRefinement::default().w(tile_width).h(height)))
                .into_any_element(),
        )
    }
}

#[derive(PartialEq)]
struct GridCardState {
    name: SharedString,
    source: Option<SharedString>,
    tile_width: Pixels,
    icon_size: Pixels,
    pane_id: Uuid,
    snapshot_revision: u64,
    index: usize,
    clipboard_mode: Option<TransferMode>,
    directory: bool,
    folder_path: Option<PathBuf>,
    selected: bool,
}

struct GridCard {
    owner: WeakEntity<App>,
    state: Option<GridCardState>,
    preview: Entity<GridPreview>,
}

impl Render for GridCard {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(state) = &self.state else {
            return div().into_any_element();
        };
        let GridCardState {
            name,
            source,
            tile_width,
            icon_size,
            pane_id,
            snapshot_revision,
            index,
            clipboard_mode,
            directory: is_directory,
            folder_path,
            selected,
        } = state;
        let (
            tile_width,
            icon_size,
            pane_id,
            snapshot_revision,
            index,
            clipboard_mode,
            is_directory,
            selected,
        ) = (
            *tile_width,
            *icon_size,
            *pane_id,
            *snapshot_revision,
            *index,
            *clipboard_mode,
            *is_directory,
            *selected,
        );
        let name = name.clone();
        let source = source.clone();
        let folder_drag = folder_path.clone().map(BookmarkDrag::Folder);
        let owner = self.owner.clone();
        let click_owner = owner.clone();
        let middle_owner = owner.clone();
        let preview = self
            .preview
            .clone()
            .cached(StyleRefinement::default().size(icon_size));
        let content_opacity = if clipboard_mode == Some(TransferMode::Move) {
            PENDING_CUT_OPACITY
        } else {
            1.
        };
        let theme = cx.theme();
        let hover = theme.list_hover;
        let active = file_selection_color(theme.mode);
        let detail_color = if selected {
            theme.foreground
        } else {
            theme.muted_foreground
        };
        let card = div()
            .id("file-entry")
            .flex()
            .items_center()
            .rounded_md()
            .text_base()
            .flex_col()
            .gap(GRID_LABEL_GAP)
            .p(GRID_CARD_PADDING)
            .rounded(GRID_CARD_RADIUS)
            .w(tile_width)
            .flex_shrink_0()
            .when(selected, |entry| entry.bg(active));
        let icon = h_flex()
            .justify_center()
            .min_w_0()
            .flex_shrink_0()
            .opacity(content_opacity)
            .w_full()
            .h(icon_size)
            .child(div().size(icon_size).child(preview));
        let label = v_flex()
            .min_w_0()
            .max_w_full()
            .w_full()
            .opacity(content_opacity)
            .child(
                div()
                    .text_center()
                    .text_sm()
                    .line_height(px(18.))
                    .whitespace_normal()
                    .line_clamp(3)
                    .text_ellipsis()
                    .child(truncated_text(name.clone(), name)),
            )
            .when_some(source, |name, source| {
                name.child(
                    div()
                        .truncate()
                        .text_center()
                        .line_height(px(14.))
                        .text_xs()
                        .text_color(detail_color)
                        .child(source),
                )
            });
        let card = card
            .child(icon)
            .child(label)
            .when_some(clipboard_mode, |entry, mode| {
                entry.child(clipboard_marker(mode, cx).absolute().top_1().right_1())
            });
        card
            .when_some(folder_drag, |entry, folder| {
                entry.on_drag(folder, BookmarkDrag::preview)
            })
            .when(!selected, |entry| entry.hover(|style| style.bg(hover)))
            .cursor_pointer()
            .on_click(move |event: &ClickEvent, window, cx| {
                cx.stop_propagation();
                let _ = click_owner.update(cx, |app, cx| {
                    if app.pane().id == pane_id && app.pane().browser.snapshot_revision == snapshot_revision {
                        window.focus(&app.focus, cx);
                        let modifiers = match event {
                            ClickEvent::Mouse(click) => click.down.modifiers,
                            _ => Modifiers::default(),
                        };
                        app.activate_entry(index, event.click_count(), modifiers, window, cx);
                    }
                });
            })
            .when(is_directory, |entry| {
                entry.on_aux_click(move |event: &ClickEvent, window, cx| {
                    if matches!(event, ClickEvent::Mouse(click) if click.up.button == MouseButton::Middle) {
                        let _ = middle_owner.update(cx, |app, cx| {
                            if app.pane().id == pane_id && app.pane().browser.snapshot_revision == snapshot_revision {
                                cx.stop_propagation();
                                app.middle_click_folder(index, window, cx);
                            }
                        });
                    }
                })
            })
            .child(file_menu_trigger(move |menu, window, cx| {
                App::build_file_item_menu(pane_id, snapshot_revision, index, menu, &owner, window, cx)
            }))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{FileLayout, GRID_GAP, GRID_MARGIN, ViewMode, wheel_zoom_steps, zoom_icon_size};
    use gpui_kit::px;
    use std::time::{Duration, Instant};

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
    fn thumbnail_prefetch_reaches_beyond_both_edges_without_crossing_the_directory_end() {
        let top = gpui_kit::ListOffset {
            item_ix: 20,
            offset_in_item: px(30.),
        };
        assert_eq!(
            super::grid_thumbnail_ranges(top, px(600.), px(100.), 8, 5_000),
            super::GridThumbnailRanges {
                visible: 160..216,
                nearby: 128..312
            }
        );
        assert_eq!(
            super::grid_thumbnail_ranges(top, px(600.), px(100.), 8, 180),
            super::GridThumbnailRanges {
                visible: 160..180,
                nearby: 147..180
            }
        );
    }

    #[test]
    fn grid_reflows_at_the_next_icon_size() {
        let width = px(550.);
        let original = FileLayout::new(ViewMode::Grid, 0, width);
        let enlarged = FileLayout::new(ViewMode::Grid, 1, width);
        assert_eq!(original.icon_size, px(96.));
        assert_eq!(enlarged.icon_size, px(114.));
        assert!(enlarged.columns < original.columns);
        assert!(enlarged.tile_width > original.tile_width);
        let used = enlarged.tile_width * enlarged.columns + GRID_GAP * (enlarged.columns - 1);
        assert!(used <= width - GRID_MARGIN * 2.);
    }

    #[test]
    fn grid_spreads_unused_width_without_stretching_cards() {
        let first = FileLayout::new(ViewMode::Grid, 0, px(680.));
        let wider = FileLayout::new(ViewMode::Grid, 0, px(780.));
        assert_eq!(first.columns, wider.columns);
        assert_eq!(first.tile_width, wider.tile_width);
        assert!(wider.slot_width > first.slot_width);
        let used = wider.slot_width * wider.columns + GRID_GAP * (wider.columns - 1);
        assert!((used - (px(780.) - GRID_MARGIN * 2.)).as_f32().abs() < 0.01);
    }

    #[test]
    fn zoom_sizes_clamp_to_each_view_modes_limits() {
        assert_eq!(zoom_icon_size(ViewMode::Grid, i8::MIN), px(48.));
        assert_eq!(zoom_icon_size(ViewMode::Grid, i8::MAX), px(256.));
        assert_eq!(zoom_icon_size(ViewMode::Grid, -1), px(88.));
        assert_eq!(zoom_icon_size(ViewMode::List, i8::MIN), px(16.));
        assert_eq!(zoom_icon_size(ViewMode::List, -1), px(28.));
        assert_eq!(zoom_icon_size(ViewMode::List, 0), px(32.));
        assert_eq!(zoom_icon_size(ViewMode::List, 1), px(40.));
        assert_eq!(zoom_icon_size(ViewMode::List, i8::MAX), px(64.));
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
