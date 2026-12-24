use gpui_kit::assets::IconName;
use gpui_kit::base::{Disableable as _, StyledExt as _};
use gpui_kit::component::button::Button;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Render, Role, Window, div, px, rgb};
use settings::config::context_menu::{ContextMenuConfig, ContextMenuLayout};

use super::Preferences;
use crate::app::context_menus::{MenuItem, MenuScope};
use crate::style::preferences_palette;

#[derive(Clone, Copy)]
struct MenuDrag {
    scope: MenuScope,
    item: MenuItem,
    index: usize,
}

impl Render for MenuDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (_, label, icon) = self.item.appearance();
        h_flex()
            .gap_2()
            .px_3()
            .py_2()
            .text_sm()
            .rounded_md()
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .child(Icon::new(icon).small())
            .child(label)
    }
}

impl Preferences {
    pub(super) fn context_menu_page(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let scope = self.menu_scope;
        let layout = self.draft.context_menus.get(scope.key());
        h_flex()
            .flex_1()
            .min_h_0()
            .items_stretch()
            .gap_4()
            .child(self.context_menu_navigation(cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .gap_3()
                    .child(
                        v_flex()
                            .id(format!("context-menu-items-{}", scope.key()))
                            .flex_1()
                            .min_h_0()
                            .child(
                                v_flex()
                                    .w_full()
                                    .rounded_md()
                                    .bg(cx.theme().popover)
                                    .border_1()
                                    .border_color(cx.theme().border)
                                    .py_1()
                                    .children(scope.ordered(layout).into_iter().enumerate().map(
                                        |(index, (item, _))| {
                                            self.context_menu_row(scope, item, index, cx)
                                        },
                                    )),
                            )
                            .overflow_y_scrollbar(),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .justify_end()
                            .gap_2()
                            .when(
                                !self.saving
                                    && self.draft.context_menus != self.baseline.context_menus,
                                |footer| {
                                    footer.child(
                                        Button::new("retry-context-menu-save")
                                            .small()
                                            .outline()
                                            .label(tr!("preferences.retry_save"))
                                            .disabled(self.busy())
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.save(window, cx)
                                            })),
                                    )
                                },
                            )
                            .child(
                                Button::new("reset-context-menu")
                                    .small()
                                    .outline()
                                    .label(tr!("preferences.restore_defaults"))
                                    .disabled(self.choosing_path)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.change_context_menus(window, cx, |menus| {
                                            menus.remove(scope.key());
                                        });
                                    })),
                            ),
                    ),
            )
    }

    fn context_menu_navigation(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let palette = preferences_palette(cx.theme().mode);
        let muted = cx.theme().muted_foreground;
        let section = |title| {
            div()
                .px_2()
                .pt_1()
                .pb_0p5()
                .text_xs()
                .font_semibold()
                .text_color(muted)
                .child(title)
        };
        let mut navigation = v_flex()
            .id("context-menu-navigation")
            .w(px(144.))
            .min_h_0()
            .flex_shrink_0()
            .gap_0p5()
            .rounded_lg()
            .border_1()
            .border_color(palette.border)
            .bg(palette.sidebar)
            .p_1p5()
            .child(section(tr!("preferences.file_area")));

        for scope in MenuScope::ALL.iter().copied().filter(|scope| {
            cfg!(target_os = "linux")
                || !matches!(
                    scope,
                    MenuScope::TrashEntry | MenuScope::TrashBackground | MenuScope::SidebarTrash
                )
        }) {
            if scope == MenuScope::SidebarBookmark {
                navigation = navigation
                    .child(
                        div()
                            .mx_2()
                            .my_1()
                            .border_t_1()
                            .border_color(palette.border),
                    )
                    .child(section(tr!("preferences.sidebar")));
            }
            let (key, label) = scope.appearance();
            let label = label
                .strip_prefix(tr!("preferences.sidebar"))
                .unwrap_or(label);
            let active = self.menu_scope == scope;
            let icon = match scope {
                MenuScope::File => IconName::File,
                MenuScope::Folder => IconName::Folder,
                MenuScope::Background => IconName::LayoutGrid,
                MenuScope::TrashEntry | MenuScope::SidebarTrash => IconName::Trash,
                MenuScope::TrashBackground => IconName::SquareDashed,
                MenuScope::SidebarBookmark => IconName::Bookmark,
                MenuScope::SidebarTag => IconName::Tag,
                MenuScope::SidebarDevice => IconName::HardDrive,
            };
            navigation = navigation.child(
                h_flex()
                    .id(format!("context-menu-scope-{key}"))
                    .role(Role::Tab)
                    .aria_selected(active)
                    .h(px(30.))
                    .flex_shrink_0()
                    .gap_2()
                    .px_2()
                    .rounded_md()
                    .text_sm()
                    .cursor_pointer()
                    .when(active, |row| {
                        row.bg(palette.selected)
                            .text_color(palette.selected_text)
                            .font_semibold()
                    })
                    .when(!active, |row| row.hover(|style| style.bg(palette.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.menu_scope = scope;
                        cx.notify();
                    }))
                    .child(Icon::new(icon).size(px(14.)).flex_shrink_0())
                    .child(div().truncate().child(label)),
            );
        }

        navigation.overflow_y_scrollbar()
    }

    fn change_context_menus(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        update: impl FnOnce(&mut ContextMenuConfig),
    ) {
        if self.choosing_path {
            return;
        }
        update(&mut self.draft.context_menus);
        if self.saving {
            cx.notify();
        } else {
            self.save(window, cx);
        }
    }

    fn context_menu_row(
        &self,
        scope: MenuScope,
        item: MenuItem,
        index: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (key, label, icon) = item.appearance();
        let visible = item.is_visible(self.draft.context_menus.get(scope.key()));
        let busy = self.choosing_path;
        let (muted, primary) = (cx.theme().muted_foreground, cx.theme().primary);
        let switch_color = rgb(if cx.theme().mode.is_dark() {
            0x767676
        } else {
            0x454340
        });
        h_flex()
            .id(format!("context-menu-row-{key}"))
            .items_center()
            .w_full()
            .gap_2()
            .px_3()
            .py_1()
            .drag_over::<MenuDrag>(move |style, drag, _, _| {
                if !busy && drag.scope == scope && drag.index != index {
                    if drag.index < index {
                        style.border_b_2().border_color(primary)
                    } else {
                        style.border_t_2().border_color(primary)
                    }
                } else {
                    style
                }
            })
            .on_drop(cx.listener(move |this, drag: &MenuDrag, window, cx| {
                if drag.scope == scope && this.menu_scope == scope && drag.item != item {
                    this.change_context_menus(window, cx, |menus| {
                        reorder(menus, scope, drag.item, item)
                    });
                }
            }))
            .child(
                div()
                    .id(format!("context-menu-grip-{key}"))
                    .flex()
                    .items_center()
                    .p_2()
                    .text_color(muted)
                    .when(!busy, |grip| {
                        grip.cursor_grab()
                            .on_drag(MenuDrag { scope, item, index }, |drag, _, _, cx| {
                                cx.new(|_| *drag)
                            })
                    })
                    .child(Icon::new(IconName::GripVertical).small()),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .text_sm()
                    .when(!visible, |row| row.text_color(muted))
                    .child(Icon::new(icon).small().flex_shrink_0())
                    .child(div().truncate().child(label)),
            )
            .child(
                Switch::new(format!("context-menu-enabled-{key}"))
                    .accessibility_label(label)
                    .color(switch_color)
                    .checked(visible)
                    .disabled(busy)
                    .on_change(cx.listener(move |this, enabled: &bool, window, cx| {
                        this.change_context_menus(window, cx, |menus| {
                            let hidden = &mut menus.entry(scope.key().into()).or_default().hidden;
                            if *enabled {
                                hidden.remove(key);
                            } else {
                                hidden.insert(key.into());
                            }
                        });
                    })),
            )
    }
}

fn reorder(config: &mut ContextMenuConfig, scope: MenuScope, source: MenuItem, target: MenuItem) {
    let layout = config.entry(scope.key().into()).or_default();
    let items = scope.ordered(Some(layout));
    let (Some(from), Some(to)) = (
        items.iter().position(|(item, _)| *item == source),
        items.iter().position(|(item, _)| *item == target),
    ) else {
        return;
    };
    let mut order: Vec<_> = items
        .iter()
        .map(|(item, _)| item.key().to_owned())
        .collect();
    let moved = order.remove(from);
    order.insert(to, moved);
    // 保留当前版本尚不认识的动作标识。
    order.extend(
        layout
            .order
            .iter()
            .filter(|key| !items.iter().any(|(item, _)| item.key() == *key))
            .cloned(),
    );
    layout.order = order;
}

pub(super) fn reconcile_save(
    draft: ContextMenuConfig,
    submitted: &ContextMenuConfig,
    saved: Option<&ContextMenuConfig>,
) -> ContextMenuConfig {
    let Some(saved) = saved else {
        // 保留已提交和等待提交的修改，失败提示持续到下一次保存。
        return draft;
    };
    let mut merged = saved.clone();
    merge_layouts(&draft, submitted, &mut merged);
    merged
}

pub(super) fn merge_layouts(
    draft: &ContextMenuConfig,
    baseline: &ContextMenuConfig,
    latest: &mut ContextMenuConfig,
) {
    let empty = ContextMenuLayout::default();
    for scope in MenuScope::ALL {
        let key = scope.key();
        let base = baseline.get(key).unwrap_or(&empty);
        let edited = draft.get(key).unwrap_or(&empty);
        if base == edited {
            continue;
        }
        let layout = latest.entry(key.into()).or_default();
        if base.order != edited.order {
            layout.order.clone_from(&edited.order);
        }
        for item in base.hidden.difference(&edited.hidden) {
            layout.hidden.remove(item);
        }
        layout
            .hidden
            .extend(edited.hidden.difference(&base.hidden).cloned());
        if *layout == empty {
            latest.remove(key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ContextMenuConfig, MenuItem, MenuScope, merge_layouts, reorder};

    #[test]
    fn drag_reorders_hidden_rows_without_changing_other_menus() {
        let mut config = ContextMenuConfig::default();
        let layout = config.entry("sidebar_tag".into()).or_default();
        layout.hidden.insert("edit_tag".into());
        layout.order.push("future_action".into());

        reorder(
            &mut config,
            MenuScope::SidebarTag,
            MenuItem::DeleteTag,
            MenuItem::NewTab,
        );
        let layout = &config["sidebar_tag"];
        let ordered = MenuScope::SidebarTag.ordered(Some(layout));
        assert_eq!(
            ordered.iter().map(|(item, _)| *item).collect::<Vec<_>>(),
            [MenuItem::DeleteTag, MenuItem::NewTab, MenuItem::EditTag],
        );
        assert_eq!(
            ordered
                .iter()
                .filter_map(|(item, _)| item.is_visible(Some(layout)).then_some(*item))
                .collect::<Vec<_>>(),
            [MenuItem::DeleteTag, MenuItem::NewTab],
        );
        assert!(layout.order.iter().any(|key| key == "future_action"));
        assert_eq!(
            MenuScope::SidebarTrash.ordered(None),
            [(MenuItem::NewTab, 0)]
        );
    }

    #[test]
    fn failed_save_keeps_both_submitted_and_later_edits() {
        let mut submitted = ContextMenuConfig::default();
        submitted
            .entry("file".into())
            .or_default()
            .hidden
            .insert("copy".into());
        let mut draft = submitted.clone();
        draft
            .entry("folder".into())
            .or_default()
            .hidden
            .insert("rename".into());

        assert_eq!(
            super::reconcile_save(draft.clone(), &submitted, None),
            draft
        );
        assert_eq!(
            super::reconcile_save(draft.clone(), &submitted, Some(&submitted)),
            draft
        );
    }

    #[test]
    fn saving_visibility_keeps_concurrent_order_and_visibility_edits() {
        let baseline = ContextMenuConfig::default();
        let mut latest = baseline.clone();
        let external = latest.entry("file".into()).or_default();
        external.order.push("properties".into());
        external.hidden.insert("bookmark".into());
        let mut draft = baseline.clone();
        draft
            .entry("file".into())
            .or_default()
            .hidden
            .insert("copy".into());

        merge_layouts(&draft, &baseline, &mut latest);
        let merged = &latest["file"];
        assert_eq!(merged.order, ["properties"]);
        assert!(merged.hidden.contains("bookmark") && merged.hidden.contains("copy"));

        merge_layouts(&ContextMenuConfig::default(), &latest.clone(), &mut latest);
        assert!(latest.is_empty());
    }
}
