//! 关闭包含运行中终端的窗格或标签页时的确认弹窗，与删除确认框风格及键盘导航保持一致。

use gpui_kit::assets::IconName;
use gpui_kit::base::Dialog;
use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, FocusableExt as _, Icon, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    Context, Div, FocusHandle, FontWeight, Window, black, div, px, relative, rgb, white,
};
use uuid::Uuid;

use super::App;
use super::keymap::{FocusTrashCancel, FocusTrashDelete, SwitchTrashConfirmationButton};
use crate::components::popup_surface;

pub(super) enum TerminalCloseTarget {
    Pane {
        index: usize,
        focused: Uuid,
        target_id: Uuid,
    },
    Tab {
        id: Uuid,
        panes: Vec<Uuid>,
    },
}

pub(super) struct TerminalCloseConfirmation {
    target: TerminalCloseTarget,
    focus: FocusHandle,
    cancel_focus: FocusHandle,
    confirm_focus: FocusHandle,
}

impl App {
    pub(super) fn prompt_close_terminal(
        &mut self,
        target: TerminalCloseTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.terminal_close.is_some() {
            return;
        }
        let focus = cx.focus_handle();
        let cancel_focus = cx.focus_handle();
        let confirm_focus = cx.focus_handle();
        window.focus(&cancel_focus, cx);
        self.terminal_close = Some(TerminalCloseConfirmation {
            target,
            focus,
            cancel_focus,
            confirm_focus,
        });
        cx.notify();
    }

    fn close_terminal_confirmation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.terminal_close = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    fn submit_terminal_confirmation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(confirmation) = self.terminal_close.take() else {
            return;
        };
        window.focus(&self.focus, cx);
        match confirmation.target {
            TerminalCloseTarget::Pane {
                index,
                focused,
                target_id,
            } => {
                // 等待确认期间可能切换标签或改变布局，不能关闭新出现的窗格。
                if self.pane_changes_allowed()
                    && self.tab().focused_pane().id == focused
                    && self
                        .tab()
                        .panes
                        .get(index)
                        .is_some_and(|pane| pane.id == target_id)
                {
                    self.remove_pane(index, window, cx);
                }
            }
            TerminalCloseTarget::Tab { id, panes } => {
                // 等待期间可能重排标签页或切换到具有相同标签 ID 的工作区。
                if self.tabs.len() > 1
                    && self.pane_changes_allowed()
                    && let Some(index) = self.tabs.iter().position(|tab| {
                        tab.id == id
                            && tab
                                .panes
                                .iter()
                                .map(|pane| pane.id)
                                .eq(panes.iter().copied())
                    })
                {
                    self.close_confirmed_tab(index, window, cx);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn terminal_close_dialog(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let confirmation = self.terminal_close.as_ref()?;
        let (title, message, confirm_label) = match confirmation.target {
            TerminalCloseTarget::Pane { .. } => (
                tr!("pane.close_pane_and_terminal"),
                tr!("pane.closing_this_pane_may_interrupt_tasks"),
                tr!("pane.close_pane_and_terminal_dialog"),
            ),
            TerminalCloseTarget::Tab { .. } => (
                tr!("tab.close_tab_and_terminal"),
                tr!("tab.closing_this_tab_may_interrupt_tasks"),
                tr!("tab.close_tab_and_terminal_dialog"),
            ),
        };
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let button_border = theme.popover_foreground.opacity(0.35);
        let button_text = theme.foreground;
        let cancel_fill = black();
        let cancel_style = ButtonCustomVariant::new(cx)
            .foreground(white())
            .hover(cancel_fill)
            .active(cancel_fill);
        let confirm_fill = rgb(0xb4_23_36);
        let confirm_style = ButtonCustomVariant::new(cx)
            .foreground(white())
            .hover(rgb(0xa3_1f_31).into())
            .active(rgb(0x8f_1b_2b).into());

        let header = h_flex()
            .items_start()
            .gap_3p5()
            .child(
                div()
                    .w(px(40.))
                    .h(px(40.))
                    .flex_shrink_0()
                    .rounded(px(12.))
                    .bg(confirm_fill.opacity(0.12))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size(px(20.))
                            .text_color(confirm_fill),
                    ),
            )
            .child(
                v_flex()
                    .min_w_0()
                    .flex_1()
                    .gap_1p5()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(div().text_sm().text_color(muted).child(message)),
            );

        let buttons = h_flex()
            .justify_end()
            .gap_3()
            .child(
                Button::new("cancel-terminal-close")
                    .label(tr!("task.cancel"))
                    .outline()
                    .focus_ring(false)
                    .track_focus(&confirmation.cancel_focus)
                    .min_w(px(112.))
                    .min_h(px(38.))
                    .rounded(px(9.))
                    .border_1()
                    .border_color(button_border)
                    .when(confirmation.cancel_focus.is_focused(window), |button| {
                        button.custom(cancel_style).bg(cancel_fill)
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_terminal_confirmation(window, cx);
                    })),
            )
            .child(
                Button::new("confirm-terminal-close")
                    .label(confirm_label)
                    .outline()
                    .custom(confirm_style)
                    .focus_ring(false)
                    .track_focus(&confirmation.confirm_focus)
                    .min_w(px(128.))
                    .min_h(px(38.))
                    .rounded(px(9.))
                    .border_1()
                    .border_color(button_border)
                    .when_else(
                        confirmation.confirm_focus.is_focused(window),
                        |button| button.bg(confirm_fill),
                        |button| button.text_color(button_text),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.submit_terminal_confirmation(window, cx);
                    })),
            );

        let card = popup_surface("terminal-close-confirmation", cx)
            .w(px(460.))
            .max_w(relative(0.9))
            .rounded(px(18.))
            .p_6()
            .occlude()
            .child(v_flex().gap_5().child(header).child(buttons));

        let owner = cx.weak_entity();
        let submit = owner.clone();
        let cancel_focus = confirmation.cancel_focus.clone();
        let confirm_focus = confirmation.confirm_focus.clone();
        let dialog = Dialog::new(cx)
            .focus_handle(confirmation.focus.clone())
            .accessibility_label(title)
            .on_ok(move |_, window, cx| {
                if cancel_focus.is_focused(window) {
                    return true;
                }
                if confirm_focus.is_focused(window) {
                    let _ = submit.update(cx, |this, cx| {
                        this.submit_terminal_confirmation(window, cx);
                    });
                }
                false
            })
            .on_open_change(move |open, _, window, cx| {
                if !open {
                    let _ =
                        owner.update(cx, |this, cx| this.close_terminal_confirmation(window, cx));
                }
            })
            .backdrop(div().size_full().bg(black().opacity(0.35)).occlude())
            .popup(card);

        Some(
            div()
                .key_context("TerminalCloseConfirmation")
                .on_action(
                    cx.listener(|this, _: &SwitchTrashConfirmationButton, window, cx| {
                        if let Some(confirmation) = &this.terminal_close {
                            if confirmation.cancel_focus.is_focused(window) {
                                window.focus(&confirmation.confirm_focus, cx);
                            } else {
                                window.focus(&confirmation.cancel_focus, cx);
                            }
                            cx.notify();
                        }
                    }),
                )
                .on_action(cx.listener(|this, _: &FocusTrashCancel, window, cx| {
                    if let Some(confirmation) = &this.terminal_close {
                        window.focus(&confirmation.cancel_focus, cx);
                        cx.notify();
                    }
                }))
                .on_action(cx.listener(|this, _: &FocusTrashDelete, window, cx| {
                    if let Some(confirmation) = &this.terminal_close {
                        window.focus(&confirmation.confirm_focus, cx);
                        cx.notify();
                    }
                }))
                .child(dialog),
        )
    }
}
