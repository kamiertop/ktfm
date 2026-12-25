mod display;
mod input;
mod session;

use std::cell::Cell;
use std::path::PathBuf;

use alacritty_terminal::grid::Scroll;
use alacritty_terminal::index::{Column, Line, Point as GridPoint, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::TermMode;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, AppContext, ClipboardItem, CursorStyle, DragMoveEvent, ElementInputHandler, Entity,
    FocusHandle, Font, KeyDownEvent, Keystroke, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollDelta, ScrollEvent, SharedString,
    WeakEntity, Window, canvas, div, px, rgb,
};
use uuid::Uuid;

use settings::config::terminal::{DEFAULT_BACKGROUND, DEFAULT_FONT_SIZE, FONT_SIZE_RANGE};

use super::App;
use super::keymap::{TerminalCopy, TerminalPaste};
use super::preferences::ActivePreferences;
use crate::model::home_directory;
use display::Metrics;
pub(super) use display::default_terminal_font_family;
use session::Session;

pub(super) fn parse_background(value: &str) -> Option<u32> {
    if value.len() != 7 || !value.starts_with('#') {
        return None;
    }
    let color = hex_color::HexColor::parse_rgb(value).ok()?;
    Some(u32::from_be_bytes([0, color.r, color.g, color.b]))
}

fn terminal_background(value: &str) -> u32 {
    parse_background(value.trim()).unwrap_or_else(|| {
        parse_background(DEFAULT_BACKGROUND).expect("默认终端背景色应为 #RRGGBB")
    })
}

const DEFAULT_HEIGHT: Pixels = px(264.);
const MIN_HEIGHT: Pixels = px(112.);
const HANDLE_HEIGHT: Pixels = px(6.);

pub(super) struct PaneTerminal {
    view: Option<Entity<TerminalView>>,
    visible: bool,
    height: Pixels,
}

impl PaneTerminal {
    pub(super) fn is_running(&self, cx: &Context<App>) -> bool {
        self.view
            .as_ref()
            .and_then(|view| view.read(cx).session.as_ref())
            .is_some_and(|session| session.status.is_none())
    }

    pub(super) fn has_running_command(&self, cx: &Context<App>) -> bool {
        self.view
            .as_ref()
            .and_then(|view| view.read(cx).session.as_ref())
            .is_some_and(Session::has_running_command)
    }
}

impl Default for PaneTerminal {
    fn default() -> Self {
        Self {
            view: None,
            visible: false,
            height: DEFAULT_HEIGHT,
        }
    }
}

pub(super) struct TerminalResize {
    pane: Uuid,
    offset: Cell<Pixels>,
}

struct ResizePreview;

impl Render for ResizePreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl App {
    pub(super) fn embedded_terminal_visible(&self) -> bool {
        let pane = self.pane();
        pane.terminal.visible
    }

    pub(super) fn toggle_embedded_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.embedded_terminal_visible() {
            self.hide_embedded_terminal(window, cx);
        } else {
            self.show_embedded_terminal(window, cx);
        }
    }

    fn show_embedded_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let directory = self
            .location()
            .map(ToOwned::to_owned)
            .or_else(home_directory);
        let owner = cx.weak_entity();
        let pane = self.pane_mut();
        let terminal = &mut pane.terminal;
        if !terminal.is_running(cx) {
            terminal.view = Some(cx.new(|cx| TerminalView::new(directory, owner, window, cx)));
        }
        if let Some(view) = &terminal.view {
            window.focus(&view.read(cx).focus.clone(), cx);
        }
        terminal.visible = true;
        cx.notify();
    }

    fn hide_embedded_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.pane_mut();
        pane.terminal.visible = false;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn resize_embedded_terminal(
        &mut self,
        event: &DragMoveEvent<TerminalResize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.pane_mut();

        let drag = event.drag(cx);
        if pane.id == drag.pane && pane.terminal.visible {
            let maximum = max_height(event.bounds.size.height);
            pane.terminal.height = (event.bounds.bottom() - event.event.position.y
                + drag.offset.get())
            .clamp(MIN_HEIGHT.min(maximum), maximum);
            cx.notify();
        }
    }

    pub(super) fn embedded_terminal_panel(&self, pane_height: Pixels) -> Option<AnyElement> {
        let pane = self.pane();
        let view = pane
            .terminal
            .view
            .clone()
            .filter(|_| pane.terminal.visible)?;
        let height = pane.terminal.height.min(max_height(pane_height));
        let drag = TerminalResize {
            pane: pane.id,
            offset: Cell::new(HANDLE_HEIGHT / 2.),
        };
        Some(
            v_flex()
                .h(height)
                .flex_shrink_0()
                .overflow_hidden()
                .child(
                    div()
                        .id("terminal-resize")
                        .h(HANDLE_HEIGHT)
                        .flex_shrink_0()
                        .bg(rgb(0x292f3b))
                        .hover(|style| style.bg(rgb(0x6590cf)))
                        .cursor(CursorStyle::ResizeUpDown)
                        .on_drag(drag, |drag, offset, _, cx| {
                            drag.offset.set(offset.y.clamp(px(0.), HANDLE_HEIGHT));
                            cx.new(|_| ResizePreview)
                        }),
                )
                .child(view)
                .into_any_element(),
        )
    }
}

fn max_height(height: Pixels) -> Pixels {
    (height * 0.75).min((height - px(180.)).max(height * 0.4))
}

struct TerminalView {
    owner: WeakEntity<App>,
    focus: FocusHandle,
    session: Option<Session>,
    error: Option<String>,
    metrics: Option<Metrics>,
    font: Font,
    selecting: bool,
    composing: String,
    scroll_remainder: f32,
}

impl TerminalView {
    fn new(
        directory: Option<PathBuf>,
        owner: WeakEntity<App>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        cx.on_focus_out(&focus, window, |view, _, _, cx| {
            view.composing.clear();
            view.selecting = false;
            cx.notify();
        })
        .detach();
        cx.observe_global::<ActivePreferences>(|view, cx| {
            view.font = display::terminal_font(cx);
            if let Some(session) = &mut view.session {
                let config = &cx.global::<ActivePreferences>().0.terminal;
                session.set_cursor_shape(config.cursor_shape);
            }
            cx.notify();
        })
        .detach();
        let (session, error) = match Session::start(directory, cx) {
            Ok(session) => (Some(session), None),
            Err(error) => (
                None,
                Some(tr!(
                    "terminal.could_not_start_embedded_terminal",
                    error = format!("{:#}", error)
                )),
            ),
        };
        Self {
            owner,
            focus,
            session,
            error,
            metrics: None,
            font: display::terminal_font(cx),
            selecting: false,
            composing: String::new(),
            scroll_remainder: 0.,
        }
    }

    fn select(
        &mut self,
        position: Point<Pixels>,
        kind: Option<SelectionType>,
        cx: &mut Context<Self>,
    ) {
        let (Some(metrics), Some(session)) = (&self.metrics, &self.session) else {
            return;
        };
        let local = position - metrics.bounds.origin;
        let column =
            (local.x / metrics.cell.width).clamp(0., f32::from(metrics.size.columns) - 0.01);
        let row = (local.y / metrics.cell.height).clamp(0., f32::from(metrics.size.rows) - 1.);
        let side = if column.fract() < 0.5 {
            Side::Left
        } else {
            Side::Right
        };
        let mut term = session.grid.lock();
        // 鼠标坐标已限制在 PTY 的行列范围内；滚动偏移受历史行数上限约束。
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_possible_wrap,
            clippy::cast_sign_loss
        )]
        let point = GridPoint::new(
            Line(row.floor() as i32 - term.grid().display_offset() as i32),
            Column(column.floor() as usize),
        );
        if let Some(kind) = kind {
            term.selection = Some(Selection::new(kind, point, side));
        } else if let Some(selection) = &mut term.selection {
            selection.update(point, side);
        }
        cx.notify();
    }

    fn send_input(&mut self, bytes: impl Into<Vec<u8>>, cx: &mut Context<Self>) {
        if let Some(session) = self
            .session
            .as_ref()
            .filter(|session| session.status.is_none())
        {
            let mut term = session.grid.lock();
            term.selection = None;
            term.scroll_display(Scroll::Bottom);
            drop(term);
            session.write(bytes);
            cx.notify();
        }
    }

    /// 复制选区。选区为空时不拦截按键，让 ctrl-c 等继续传给终端
    /// 编码为中断信号。
    fn copy_selection(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let text = session.grid.lock().selection_to_string();
        if let Some(text) = text.filter(|text| !text.is_empty()) {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            cx.stop_propagation();
        }
    }

    /// 粘贴剪贴板；会话已退出时只拦截按键不发送。
    fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let mode = *session.grid.lock().mode();
            let text = if mode.contains(TermMode::BRACKETED_PASTE) {
                format!(
                    "\x1b[200~{}\x1b[201~",
                    text.replace(['\x1b', '\u{009b}'], "")
                )
            } else {
                text.replace("\r\n", "\r").replace('\n', "\r")
            };
            self.send_input(text, cx);
        }
        cx.stop_propagation();
    }

    fn key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let key = &event.keystroke;
        let modifiers = key.modifiers;
        let Some(session) = self.session.as_ref() else {
            return;
        };
        if modifiers.platform || modifiers.function {
            return;
        }
        // 普通文本走系统输入处理器，控制键与快捷键由终端编码。
        let plain_text = modifiers.is_subset_of(&Modifiers::shift())
            && key
                .key_char
                .as_ref()
                .is_some_and(|text| !text.chars().any(char::is_control))
            && !matches!(
                key.key.as_str(),
                "enter" | "tab" | "backspace" | "escape" | "delete"
            );
        if plain_text {
            return;
        }
        let mode = *session.grid.lock().mode();
        if let Some(input) = terminal_key(key, mode) {
            self.send_input(input, cx);
            cx.stop_propagation();
        }
    }
}

impl Render for TerminalView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity();
        let config = &cx.global::<ActivePreferences>().0.terminal;
        let background = terminal_background(&config.background);
        let font_size = config.font_size;
        let font_size = px(if font_size.is_finite() {
            font_size.clamp(*FONT_SIZE_RANGE.start(), *FONT_SIZE_RANGE.end())
        } else {
            DEFAULT_FONT_SIZE
        });
        let font = self.font.clone();
        let prepaint = entity.downgrade();
        let paint = prepaint.clone();
        let status = self
            .error
            .clone()
            .or_else(|| self.session.as_ref()?.status.clone());
        let body = div()
            .id("embedded-terminal")
            .key_context("EmbeddedTerminal")
            .track_focus(&self.focus)
            .flex_1()
            .min_h_0()
            .min_w_0()
            .bg(rgb(background))
            .px_2()
            .py_1()
            .overflow_hidden()
            .cursor(CursorStyle::IBeam)
            .on_key_down(cx.listener(Self::key_down))
            .on_action(cx.listener(|this, _: &TerminalCopy, _, cx| this.copy_selection(cx)))
            .on_action(cx.listener(|this, _: &TerminalPaste, _, cx| this.paste_clipboard(cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.selecting = true;
                    let kind = match event.click_count {
                        1 => SelectionType::Simple,
                        2 => SelectionType::Semantic,
                        _ => SelectionType::Lines,
                    };
                    this.select(event.position, Some(kind), cx);
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if this.selecting && event.pressed_button == Some(MouseButton::Left) {
                    this.select(event.position, None, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| this.selecting = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| this.selecting = false),
            )
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                if let (Some(session), Some(metrics)) = (&this.session, &this.metrics) {
                    this.scroll_remainder += match event.delta {
                        ScrollDelta::Lines(delta) => delta.y * 3.,
                        ScrollDelta::Pixels(delta) => delta.y / metrics.cell.height,
                        ScrollDelta::Pages(delta) => delta.y * f32::from(metrics.size.rows),
                    };
                    // 整行立即滚动，小数部分留给下一次事件。
                    #[allow(clippy::cast_possible_truncation)]
                    let lines = this.scroll_remainder as i32;
                    #[allow(clippy::cast_precision_loss)]
                    let consumed = lines as f32;
                    this.scroll_remainder -= consumed;
                    if lines != 0 {
                        session.grid.lock().scroll_display(Scroll::Delta(lines));
                        cx.notify();
                    }
                    cx.stop_propagation();
                }
            }))
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let _ = prepaint.update(cx, |view, _| {
                            let metrics = Metrics::new(bounds, font, font_size, background, window);
                            if let Some(session) = &mut view.session {
                                session.resize(metrics.size);
                            }
                            view.metrics = Some(metrics);
                        });
                    },
                    move |_, (), window, cx| {
                        let Some(view) = paint.upgrade() else { return };
                        let view = view.read(cx);
                        if let (Some(metrics), Some(session)) = (&view.metrics, &view.session) {
                            let metrics = metrics.clone();
                            let grid = session.grid.clone();
                            let running = session.status.is_none();
                            let focus = view.focus.clone();
                            let focused = focus.is_focused(window);
                            let composing = if focused {
                                view.composing.clone()
                            } else {
                                String::new()
                            };
                            if running && focused {
                                window.handle_input(
                                    &focus,
                                    ElementInputHandler::new(metrics.bounds, entity),
                                    cx,
                                );
                            }
                            metrics.paint(&grid, running, focused, &composing, window, cx);
                        }
                    },
                )
                .size_full(),
            )
            .when_some(status, |panel, status| {
                panel.relative().child(
                    div()
                        .absolute()
                        .right_2()
                        .bottom_1()
                        .px_2()
                        .rounded_sm()
                        .bg(rgb(0x292f3b))
                        .text_sm()
                        .text_color(rgb(0xe6e9ef))
                        .child(status),
                )
            });
        let title = self.session.as_ref().map_or_else(
            || SharedString::from(tr!("terminal.terminal")),
            |session| session.title.clone(),
        );
        let owner = self.owner.clone();
        v_flex()
            .flex_1()
            .min_h_0()
            .child(
                h_flex()
                    .h(px(28.))
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_2()
                    .bg(rgb(0x202530))
                    .text_color(rgb(0xd1d8e4))
                    .child(div().min_w_0().truncate().text_sm().child(title))
                    .child(
                        div()
                            .id("hide-terminal")
                            .flex_shrink_0()
                            .cursor_pointer()
                            .p_1()
                            .rounded_sm()
                            .hover(|style| style.bg(rgb(0x353d4d)))
                            .child(Icon::new(IconName::X).size(px(14.)))
                            .on_click(move |_, window, cx| {
                                let _ = owner
                                    .update(cx, |app, cx| app.hide_embedded_terminal(window, cx));
                            }),
                    ),
            )
            .child(body)
    }
}

fn terminal_key(key: &Keystroke, mode: TermMode) -> Option<Vec<u8>> {
    let modifiers = key.modifiers;
    let name = key.key.as_str();
    let modifier_code = 1
        + u8::from(modifiers.shift)
        + 2 * u8::from(modifiers.alt)
        + 4 * u8::from(modifiers.control);
    let cursor = match name {
        "up" => Some('A'),
        "down" => Some('B'),
        "right" => Some('C'),
        "left" => Some('D'),
        "home" => Some('H'),
        "end" => Some('F'),
        _ => None,
    };
    if let Some(cursor) = cursor {
        return Some(
            if modifier_code > 1 {
                format!("\x1b[1;{modifier_code}{cursor}")
            } else if mode.contains(TermMode::APP_CURSOR) {
                format!("\x1bO{cursor}")
            } else {
                format!("\x1b[{cursor}")
            }
            .into_bytes(),
        );
    }
    if let Some(number) = match name {
        "insert" => Some(2),
        "delete" => Some(3),
        "pageup" => Some(5),
        "pagedown" => Some(6),
        "f5" => Some(15),
        "f6" => Some(17),
        "f7" => Some(18),
        "f8" => Some(19),
        "f9" => Some(20),
        "f10" => Some(21),
        "f11" => Some(23),
        "f12" => Some(24),
        _ => None,
    } {
        return Some(
            if modifier_code > 1 {
                format!("\x1b[{number};{modifier_code}~")
            } else {
                format!("\x1b[{number}~")
            }
            .into_bytes(),
        );
    }
    if let Some(function) = match name {
        "f1" => Some('P'),
        "f2" => Some('Q'),
        "f3" => Some('R'),
        "f4" => Some('S'),
        _ => None,
    } {
        return Some(
            if modifier_code > 1 {
                format!("\x1b[1;{modifier_code}{function}")
            } else {
                format!("\x1bO{function}")
            }
            .into_bytes(),
        );
    }
    let mut bytes = match name {
        "enter" => vec![b'\r'],
        "escape" => vec![0x1b],
        "backspace" => vec![if modifiers.control { 8 } else { 127 }],
        "tab" if modifiers.shift => b"\x1b[Z".to_vec(),
        "tab" => vec![b'\t'],
        _ if modifiers.control => match name.as_bytes() {
            [letter @ b'a'..=b'z'] => vec![letter & 0x1f],
            [b'@' | b' '] | b"space" => vec![0],
            [letter @ (b'[' | b'\\' | b']' | b'^' | b'_')] => vec![letter & 0x1f],
            [b'?'] => vec![127],
            _ => return None,
        },
        _ => key.key_char.as_ref()?.as_bytes().to_vec(),
    };
    if modifiers.alt {
        bytes.insert(0, 0x1b);
    }
    Some(bytes)
}

#[cfg(test)]
mod tests {
    use super::terminal_key;
    use alacritty_terminal::term::TermMode;
    use gpui_kit::Keystroke;

    #[test]
    fn control_c_encodes_interrupt_for_the_terminal() {
        let control_c = Keystroke::parse("ctrl-c").unwrap();
        assert_eq!(terminal_key(&control_c, TermMode::empty()), Some(vec![3]));
    }
}
