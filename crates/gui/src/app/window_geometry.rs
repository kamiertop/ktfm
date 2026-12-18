//! 记住普通窗口和侧边栏尺寸，并在下次打开窗口时恢复。

use std::time::Duration;

use gpui_kit::{Context, Global, Task, Window, WindowBounds, px, size};
use settings::config::workspace::{WindowSize, Workspace};

use super::App;
use super::io_queue::IoQueue;
use crate::style::{MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH, WINDOW_HEIGHT, WINDOW_WIDTH};

const SAVE_DELAY: Duration = Duration::from_millis(400);

pub(super) fn startup_bounds(saved: Option<WindowSize>, cx: &gpui_kit::App) -> WindowBounds {
    let size = saved.and_then(WindowSize::sanitize).map_or_else(
        || size(WINDOW_WIDTH, WINDOW_HEIGHT),
        |saved| {
            size(
                px(saved.width).max(MIN_WINDOW_WIDTH),
                px(saved.height).max(MIN_WINDOW_HEIGHT),
            )
        },
    );
    // 上次退出时可能使用了尺寸更大的外接屏。
    let size = cx.primary_display().map_or(size, |display| {
        let area = display.visible_bounds().size;
        if area.width > px(0.) && area.height > px(0.) {
            size.min(&area)
        } else {
            size
        }
    });
    WindowBounds::centered(None, size, cx)
}

fn windowed_size(window: &Window) -> Option<WindowSize> {
    if window.is_maximized() || window.is_fullscreen() {
        return None;
    }
    let bounds = window.bounds().size;
    WindowSize {
        width: bounds.width.as_f32(),
        height: bounds.height.as_f32(),
    }
    .sanitize()
}

#[derive(Default)]
pub(super) struct GeometrySaver {
    pending: Option<WindowSize>,
    pending_sidebar_width: Option<f32>,
    timer: Option<Task<()>>,
}

impl Global for GeometrySaver {}

impl GeometrySaver {
    pub(super) fn observe(window: &mut Window, cx: &mut Context<App>) {
        let mut last = windowed_size(window);
        cx.observe_window_bounds(window, move |_, window, cx| {
            let Some(size) = windowed_size(window) else {
                return;
            };
            if last != Some(size) {
                last = Some(size);
                Self::schedule(size, cx);
            }
        })
        .detach();
    }

    fn schedule(size: WindowSize, cx: &mut gpui_kit::App) {
        cx.global_mut::<Self>().pending = Some(size);
        Self::schedule_write(cx);
    }

    pub(super) fn schedule_sidebar_width(width: f32, cx: &mut gpui_kit::App) {
        cx.global_mut::<Self>().pending_sidebar_width = Some(width);
        Self::schedule_write(cx);
    }

    fn schedule_write(cx: &mut gpui_kit::App) {
        let executor = cx.background_executor().clone();
        let timer = cx.spawn(async move |cx| {
            executor.timer(SAVE_DELAY).await;
            cx.update(Self::submit_pending);
        });
        // 多个窗口共用同一个延迟写入任务，合并窗口和侧栏尺寸变更。
        cx.global_mut::<Self>().timer = Some(timer);
    }

    pub(super) fn flush(cx: &mut gpui_kit::App) {
        cx.global_mut::<Self>().timer.take();
        Self::submit_pending(cx);
    }

    fn submit_pending(cx: &mut gpui_kit::App) {
        let size = cx.global_mut::<Self>().pending.take();
        let sidebar_width = cx.global_mut::<Self>().pending_sidebar_width.take();
        if size.is_none() && sidebar_width.is_none() {
            return;
        }
        let queued = cx.global::<IoQueue>().enqueue(move || {
            if let Err(error) = Workspace::update(|workspace| {
                if let Some(size) = size {
                    workspace.window_size = Some(size);
                }
                if let Some(width) = sidebar_width {
                    workspace.sidebar_width = Some(width);
                }
            }) {
                tracing::warn!(%error, "无法保存窗口和侧边栏尺寸");
            }
        });
        if !queued {
            tracing::warn!("存储线程已停止，无法保存窗口大小");
        }
    }
}
