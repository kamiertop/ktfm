use super::{App, TabSeed};
use gpui_kit::base::StyledExt as _;
use gpui_kit::component::ActiveTheme;
use gpui_kit::prelude::*;
use gpui_kit::{
    AppContext, Bounds, Entity, MouseButton, MouseUpEvent, Pixels, Point, Render, SharedString,
    Window, WindowId, anchored, div, point, px,
};
use std::time::Duration;
use uuid::Uuid;

#[derive(Clone, Copy)]
pub(in crate::app) enum PageDrag {
    Pane(Uuid),
    Tab(Uuid),
}

pub(in crate::app) struct PageDragPreview {
    label: SharedString,
    source: WindowId,
}

fn outside_window(position: Point<Pixels>, window: &Window) -> bool {
    outside_viewport(position, window.viewport_size())
}

fn outside_viewport(position: Point<Pixels>, size: gpui_kit::Size<Pixels>) -> bool {
    !(Bounds {
        origin: Point::default(),
        size,
    })
    .contains(&position)
}

impl Render for PageDragPreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cursor = window.mouse_position();
        let outside = outside_window(cursor, window);
        if window.window_handle().window_id() != self.source {
            return div().into_any_element();
        }
        let position = if outside {
            cursor
        } else {
            cursor + point(px(12.), px(12.))
        };
        let theme = cx.theme();
        // 用窗口坐标定位预览，拖出时把提示留在靠近鼠标的窗口边缘。
        anchored()
            .position(position)
            .snap_to_window_with_margin(px(12.))
            .child(
                div()
                    .max_w(px(240.))
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(if outside { theme.primary } else { theme.border })
                    .bg(theme.popover)
                    .text_color(theme.popover_foreground)
                    .shadow_md()
                    .text_sm()
                    .child(div().truncate().child(self.label.clone()))
                    .when(outside, |preview| {
                        preview.child(
                            div()
                                .mt_1()
                                .font_semibold()
                                .child(tr!("tab.release_to_open_a_new_window")),
                        )
                    }),
            )
            .into_any_element()
    }
}

impl App {
    pub(in crate::app) fn page_drag_preview(
        label: SharedString,
        cx: &Context<Self>,
    ) -> impl Fn(
        &PageDrag,
        Point<Pixels>,
        &mut Window,
        &mut gpui_kit::App,
    ) -> Entity<PageDragPreview>
    + use<> {
        let owner = cx.weak_entity();
        move |drag, _, window, cx| {
            let _ = owner.update(cx, |app, _| app.page_drag = Some(*drag));
            let source = window.window_handle().window_id();
            cx.new(|_| PageDragPreview {
                label: label.clone(),
                source,
            })
        }
    }

    pub(in crate::app) fn finish_page_drag(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left {
            return;
        }
        self.tab_hover = None;
        let Some(drag) = self.page_drag.take() else {
            return;
        };
        if !cx.has_active_drag()
            || !self.pane_changes_allowed()
            || !outside_window(event.position, window)
        {
            return;
        }
        let (seed, source) = match drag {
            PageDrag::Tab(id) => {
                let Some(tab) = self.tabs.iter().find(|tab| tab.id == id) else {
                    return;
                };
                // 终端实体绑定原窗口，保留带终端的源标签，避免结束运行中的会话。
                let movable =
                    !tab.pinned && !tab.panes.iter().any(|pane| pane.terminal.is_running(cx));
                (tab.copy_for_window(), movable.then_some(id))
            }
            PageDrag::Pane(id) => {
                let Some(pane) = self.tab().panes.iter().find(|pane| pane.id == id) else {
                    return;
                };
                (TabSeed::from_pane(pane), None)
            }
        };
        let request = self.open_tab_window(seed, cx);
        cx.spawn_in(window, async move |owner, cx| {
            let result = request.await;
            let _ = owner.update_in(cx, |app, window, cx| match result {
                Ok(_) => {
                    if let Some(id) = source
                        && let Some(index) = app.tabs.iter().position(|tab| tab.id == id)
                        && !app.tabs[index].pinned
                        && !app.tabs[index]
                            .panes
                            .iter()
                            .any(|pane| pane.terminal.is_running(cx))
                    {
                        app.remove_tab(index, window, cx);
                    }
                }
                Err(error) => {
                    app.workspace_error = Some(tr!("tab.could_not_open_new_window", error = error));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn hover_tab(
        &mut self,
        id: Uuid,
        bounds: Bounds<Pixels>,
        window: &Window,
        cx: &Context<Self>,
    ) {
        if !bounds.contains(&window.mouse_position()) {
            if self
                .tab_hover
                .as_ref()
                .is_some_and(|(target, _)| *target == id)
            {
                self.tab_hover = None;
            }
            return;
        }
        if self.tab().id == id
            || self
                .tab_hover
                .as_ref()
                .is_some_and(|(target, _)| *target == id)
        {
            return;
        }
        let timer = cx.background_executor().timer(Duration::from_millis(550));
        let task = cx.spawn_in(window, async move |owner, cx| {
            timer.await;
            let _ = owner.update_in(cx, |app, window, cx| {
                if cx.has_active_drag()
                    && bounds.contains(&window.mouse_position())
                    && let Some(index) = app.tabs.iter().position(|tab| tab.id == id)
                {
                    app.switch_tab(index, window, cx);
                }
            });
        });
        self.tab_hover = Some((id, task));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn drag_uses_window_local_logical_coordinates() {
        use gpui_kit::{point, px, size};
        let area = size(px(1000.), px(700.));
        for (x, y, outside) in [
            (0.5, 1.25, false),
            (999.75, 699.75, false),
            (-0.25, 10., true),
            (1000.5, 0., true),
            (10., 701., true),
        ] {
            assert_eq!(super::outside_viewport(point(px(x), px(y)), area), outside);
        }
    }
}
