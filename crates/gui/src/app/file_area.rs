use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::{ElementExt as _, Scrollbar, ScrollbarMode};
use gpui_kit::component::menu::ContextMenuExt;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Icon, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    BorderStyle, Bounds, ClickEvent, ClipboardItem, DispatchPhase, ExternalPaths, HitboxBehavior,
    ListOffset, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Role,
    ScrollEvent, ScrollStrategy, UniformListScrollHandle, Window, canvas, div, list, point, px,
    quad,
};
use settings::command::AppCommand;
use settings::config::tab::Location;
use settings::config::view::ViewMode;
use vfs::Entry;

use super::App;
use super::bookmarks::BrowserDrag;
use super::browser::{DirectoryState, FilterPhase, SelectedSize};
use super::file_table::{HEADER_HEIGHT, RIGHT_CLICK_WIDTH, SCROLLBAR_WIDTH};
use super::panes::FileDropTarget;
use super::panes::{clamp_zoom_step, zoom_icon_size};
use super::preferences::ActivePreferences;
use super::workspace::WorkspaceWriter;

mod content;
mod grid;
mod scroll;
mod status;
pub(super) mod task;

pub(super) use grid::{GridBindings, GridPreview, PreviewAvailability};
use scroll::ObservedGridScrollbar;

// 网格列宽按窗格宽度计算，背景点击使用卡片之间的空隙。
const GRID_MARGIN: Pixels = px(18.);
// 网格之间的距离
const GRID_GAP: Pixels = px(18.);
const GRID_ICON_SIDE_SPACE: Pixels = px(18.);
const GRID_CARD_PADDING: Pixels = px(6.);
const GRID_CARD_RADIUS: Pixels = px(12.);
const GRID_LABEL_GAP: Pixels = px(6.);
pub(super) const GRID_LABEL_LINES: usize = 3;
pub(super) const GRID_LABEL_LINE_HEIGHT: Pixels = px(18.);
pub(super) const GRID_SOURCE_LINE_HEIGHT: Pixels = px(14.);
pub(super) const STATUS_COMPACT_WIDTH: Pixels = px(190.);
pub(super) const STATUS_TIGHT_WIDTH: Pixels = px(85.);
pub(super) const PENDING_CUT_OPACITY: f32 = 0.5;

pub(super) fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let (value, unit) = scaled_size(bytes);
    format!("{value:.1} {unit}")
}

/// 侧栏给设备名留出空间，使用缩写单位并在小容量时保留一位小数。
pub(super) fn compact_capacity(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes}B");
    }
    let (value, unit) = scaled_size(bytes);
    let short_unit = &unit[..1];
    // 避免 [9.95, 10) 四舍五入后显示为 "10.0G"。
    if value < 9.95 {
        format!("{value:.1}{short_unit}")
    } else {
        format!("{value:.0}{short_unit}")
    }
}

fn scaled_size(bytes: u64) -> (f64, &'static str) {
    // 容量最多显示一位小数，允许浮点近似。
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
    (value, unit)
}

pub(super) fn entry_source(entry: &Entry) -> Option<String> {
    let Some(path) = entry.display_path() else {
        return Some(tr!("task.original_location_unknown").to_owned());
    };
    let parent = path.parent()?;
    Some(parent.to_string_lossy().into_owned())
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct FileLayout {
    grid: bool,
    icon_size: Pixels,
    tile_width: Pixels,
    slot_width: Pixels,
    columns: usize,
    grid_margin: Pixels,
    grid_gap: Pixels,
    grid_card_height: Pixels,
    row_height: Pixels,
}

impl FileLayout {
    pub(super) fn drag_content_height(self, count: usize) -> Pixels {
        let height = self.content_height(count);
        if self.grid || count == 0 {
            height
        } else {
            height + super::file_table::LIST_BOTTOM_SPACE
        }
    }

    fn content_height(self, count: usize) -> Pixels {
        if count == 0 {
            return Pixels::ZERO;
        }
        self.row_height * count.div_ceil(self.columns) + self.grid_margin * 2.
    }

    pub(super) fn content_viewport(
        self,
        bounds: Bounds<Pixels>,
        window: &Window,
    ) -> Bounds<Pixels> {
        // 表头和滚动条保留原有的鼠标交互。
        let header = if self.grid { px(0.) } else { HEADER_HEIGHT };
        Bounds::from_corners(
            point(bounds.left(), (bounds.top() + header).min(bounds.bottom())),
            point(
                (bounds.right() - SCROLLBAR_WIDTH).max(bounds.left()),
                bounds.bottom(),
            ),
        )
        .intersect(&window.content_mask().bounds)
    }

    fn new(
        mode: ViewMode,
        step: i8,
        width: Pixels,
        show_source: bool,
        snap: impl Fn(Pixels) -> Pixels,
    ) -> Self {
        let grid = mode == ViewMode::Grid;
        let mut icon_size = zoom_icon_size(mode, step);
        if !grid {
            return Self {
                grid,
                icon_size,
                tile_width: px(0.),
                slot_width: px(0.),
                columns: 1,
                grid_margin: Pixels::ZERO,
                grid_gap: Pixels::ZERO,
                grid_card_height: Pixels::ZERO,
                row_height: icon_size + px(24.),
            };
        }
        // GPUI 按设备像素测量行。布局、滚动和命中检测须用相同的长度。
        let grid_margin = snap(GRID_MARGIN);
        let grid_gap = snap(GRID_GAP);
        let content_width = (width - grid_margin * 2.).max(px(1.));
        let tile_width =
            snap(icon_size + (GRID_ICON_SIDE_SPACE + GRID_CARD_PADDING) * 2.).min(content_width);
        // 按能放下的整列数布局，至少保留一列。
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let columns = ((content_width + grid_gap) / (tile_width + grid_gap))
            .floor()
            .max(1.) as usize;
        icon_size = snap(icon_size.min((tile_width - GRID_CARD_PADDING * 2.).max(px(1.))));
        let source = if show_source {
            GRID_SOURCE_LINE_HEIGHT
        } else {
            Pixels::ZERO
        };
        let grid_card_height = snap(
            icon_size
                + GRID_CARD_PADDING * 2.
                + GRID_LABEL_GAP
                + GRID_LABEL_LINE_HEIGHT * GRID_LABEL_LINES
                + source,
        );
        // 列数受视口宽度限制，在像素布局中可精确表示。
        #[allow(clippy::cast_precision_loss)]
        let slot_width = (content_width - grid_gap * (columns - 1)) / columns as f32;
        Self {
            grid,
            icon_size,
            tile_width,
            slot_width,
            columns,
            grid_margin,
            grid_gap,
            grid_card_height,
            row_height: snap(grid_card_height + grid_gap),
        }
    }
}

#[derive(Clone)]
pub(super) struct EmptyState {
    icon: IconName,
    title: String,
    hint: Option<&'static str>,
}

impl EmptyState {
    fn new(icon: IconName, title: impl Into<String>) -> Self {
        Self {
            icon,
            title: title.into(),
            hint: None,
        }
    }

    fn hint(mut self, hint: &'static str) -> Self {
        self.hint = Some(hint);
        self
    }

    pub(super) fn view(&self, cx: &gpui_kit::App) -> impl IntoElement + use<> {
        let theme = cx.theme();
        v_flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap_2()
            .px_3()
            .text_center()
            .child(
                h_flex()
                    .size(px(48.))
                    .justify_center()
                    .rounded_full()
                    .bg(theme.muted)
                    .child(
                        Icon::new(self.icon)
                            .size(px(24.))
                            .text_color(theme.muted_foreground),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui_kit::FontWeight::MEDIUM)
                    .text_color(theme.foreground)
                    .child(self.title.clone()),
            )
            .when_some(self.hint, |state, hint| {
                state.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(hint),
                )
            })
    }
}

impl App {
    pub(super) fn file_area(
        &mut self,
        width: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.refresh_selected_size(cx);
        let recent = self.current_location() == Some(&Location::Recent);
        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, theme.border);
        let pane = self.pane();
        let pane_id = pane.id;
        let browser = &pane.browser;
        let count = browser.visible.len();
        let layout = FileLayout::new(
            pane.view_mode,
            pane.zoom_step,
            width,
            self.show_entry_location(),
            |value| window.pixel_snap(value),
        );
        let selected = browser.selection_len();
        let selection_details = browser.single_selected_entry().map(|entry| {
            let size = match browser.selected_size() {
                Some(SelectedSize::Ready(bytes)) => format_size(*bytes),
                Some(SelectedSize::Loading) => tr!("task.calculating_size").to_owned(),
                _ => tr!("task.unknown_size").to_owned(),
            };
            (size, entry.name.clone())
        });

        let filtering_search = browser.filtering == FilterPhase::Search;
        let recursive_search = self.recursive_search();
        let search_label = if recursive_search {
            tr!("browser.searching")
        } else {
            tr!("browser.filtering")
        };
        let (message, status) = match &self.pane().browser.state {
            DirectoryState::Unavailable => (
                Some(EmptyState::new(
                    IconName::House,
                    tr!("browser.could_not_find_home_folder"),
                )),
                String::new(),
            ),
            DirectoryState::Loading { show_message } => (
                show_message.then(|| {
                    EmptyState::new(
                        IconName::RefreshCw,
                        if self.in_trash() {
                            tr!("browser.reading_trash")
                        } else {
                            tr!("browser.reading_folder")
                        },
                    )
                }),
                String::new(),
            ),
            DirectoryState::Failed(error) => {
                let message = if recursive_search {
                    tr!("browser.could_not_search_folder")
                } else if self.in_trash() {
                    tr!("browser.could_not_read_trash")
                } else {
                    tr!("browser.could_not_read_folder")
                };
                (
                    Some(EmptyState::new(
                        IconName::TriangleAlert,
                        tr!("browser.read_error", message = message, error = error),
                    )),
                    String::new(),
                )
            }
            DirectoryState::Ready(snapshot) => {
                let directory = &snapshot.directory;
                let message = if browser.search_error().is_some() {
                    Some(EmptyState::new(
                        IconName::TriangleAlert,
                        tr!("search.invalid_regular_expression"),
                    ))
                } else if filtering_search && count == 0 {
                    Some(EmptyState::new(IconName::Search, search_label))
                } else if recent && directory.entries.is_empty() {
                    Some(EmptyState::new(IconName::Clock, tr!("browser.no_history")))
                } else if self.at_trash_root()
                    && directory.entries.is_empty()
                    && directory.read_errors == 0
                {
                    Some(
                        EmptyState::new(IconName::Trash, tr!("browser.trash_is_empty"))
                            .hint(tr!("browser.empty_trash_hint")),
                    )
                } else if count == 0 && self.pane().browser.query.is_empty() {
                    let empty =
                        EmptyState::new(IconName::Folder, tr!("browser.no_items_to_display"));
                    Some(
                        if self.location().is_some()
                            && directory.entries.is_empty()
                            && directory.read_errors == 0
                        {
                            empty.hint(tr!("browser.empty_folder_hint"))
                        } else {
                            empty
                        },
                    )
                } else if count == 0 {
                    Some(
                        EmptyState::new(IconName::Search, tr!("browser.no_matches"))
                            .hint(tr!("browser.empty_search_hint")),
                    )
                } else {
                    None
                };
                let mut status = if recursive_search {
                    tr_count!("browser.results", "browser.results_one", count = count)
                } else {
                    tr_count!("browser.items", "browser.items_one", count = count)
                };
                if selected > 1 {
                    status.push_str(&tr!("browser.selected", selected = selected));
                }
                if filtering_search {
                    status.push_str(" · ");
                    status.push_str(search_label);
                }
                if directory.read_errors > 0 {
                    status.push_str(&tr!("browser.unreadable", value = directory.read_errors));
                }
                (message, status)
            }
        };

        let row_height = layout.row_height;
        let browser = &mut self.pane_mut().browser;
        let positioning = browser.restore_row.is_some() || browser.reveal_row.is_some();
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
            browser.scroll_layout = Some((1, layout.row_height));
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
            self.schedule_grid_viewport(layout, window.scale_factor(), cx);
        }
        let mut message = message;
        let file_table = (!layout.grid)
            .then(|| self.file_list_table(width, layout.icon_size, message.take(), window, cx));
        let owner = cx.weak_entity();
        let zoom_owner = owner.clone();
        let status_error = self
            .pane()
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
        let status_background = cx.theme().status_bar;
        let danger = cx.theme().danger;
        let selection_color = cx.theme().primary;
        let selection_bounds = self.pane().browser.selection_drag_bounds();
        let drop_target = FileDropTarget::new(
            pane_id,
            layout,
            count,
            self.pane().folder_drop_hovered.clone(),
        );
        let drop_measure = drop_target.clone();
        let scroll_internal = drop_target.clone();
        let scroll_external = drop_target.clone();
        let internal_owner = cx.weak_entity();
        let external_owner = internal_owner.clone();
        let drop_internal = drop_target.clone();
        let drop_external = drop_target.clone();

        v_flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(self.browser_toolbar(width, window, cx))
            .child(
                div()
                    .id("file-area-entries")
                    .on_prepaint(move |bounds, window, _| drop_measure.measure(bounds, window))
                    .drag_over::<BrowserDrag>(move |style, drag, window, _| {
                        if drag.path().is_some() {
                            scroll_internal.scroll_on_hover(&internal_owner, window);
                        }
                        style
                    })
                    .drag_over::<ExternalPaths>(move |style, drag, window, _| {
                        if !drag.paths().is_empty() {
                            scroll_external.scroll_on_hover(&external_owner, window);
                        }
                        style
                    })
                    .on_drop(cx.listener(move |app, drag: &BrowserDrag, window, cx| {
                        drop_internal.drop_internal(app, drag, window, cx);
                    }))
                    .on_drop(cx.listener(move |app, drag: &ExternalPaths, window, cx| {
                        drop_external.drop_external(app, drag.paths(), window, cx);
                    }))
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        if this.pane().id == pane_id
                            && !event.modifiers().control
                            && !event.modifiers().shift
                        {
                            this.dismiss_inactive_search(window, cx);
                            window.focus(&this.focus, cx);
                            this.click_file_area_background(event.click_count(), window, cx);
                        }
                    }))
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .child(self.selection_drag_input(layout, cx))
                    .child(
                        canvas(
                            |bounds, window, _| {
                                window.insert_hitbox(bounds, HitboxBehavior::Normal)
                            },
                            move |_, hitbox, window, _| {
                                window.on_mouse_event(
                                    move |event: &ScrollEvent, phase, window, cx| {
                                        if !event.control
                                            || phase != DispatchPhase::Capture
                                            || !hitbox.should_handle_scroll(window)
                                        {
                                            return;
                                        }
                                        let _ = zoom_owner.update(cx, |app, cx| {
                                            app.with_pane(pane_id, |app| {
                                                app.scroll_file_zoom(event, cx);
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
                                .child(message.view(cx)),
                        )
                    })
                    .when(count > 0 && layout.grid, |content| {
                        let pane = self.pane();
                        let scroll = &pane.browser.grid_scroll;
                        let request =
                            self.grid_viewport_observer(layout, window.scale_factor(), cx);
                        let wheel_request = request.clone();
                        scroll.set_scroll_handler(move |_, _, cx| wheel_request(cx));
                        let app = cx.to_async();
                        // 合并滑块回调，在异步上下文中读取更新后的偏移。
                        let queued = Rc::new(Cell::new(false));
                        let scrollbar = ObservedGridScrollbar {
                            list: scroll.clone(),
                            row_height,
                            margin: layout.grid_margin,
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
                                            this.file_row(row, layout, window, cx)
                                                .into_any_element()
                                        })
                                        .unwrap_or_else(|| div().into_any_element())
                                    }),
                                )
                                .size_full()
                                .p(layout.grid_margin),
                            )
                            .when(pane.browser.scrollbar_ready(), |content| {
                                content.child(
                                    div().absolute().inset_0().child(
                                        Scrollbar::vertical(&scrollbar)
                                            .id("file-grid-scrollbar")
                                            .viewport_from_layout()
                                            .mode(ScrollbarMode::Scrolling),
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
                    .children(self.split_drop_targets(drop_target, cx))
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
            .children(self.content_preview(cx))
            .child(
                h_flex()
                    .flex_shrink_0()
                    .min_w_0()
                    .gap_2()
                    .pl_2()
                    .pr_3()
                    .py_1()
                    .bg(status_background)
                    .when(width < STATUS_COMPACT_WIDTH, Styled::pr_2)
                    .when(width < STATUS_TIGHT_WIDTH, |bar| bar.px(px(1.)).gap_0p5())
                    .border_t_1()
                    .border_color(border)
                    .text_xs()
                    .text_color(if status_has_error { danger } else { muted })
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .gap_1p5()
                            .when(width >= STATUS_COMPACT_WIDTH, |bar| {
                                let icon = if status_has_error {
                                    IconName::TriangleAlert
                                } else if selected > 0 {
                                    IconName::Check
                                } else if recursive_search {
                                    IconName::Search
                                } else if layout.grid {
                                    IconName::LayoutGrid
                                } else {
                                    IconName::Rows3
                                };
                                bar.child(Icon::new(icon).size(px(13.)).flex_shrink_0())
                            })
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
                                        tr!("file.copy_name")
                                    } else {
                                        tr!("file.invalid_name_encoding")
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
                                            .rounded_sm()
                                            .bg(status_hover)
                                            .text_color(status_foreground)
                                            .px_1p5()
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
                    .relative()
                    .child(self.file_status_tools(width, cx))
                    .children(self.file_task_widget(width, cx)),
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
        self.pane_mut().browser.clear_selection();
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
    pub(super) fn measure_selection_hitboxes(
        browser: &super::browser::Browser,
        layout: FileLayout,
        viewport: Bounds<Pixels>,
        window: &Window,
    ) {
        let mut hitboxes = browser.selection_hitboxes.borrow_mut();
        hitboxes.clear();
        let row_height = layout.row_height;
        let (mut row, mut y, card_height, left, card_width, column_step) = if layout.grid {
            let top = browser.grid_scroll.logical_scroll_top();
            let bounds = browser.grid_scroll.viewport_bounds();
            let row_start = row_height * top.item_ix;
            let distance = row_start + top.offset_in_item;
            (
                top.item_ix,
                bounds.top() + layout.grid_margin + row_start - window.pixel_snap(distance),
                layout.grid_card_height,
                bounds.left() + layout.grid_margin + (layout.slot_width - layout.tile_width) / 2.,
                layout.tile_width,
                layout.slot_width + layout.grid_gap,
            )
        } else {
            let offset = -browser.scroll.0.borrow().base_handle.offset().y;
            // 仅把仍可能与视口相交的行加入命中范围。
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let first = (offset / row_height).floor().max(0.) as usize;
            (
                first,
                viewport.top() + row_height * first - offset,
                row_height,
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
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let pane_id = self.pane().id;
        let owner = cx.weak_entity();
        canvas(
            move |bounds, window, _| {
                let viewport = layout.content_viewport(bounds, window);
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
                        let browser = &mut app.pane_mut().browser;
                        Self::measure_selection_hitboxes(browser, layout, viewport, window);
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
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let _ = move_owner.update(cx, |app, cx| {
                        if app.pane().id != pane_id {
                            return;
                        }
                        let browser = &mut app.pane_mut().browser;
                        let changed = if event.dragging() && browser.selection_drag_active() {
                            Self::measure_selection_hitboxes(browser, layout, viewport, window);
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
                        let browser = &mut app.pane_mut().browser;
                        browser.update_selection_drag(event.position, viewport);
                        if browser.finish_selection_drag() {
                            app.dismiss_inactive_search(window, cx);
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

    pub(super) fn set_view_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        let pane = &mut self.tabs[self.active_tab].panes[self.pane_target];
        if pane.view_mode != mode {
            self.thumbnails.release_pane(pane.id);
            pane.view_mode = mode;
            pane.browser.stop_child_counts();
            pane.zoom_step = clamp_zoom_step(mode, pane.zoom_step);
            pane.browser.scroll = UniformListScrollHandle::new();
            pane.browser.reset_grid_scroll();
            self.thumbnails.pump(&self.visible_thumbnail_panes(), cx);
            self.save_workspace(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FileLayout, GRID_GAP, GRID_MARGIN, ViewMode, zoom_icon_size};

    #[test]
    fn device_capacity_keeps_small_units_and_rounds_large_values() {
        assert_eq!(super::compact_capacity(500_107_862_016), "466G");
        assert_eq!(super::format_size(500_107_862_016), "465.8 GiB");
        assert_eq!(super::compact_capacity(2_000_000_000_000), "1.8T");
        assert_eq!(super::compact_capacity(10_700_000_000), "10G");
    }
    use gpui_kit::px;

    #[test]
    fn grid_reflows_at_the_next_icon_size() {
        let width = px(550.);
        let original = FileLayout::new(ViewMode::Grid, 0, width, false, |value| value);
        let enlarged = FileLayout::new(ViewMode::Grid, 1, width, false, |value| value);
        assert_eq!(original.icon_size, px(96.));
        assert_eq!(enlarged.icon_size, px(114.));
        assert!(enlarged.columns < original.columns);
        assert!(enlarged.tile_width > original.tile_width);
        let used = enlarged.tile_width * enlarged.columns + GRID_GAP * (enlarged.columns - 1);
        assert!(used <= width - GRID_MARGIN * 2.);
    }

    #[test]
    fn grid_spreads_unused_width_without_stretching_cards() {
        let first = FileLayout::new(ViewMode::Grid, 0, px(680.), false, |value| value);
        let wider = FileLayout::new(ViewMode::Grid, 0, px(780.), false, |value| value);
        assert_eq!(first.columns, wider.columns);
        assert_eq!(first.tile_width, wider.tile_width);
        assert!(wider.slot_width > first.slot_width);
        let used = wider.slot_width * wider.columns + GRID_GAP * (wider.columns - 1);
        assert!((used - (px(780.) - GRID_MARGIN * 2.)).as_f32().abs() < 0.01);
    }

    #[test]
    fn grid_row_pitch_matches_the_drawn_card_and_gap_at_fractional_scale() {
        let scale = 1.25;
        // 模拟 GPUI 将正数舍入到最近的设备像素，中点向零舍入。
        let snap = |value: gpui_kit::Pixels| px((value.as_f32() * scale - 0.5).ceil() / scale);
        for show_source in [false, true] {
            let layout = FileLayout::new(ViewMode::Grid, 0, px(780.), show_source, snap);
            let height_in_device_pixels = if show_source { 227. } else { 210. };
            assert_eq!(layout.grid_margin, px(22. / scale));
            assert_eq!(layout.grid_gap, px(22. / scale));
            assert_eq!(layout.grid_card_height, px(height_in_device_pixels / scale));
            assert_eq!(
                layout.row_height,
                px((height_in_device_pixels + 22.) / scale)
            );
        }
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
}
