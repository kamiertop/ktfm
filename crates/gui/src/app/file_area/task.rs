//! 文件区内的任务卡片，显示任务状态并提供取消入口。

use daemon::files::TransferMode;
use daemon::job::JobKind;
use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::progress::Progress;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{FontWeight, Pixels, div, px, relative};

use super::App;
use crate::app::file_operations::RunningFileJob;
use crate::components::popup_surface;

impl App {
    pub(super) fn file_task_widget(
        &self,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let tab = self.pane().active_tab_id();
        let active_pane = self.pane_target == self.active_pane;
        let mut tasks = self
            .file_jobs
            .iter()
            .filter(|task| {
                task.tab_id == tab
                    || (active_pane
                        && !self
                            .panes
                            .iter()
                            .any(|pane| pane.tabs.iter().any(|tab| tab.id == task.tab_id)))
            })
            .peekable();
        tasks.peek()?;
        Some(
            popup_surface("file-task-widget", cx)
                .absolute()
                .right(px(12.))
                .bottom(relative(1.))
                .mb_2()
                .w((width - px(24.)).clamp(px(0.), px(266.)))
                .occlude()
                .child(
                    v_flex()
                        .max_h(px(256.))
                        .gap_3()
                        .p_3()
                        .children(tasks.map(|task| task_row(task, cx)))
                        .overflow_y_scrollbar(),
                ),
        )
    }
}

fn task_row(task: &RunningFileJob, cx: &mut Context<App>) -> impl IntoElement + use<> {
    let cancelling = task.control.is_cancelled();
    let label = if cancelling {
        "正在取消…"
    } else {
        task_label(task.kind)
    };
    let percent = task.control.progress().map(|(completed, total)| {
        // 只有发布完成才算成功，任务执行期间最多显示到 99%。
        u8::try_from((u128::from(completed) * 100 / u128::from(total)).min(99)).unwrap_or(99)
    });

    let control = task.control.clone();
    let muted = cx.theme().muted_foreground;
    v_flex()
        .id(("file-task-row", task.id))
        .flex_shrink_0()
        .gap_1()
        .child(
            h_flex()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label),
                )
                .when_some(percent.filter(|_| !cancelling), |row, value| {
                    row.child(div().text_xs().text_color(muted).child(format!("{value}%")))
                })
                .when(task.kind.can_cancel(), |row| {
                    row.child(
                        Button::new("cancel-file-task")
                            .small()
                            .label("取消")
                            .disabled(cancelling)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                control.cancel();
                                cx.notify();
                            })),
                    )
                }),
        )
        .when_some(task.name.clone(), |row, name| {
            row.child(div().truncate().text_xs().text_color(muted).child(name))
        })
        .child(
            Progress::new("file-task-progress")
                .xsmall()
                .accessibility_label(label)
                .loading(percent.is_none() || cancelling)
                .value(f32::from(percent.unwrap_or(0))),
        )
}

fn task_label(kind: JobKind) -> &'static str {
    match kind {
        JobKind::ExtractArchive => "正在解压",
        JobKind::Compress => "正在压缩",
        JobKind::Create => "正在新建",
        JobKind::Rename => "正在重命名",
        JobKind::Transfer {
            mode: TransferMode::Copy,
        }
        | JobKind::TransferFromTrash {
            mode: TransferMode::Copy,
        } => "正在复制",
        JobKind::Transfer {
            mode: TransferMode::Move,
        }
        | JobKind::TransferFromTrash {
            mode: TransferMode::Move,
        } => "正在移动",
        JobKind::Trash => "正在移到回收站",
        JobKind::RestoreTrash => "正在还原",
        JobKind::DeleteFromTrash | JobKind::DeletePermanently => "正在彻底删除",
        JobKind::EmptyTrash => "正在清空回收站",
    }
}
