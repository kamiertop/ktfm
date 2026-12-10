use std::collections::HashMap;
use std::collections::hash_map::Entry as CellEntry;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Weak};
use std::time::Instant;

use daemon::files::TransferMode;
use gpui_kit::assets::IconName;
use gpui_kit::base::ElementExt;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    ClickEvent, Entity, ListOffset, Modifiers, MouseButton, ObjectFit, Pixels, Render, RenderImage,
    SharedString, StyleRefinement, WeakEntity, Window, div, img, px,
};
use settings::config::view::ViewMode;
use sys::desktop_thumbnail::DesktopThumbnailSize;
use uuid::Uuid;
use vfs::{Entry, EntryKind};

use super::{
    FileLayout, GRID_CARD_PADDING, GRID_CARD_RADIUS, GRID_LABEL_GAP, GRID_LABEL_LINE_HEIGHT,
    GRID_LABEL_LINES, GRID_SOURCE_LINE_HEIGHT, PENDING_CUT_OPACITY, entry_source,
};
use crate::app::App;
use crate::app::bookmarks::BrowserDrag;
use crate::app::browser::DirectoryState;
use crate::app::file_icon::{entry_icon_fallback, file_icon};
use crate::app::file_operations::{FileClipboard, clipboard_marker};
use crate::app::menu::file_menu_trigger;
use crate::app::panes::folder_drop_feedback;
use crate::app::thumbnails::{FAILED_RETRY, ThumbnailKey, ThumbnailPriority, Thumbnails};
use crate::components::truncated_text;
use crate::model::entry_appearance;
use crate::style::file_selection_color;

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

struct GridThumbnailViewport {
    visible: Range<usize>,
    nearby: Range<usize>,
    preference_revision: u64,
    updated: Instant,
}

#[derive(Default)]
pub(in crate::app) struct GridBindings {
    layout: Option<(u64, Pixels, bool)>,
    cells: HashMap<PathBuf, GridCell>,
    resolution: u16,
    viewport: Option<GridThumbnailViewport>,
    // 合并同一轮布局和滚动通知发起的视口更新。
    viewport_pending: bool,
    resident_revision: Option<(u64, u16)>,
}

impl GridBindings {
    pub(in crate::app) fn carry_revision(&mut self, previous: u64, next: u64) {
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
        let icon = entry_icon_fallback(file);
        if self.cells.get(&file.path).is_some_and(|cell| {
            cell.kind == file.kind
                && cell.preview.read(cx).fallback == icon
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
        let (_, _, previewable) =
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

pub(in crate::app) struct GridPreview {
    fallback: IconName,
    path: PathBuf,
    kind: EntryKind,
    icon_size: Pixels,
    image: Weak<RenderImage>,
    availability: PreviewAvailability,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::app) enum PreviewAvailability {
    Loading,
    Unavailable,
}

impl GridPreview {
    pub(in crate::app) fn show_thumbnail(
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

    pub(in crate::app) fn set_availability(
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

impl App {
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

    pub(super) fn grid_viewport_observer(
        &self,
        layout: FileLayout,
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
                        app.schedule_grid_viewport(layout, scale, cx);
                    }
                });
            });
        })
    }

    pub(super) fn schedule_grid_viewport(
        &mut self,
        layout: FileLayout,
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
                        layout.row_height,
                        layout.columns,
                        pane.browser.visible.len(),
                    );
                    app.update_grid_thumbnails(viewport, layout, scale, cx);
                });
            });
        });
    }

    pub(super) fn file_row(
        &mut self,
        row: usize,
        layout: FileLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        self.schedule_grid_viewport(layout, window.scale_factor(), cx);
        let start = row * layout.columns;
        let browser = &mut self.panes[self.pane_target].browser;
        let end = (start + layout.columns).min(browser.visible.len());
        h_flex()
            .id(("file-row", row))
            .w_full()
            .h(layout.row_height)
            .items_start()
            .gap(layout.grid_gap)
            .pb(layout.grid_gap)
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
            drag: (!self.in_trash())
                .then(|| BrowserDrag::for_entry(file))
                .flatten(),
            selected: pane.browser.is_selected(&file.path),
        };
        if card.read(cx).state.as_ref() != Some(&state) {
            card.update(cx, |card, cx| {
                card.state = Some(state);
                cx.notify();
            });
        }
        let height = layout.grid_card_height;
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
    drag: Option<BrowserDrag>,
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
            drag,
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
        let drag = drag.clone();
        let drop_folder = match &drag {
            Some(BrowserDrag::Folder(path)) => Some(path.clone()),
            _ => None,
        };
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
                    .line_height(GRID_LABEL_LINE_HEIGHT)
                    .whitespace_normal()
                    .line_clamp(GRID_LABEL_LINES)
                    .text_ellipsis()
                    .child(truncated_text(name.clone(), name)),
            )
            .when_some(source, |name, source| {
                name.child(
                    div()
                        .truncate()
                        .text_center()
                        .line_height(GRID_SOURCE_LINE_HEIGHT)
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
            .when_some(drag, |entry, drag| entry.on_drag(drag, BrowserDrag::preview))
            .when_some(drop_folder, |entry, destination| {
                folder_drop_feedback(entry, destination, owner.clone(), pane_id, snapshot_revision)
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
    use super::px;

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
}
