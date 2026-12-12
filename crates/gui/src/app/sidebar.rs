use settings::config::bookmark::BookmarkKind;

use gpui_kit::assets::IconName;
use gpui_kit::base::StyledExt;
use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme, Icon, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    Background, Div, ElementId, Hsla, Role, SharedString, Stateful, div, linear_color_stop,
    linear_gradient, px, relative,
};
use settings::config::tab::Location;
use settings::config::workspace::RecentEntry;
use sys::mount::{Volume, VolumeSource};

use super::App;
use super::bookmarks::BrowserDrag;
use super::context_menus::{MenuEntries, MenuItem, MenuScope};
use super::preferences::ActivePreferences;
use super::tags::tag_color;
use super::volumes::VolumeOperation;
use crate::components::icon_button;
use crate::style::{
    SIDEBAR_ICON_SIZE, file_selection_color, icon_color, sidebar_divider_color, volume_usage_fill,
};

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
                        PopupMenuItem::new("在新标签页打开").on_click(move |_, window, cx| {
                            let _ = open.update(cx, |this, cx| {
                                this.new_tab(Some(Location::Tag { id }), window, cx)
                            });
                        }),
                    )
                    .item(
                        MenuItem::EditTag,
                        PopupMenuItem::new("编辑标签").on_click(move |_, window, cx| {
                            let _ = edit
                                .update(cx, |this, cx| this.edit_tag(Some(id), None, window, cx));
                        }),
                    )
                    .item(
                        MenuItem::DeleteTag,
                        PopupMenuItem::new("删除标签").on_click(move |_, _, cx| {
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

        let recent = cx.global::<super::workspace::Recent>().items.as_slice();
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
                            "主文件夹".to_owned(),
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
                            section
                                .child(
                                    sidebar_row(
                                        "recent",
                                        "最近访问".into(),
                                        IconName::Clock,
                                        None,
                                        self.recent_panel.open,
                                        cx,
                                    )
                                    .cursor_pointer()
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.recent_panel.open = !this.recent_panel.open;
                                            cx.notify();
                                        },
                                    )),
                                )
                                .when(self.recent_panel.open, |section| {
                                    section
                                        .children(recent.iter().enumerate().map(|(index, item)| {
                                            let path = item.path().to_owned();
                                            let name = path
                                                .file_name()
                                                .unwrap_or(path.as_os_str())
                                                .to_string_lossy()
                                                .into_owned();
                                            let title = path.display().to_string();
                                            sidebar_row(
                                                ("recent-path", index),
                                                name,
                                                match item {
                                                    RecentEntry::Known {
                                                        directory: true, ..
                                                    } => IconName::Folder,
                                                    RecentEntry::Known {
                                                        directory: false, ..
                                                    } => IconName::File,
                                                    RecentEntry::Legacy(_) => IconName::Clock,
                                                },
                                                None,
                                                Some(path.as_path()) == location,
                                                cx,
                                            )
                                            .ml_2()
                                            .cursor_pointer()
                                            .tooltip(move |window, cx| {
                                                gpui_kit::component::tooltip::Tooltip::new(
                                                    title.clone(),
                                                )
                                                .build(window, cx)
                                            })
                                            .on_click(
                                                cx.listener(move |this, _, window, cx| {
                                                    this.open_recent(path.clone(), window, cx);
                                                }),
                                            )
                                        }))
                                        .child(
                                            sidebar_row(
                                                "clear-recent",
                                                if recent.is_empty() {
                                                    "暂无记录"
                                                } else {
                                                    "清空记录"
                                                }
                                                .into(),
                                                IconName::Trash,
                                                None,
                                                false,
                                                cx,
                                            )
                                            .ml_2()
                                            .cursor_pointer()
                                            .on_click(
                                                cx.listener(|_, _, _, cx| Self::clear_recent(cx)),
                                            ),
                                        )
                                })
                        },
                    )
                    .when(cfg!(target_os = "linux"), |section| {
                        let owner = entity.clone();
                        section.child(
                            sidebar_row(
                                "sidebar-trash",
                                "回收站".to_owned(),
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
                                            "在新标签页打开",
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
                                .h_8()
                                .child(bookmark_drop_half(None, false, cx)),
                        )
                    }),
            )
            .child(
                section(cx)
                    .child(
                        h_flex()
                            .justify_between()
                            .px_1()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(cx.theme().muted_foreground)
                                    .child("标签"),
                            )
                            .child(icon_button("new-tag", IconName::Plus, "新建标签").on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.edit_tag(None, None, window, cx)
                                }),
                            )),
                    )
                    .children(tags),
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
            .w_full()
            .min_h_0()
            .flex_shrink_0()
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
        .h_8()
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
            "卸载中…"
        } else if volume.locked {
            "解锁中…"
        } else {
            "挂载中…"
        }
    } else if volume.locked {
        "已锁定"
    } else if !volume.mounted {
        "未挂载"
    } else {
        "已挂载"
    };
    // 界面用近似比例绘制占用条，百分比只显示整数。
    #[allow(clippy::cast_precision_loss)]
    let used = volume
        .usage
        .filter(|usage| operation.is_none() && usage.total > 0)
        .map(|usage| usage.used.min(usage.total) as f64 / usage.total as f64);
    let ratio = used.unwrap_or_default();
    let track = theme.sidebar.blend(theme.sidebar_foreground.opacity(0.045));
    let (filled, emphasis) = if active {
        (
            volume_usage_fill(theme.mode),
            sidebar_divider_color(theme.mode),
        )
    } else {
        (file_selection_color(theme.mode), theme.sidebar_foreground)
    };
    let selected_tint = emphasis.opacity(if active { 0.24 } else { 0. });
    let hover_tint = emphasis.opacity(if active { 0.30 } else { 0.09 });
    let background = volume_background(
        track.blend(selected_tint),
        filled.blend(selected_tint),
        ratio,
    );
    let hover_background =
        volume_background(track.blend(hover_tint), filled.blend(hover_tint), ratio);
    let label = if let Some(used) = used {
        format!("{}，{status}，已用 {:.0}%", volume.label, used * 100.)
    } else {
        format!("{}，{status}", volume.label)
    };
    let label = if active {
        format!("{label}，当前设备")
    } else {
        label
    };
    sidebar_row_base(
        SharedString::from(format!("volume-{}", volume.source)),
        icon,
        None,
        cx,
    )
    .bg(background)
    .hover(move |style| style.bg(hover_background))
    .role(Role::Button)
    .aria_label(label)
    .child(
        div()
            .flex_1()
            .min_w_0()
            .truncate()
            .when(active, StyledExt::font_semibold)
            .child(volume.label.clone()),
    )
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
    v_flex().gap_0p5().child(
        div()
            .mx_1()
            .mb_1()
            .h(px(1.))
            .bg(sidebar_divider_color(theme.mode)),
    )
}
