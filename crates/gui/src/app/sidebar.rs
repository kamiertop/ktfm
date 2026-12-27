use settings::config::bookmark::BookmarkKind;

use gpui_kit::assets::IconName;
use gpui_kit::base::StyledExt;
use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Icon, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    Background, Div, ElementId, Hsla, Role, SharedString, Stateful, div, linear_color_stop,
    linear_gradient, px, relative,
};
use settings::config::tab::Location;
use sys::mount::{Volume, VolumeSource};

use super::App;
use super::bookmarks::BrowserDrag;
use super::context_menus::{MenuEntries, MenuItem, MenuScope};
use super::file_area::{compact_capacity, format_size};
use super::preferences::ActivePreferences;
use super::tags::tag_color;
use super::volumes::VolumeOperation;
use crate::components::icon_button;
use crate::style::{SIDEBAR_ICON_SIZE, icon_color, sidebar_divider_color, volume_usage_fill};

impl App {
    pub(super) fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (border, foreground, danger) = (
            if self.sidebar_resizable_state.read(cx).is_resizing() {
                theme.ring
            } else {
                theme.sidebar_border
            },
            theme.sidebar_foreground,
            theme.danger,
        );
        let entity = cx.entity().downgrade();
        let location = self.location();
        let home = self.home().map(ToOwned::to_owned);
        let home_active = home.as_deref().is_some_and(|home| Some(home) == location);
        let home_missing = home.is_none();
        let bookmarks = self.bookmarks.read(cx).items().iter();
        let has_bookmarks = bookmarks.clone().next().is_some();
        let next_ids = bookmarks.clone().skip(1).map(|item| Some(item.id));
        let bookmarks =
            bookmarks
                .zip(next_ids.chain(std::iter::once(None)))
                .map(|(item, next_id)| {
                    let id = item.id;
                    let path = item.path.0.as_path();
                    let name = self.bookmark_label(item);
                    let icon = if item.kind == BookmarkKind::Directory {
                        IconName::Folder
                    } else {
                        IconName::File
                    };
                    let color = item.color.map(tag_color);
                    let owner = entity.clone();
                    sidebar_row(
                        SharedString::from(format!("bookmark-{id}")),
                        name.clone(),
                        icon,
                        color,
                        Some(path) == location,
                        cx,
                    )
                    .cursor_pointer()
                    .on_drag(
                        BrowserDrag::Existing {
                            id,
                            name,
                            icon,
                            color,
                        },
                        BrowserDrag::preview,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_bookmark(id, window, cx);
                    }))
                    .relative()
                    .child(bookmark_drop_half(Some(id), true, cx))
                    .child(bookmark_drop_half(next_id, false, cx))
                    .context_menu(move |menu, window, cx| {
                        if let Some(app) = owner.upgrade() {
                            app.read(cx).build_bookmark_menu(
                                id,
                                window.mouse_position().y,
                                menu,
                                &owner,
                                cx,
                            )
                        } else {
                            menu
                        }
                    })
                });

        let tags = self.tags(cx).items().iter().map(|tag| {
            let id = tag.id;
            let location = Location::Tag { id };
            let selected = self.current_location() == Some(&location);
            let entity = entity.clone();
            sidebar_row(
                SharedString::from(format!("tag-{id}")),
                tag.name.clone(),
                IconName::Tag,
                tag.color.map(tag_color),
                selected,
                cx,
            )
            .cursor_pointer()
            .on_click(
                cx.listener(move |this, _, window, cx| this.visit(location.clone(), window, cx)),
            )
            .context_menu(move |menu, _, cx| {
                let open = entity.clone();
                let edit = entity.clone();
                let delete = entity.clone();
                MenuEntries::default()
                    .item(
                        MenuItem::NewTab,
                        PopupMenuItem::new(tr!("file.open_in_new_tab")).on_click(
                            move |_, window, cx| {
                                let _ = open.update(cx, |this, cx| {
                                    this.new_tab(Some(Location::Tag { id }), window, cx)
                                });
                            },
                        ),
                    )
                    .item(
                        MenuItem::EditTag,
                        PopupMenuItem::new(tr!("file.edit_tag")).on_click(move |_, window, cx| {
                            let _ = edit
                                .update(cx, |this, cx| this.edit_tag(Some(id), None, window, cx));
                        }),
                    )
                    .item(
                        MenuItem::DeleteTag,
                        PopupMenuItem::new(tr!("file.delete_tag")).on_click(move |_, _, cx| {
                            let _ = delete.update(cx, |this, cx| this.delete_tag(id, cx));
                        }),
                    )
                    .finish(
                        menu,
                        MenuScope::SidebarTag,
                        &cx.global::<ActivePreferences>().0.context_menus,
                    )
            })
        });

        let storage = self.storage.read(cx);
        let active_volume = location.and_then(|path| {
            storage
                .volumes
                .iter()
                .filter_map(|volume| {
                    let mountpoint = volume.mountpoint.as_deref()?;
                    path.starts_with(mountpoint).then_some((volume, mountpoint))
                })
                .max_by_key(|(_, mountpoint)| mountpoint.components().count())
                .map(|(volume, _)| &volume.source)
        });
        let volumes = storage.volumes.iter().map(|volume| {
            let operation = storage
                .operation
                .as_ref()
                .filter(|operation| operation.source == volume.source);
            let active = active_volume == Some(&volume.source);
            let row = volume_row(volume, active, operation, cx);
            let source = volume.source.clone();
            let open_source = source.clone();
            let owner = entity.clone();
            row.cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_volume(&open_source, window, cx);
                }))
                .context_menu(move |menu, _, cx| {
                    let Some(app) = owner.upgrade() else {
                        return menu;
                    };
                    app.read(cx).build_volume_menu(menu, &source, &owner, cx)
                })
        });

        let content = v_flex()
            .size_full()
            .px_2()
            .py_3()
            .gap_2()
            .child(
                v_flex()
                    .gap_0p5()
                    .child(
                        sidebar_row(
                            "sidebar-home",
                            tr!("sidebar.home").to_owned(),
                            IconName::House,
                            None,
                            home_active,
                            cx,
                        )
                        .when_some(home, |row, home| {
                            row.cursor_pointer().on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.navigate(home.clone(), window, cx);
                                },
                            ))
                        })
                        .when(home_missing, |row| row.opacity(0.5)),
                    )
                    .when(
                        cx.global::<ActivePreferences>().0.view.recent.enabled,
                        |section| {
                            section.child(
                                sidebar_row(
                                    "recent",
                                    tr!("sidebar.recent").into(),
                                    IconName::Clock,
                                    None,
                                    self.current_location() == Some(&Location::Recent),
                                    cx,
                                )
                                .cursor_pointer()
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.visit(Location::Recent, window, cx);
                                    },
                                )),
                            )
                        },
                    )
                    .when(cfg!(target_os = "linux"), |section| {
                        let owner = entity.clone();
                        section.child(
                            sidebar_row(
                                "sidebar-trash",
                                tr!("search.trash").to_owned(),
                                IconName::Trash,
                                None,
                                self.in_trash(),
                                cx,
                            )
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.visit(Location::Trash, window, cx);
                            }))
                            .context_menu(move |menu, _, cx| {
                                MenuEntries::default()
                                    .item(
                                        MenuItem::NewTab,
                                        super::menu::app_menu_item(
                                            &owner,
                                            tr!("file.open_in_new_tab"),
                                            |this, window, cx| {
                                                this.new_tab(Some(Location::Trash), window, cx)
                                            },
                                        ),
                                    )
                                    .finish(
                                        menu,
                                        MenuScope::SidebarTrash,
                                        &cx.global::<ActivePreferences>().0.context_menus,
                                    )
                            }),
                        )
                    }),
            )
            // 固定项（主文件夹/回收站）与书签之间的分隔线。
            .child(div().mx_1().h(px(1.)).bg(sidebar_divider_color(theme.mode)))
            .child(
                v_flex()
                    .gap_0p5()
                    .children(bookmarks)
                    .when(!has_bookmarks, |group| {
                        // 书签被清空时保留一个不可见的落点，拖目录进来仍可新建书签。
                        group.child(
                            div()
                                .id("bookmarks-empty")
                                .relative()
                                .h(px(30.))
                                .child(bookmark_drop_half(None, false, cx)),
                        )
                    }),
            )
            .child(
                section(cx)
                    .child(
                        h_flex()
                            .justify_between()
                            .gap_1()
                            .child(
                                h_flex()
                                    .id("toggle-tags-section")
                                    .flex_1()
                                    .min_w_0()
                                    .h(px(26.))
                                    .px_1()
                                    .gap_1()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .hover(|style| style.bg(cx.theme().list_hover))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.tags_section = match this.tags_section {
                                            super::view::TagsSection::Expanded => {
                                                super::view::TagsSection::Collapsed
                                            }
                                            super::view::TagsSection::Collapsed => {
                                                super::view::TagsSection::Expanded
                                            }
                                        };
                                        cx.notify();
                                    }))
                                    .child(
                                        Icon::new(
                                            if self.tags_section
                                                == super::view::TagsSection::Collapsed
                                            {
                                                IconName::ChevronRight
                                            } else {
                                                IconName::ChevronDown
                                            },
                                        )
                                        .size(px(14.))
                                        .flex_shrink_0()
                                        .text_color(cx.theme().muted_foreground),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(tr!("file.tags")),
                                    ),
                            )
                            .child(
                                icon_button("new-tag", IconName::Plus, tr!("sidebar.new_tag"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.edit_tag(None, None, window, cx)
                                    })),
                            ),
                    )
                    .when(
                        self.tags_section == super::view::TagsSection::Expanded,
                        |group| group.children(tags),
                    ),
            )
            .when(
                !storage.volumes.is_empty()
                    || storage.error.is_some()
                    || storage.discovery_error().is_some(),
                |content| {
                    content.child(
                        section(cx).children(volumes).when_some(
                            storage
                                .error
                                .as_deref()
                                .or_else(|| storage.discovery_error())
                                .map(str::to_owned),
                            |group, message| {
                                group
                                    .child(div().px_1().text_sm().text_color(danger).child(message))
                            },
                        ),
                    )
                },
            )
            .overflow_y_scrollbar();

        div()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .text_color(foreground)
            .child(
                div()
                    .size_full()
                    .border_r_1()
                    .border_color(border)
                    .child(content),
            )
    }
}

// 在书签行内部提供落点，插入线不参与侧栏布局。
fn bookmark_drop_half(before: Option<uuid::Uuid>, upper: bool, cx: &Context<App>) -> Stateful<Div> {
    let color = cx.theme().primary;
    div()
        .id(if upper { "drop-above" } else { "drop-below" })
        .absolute()
        .left_0()
        .right_0()
        .when(upper, |zone| zone.top(px(-1.)).bottom(relative(0.5)))
        .when(!upper, |zone| zone.top(relative(0.5)).bottom(px(-1.)))
        .can_drop(|drag, _, _| {
            matches!(
                drag.downcast_ref::<BrowserDrag>(),
                Some(BrowserDrag::Folder(_) | BrowserDrag::Existing { .. })
            )
        })
        .drag_over::<BrowserDrag>(move |style, _, _, _| {
            let style = if upper {
                style.border_t_2()
            } else {
                style.border_b_2()
            };
            style.border_color(color)
        })
        .on_drop(cx.listener(move |this, drag: &BrowserDrag, _, cx| {
            this.drop_bookmark(drag, before, cx);
        }))
}

fn sidebar_row(
    id: impl Into<ElementId>,
    name: String,
    icon: IconName,
    color: Option<Hsla>,
    active: bool,
    cx: &gpui_kit::App,
) -> Stateful<Div> {
    let theme = cx.theme();
    sidebar_row_base(id, icon, color, cx)
        .when(active, |row| row.bg(theme.sidebar_accent).font_semibold())
        .when(!active, |row| row.hover(|style| style.bg(theme.list_hover)))
        .child(div().min_w_0().truncate().child(name))
}

fn sidebar_row_base(
    id: impl Into<ElementId>,
    icon: IconName,
    color: Option<Hsla>,
    cx: &gpui_kit::App,
) -> Stateful<Div> {
    let theme = cx.theme();
    h_flex()
        .id(id)
        .h(px(30.))
        .flex_shrink_0()
        .px_1p5()
        .gap_2()
        .rounded_md()
        .text_base()
        .child(
            Icon::new(icon)
                .size(SIDEBAR_ICON_SIZE)
                .flex_shrink_0()
                .text_color(color.unwrap_or_else(|| icon_color(icon, theme.mode))),
        )
}

fn volume_row(
    volume: &Volume,
    active: bool,
    operation: Option<&VolumeOperation>,
    cx: &gpui_kit::App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let icon = if volume.locked {
        IconName::LockKeyhole
    } else if matches!(volume.source, VolumeSource::Phone(_)) {
        IconName::Smartphone
    } else if volume.removable {
        IconName::Usb
    } else {
        IconName::HardDrive
    };
    let status = if let Some(operation) = operation {
        if operation.unmounting {
            tr!("sidebar.unmounting")
        } else if volume.locked {
            tr!("sidebar.unlocking")
        } else {
            tr!("sidebar.mounting")
        }
    } else if volume.locked {
        tr!("sidebar.locked")
    } else if !volume.mounted {
        tr!("sidebar.not_mounted")
    } else {
        tr!("sidebar.mounted")
    };
    // 界面用近似比例绘制占用条，百分比只显示整数。
    #[allow(clippy::cast_precision_loss)]
    let used = volume
        .usage
        .filter(|usage| operation.is_none() && usage.total > 0)
        .map(|usage| usage.used.min(usage.total) as f64 / usage.total as f64);
    let capacity = volume
        .usage
        .map(|usage| usage.total)
        .filter(|total| *total > 0)
        .or(volume.capacity.filter(|total| *total > 0));
    let hover = theme.list_hover;
    let fill = volume_usage_fill(theme.mode);
    let danger = theme.danger;
    let tint_opacity = if theme.mode.is_dark() { 0.16 } else { 0.14 };
    let track_bg = theme.sidebar.blend(theme.sidebar_foreground.opacity(0.04));
    let base_bg = if active {
        theme.sidebar_accent
    } else if used.is_some() {
        track_bg
    } else {
        theme.sidebar
    };
    let hover_bg = if active { base_bg } else { hover };
    let border_color = if active {
        fill.opacity(0.45)
    } else {
        theme.border.opacity(0.75)
    };
    let (row_bg, row_hover_bg) = if let Some(ratio) = used {
        let tint = if ratio >= 0.9 { danger } else { fill }.opacity(tint_opacity);
        (
            volume_background(base_bg, base_bg.blend(tint), ratio),
            volume_background(hover_bg, hover_bg.blend(tint), ratio),
        )
    } else {
        (base_bg.into(), hover_bg.into())
    };
    let label = if let Some(used) = used {
        tr!(
            "sidebar.usage",
            value = volume.label,
            status = status,
            other = format!("{:.0}", used * 100.)
        )
    } else {
        tr!(
            "sidebar.device_status",
            name = volume.label,
            status = status
        )
    };
    let label = if active {
        tr!("sidebar.current_device", label = label)
    } else {
        label
    };
    sidebar_row_base(
        SharedString::from(format!("volume-{}", volume.source)),
        icon,
        None,
        cx,
    )
    .bg(row_bg)
    .when(used.is_some(), |row| {
        // 1px 边框占用左右各 1px，内边距减 1px 以与其余侧栏行对齐。
        row.px(px(5.)).border_1().border_color(border_color)
    })
    .when(!active, |row| {
        row.hover(move |style| style.bg(row_hover_bg))
    })
    .role(Role::Button)
    .aria_label(label.clone())
    .tooltip({
        let usage = volume.usage;
        move |window, cx| {
            let mut text = label.clone();
            if let Some(total) = capacity {
                text.push('\n');
                text.push_str(&tr!("device.capacity", value = format_size(total)));
            }
            if let Some(usage) = usage {
                text.push('\n');
                text.push_str(&tr!("device.used", value = format_size(usage.used)));
            }
            Tooltip::new(text).build(window, cx)
        }
    })
    .child(
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .when(active, StyledExt::font_semibold)
            .child(volume.label.clone()),
    )
    .when_some(capacity.filter(|_| operation.is_none()), |row, total| {
        row.child(
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(compact_capacity(total)),
        )
    })
    .when(operation.is_some(), |row| {
        row.child(
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(status),
        )
    })
}

fn volume_background(background: Hsla, filled: Hsla, used: f64) -> Background {
    // 0..=1 的占用比例用于 f32 色标位置。
    #[allow(clippy::cast_possible_truncation)]
    let used = used as f32;
    match used {
        0. => background.into(),
        1. => filled.into(),
        // 着色器要求两个色标的位置不同；把过渡压缩到不到一个像素。
        used => linear_gradient(
            90.,
            linear_color_stop(filled, (used - 0.0005).max(0.)),
            linear_color_stop(background, (used + 0.0005).min(1.)),
        ),
    }
}

fn section(cx: &gpui_kit::App) -> Div {
    let theme = cx.theme();
    v_flex().flex_shrink_0().gap_0p5().child(
        div()
            .mx_1()
            .mb_1()
            .h(px(1.))
            .bg(sidebar_divider_color(theme.mode)),
    )
}
