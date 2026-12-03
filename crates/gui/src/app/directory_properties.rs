use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use gpui_kit::component::{ActiveTheme as _, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Entity, Task, Window, div};
use vfs::{DirectoryStats, EntryAccess, PathEntryReader};

use super::file_area::format_size;
use super::file_table::format_permissions;

pub(super) struct DirectoryProperties {
    result: Option<(io::Result<DirectoryStats>, Option<EntryAccess>)>,
    cancelled: Arc<AtomicBool>,
    _task: Task<()>,
}

impl DirectoryProperties {
    pub(super) fn load(path: PathBuf, cx: &mut gpui_kit::App) -> Entity<Self> {
        cx.new(|cx: &mut Context<Self>| {
            let cancelled = Arc::new(AtomicBool::new(false));
            let request = cancelled.clone();
            let read = cx.background_spawn(async move {
                let access = PathEntryReader::default().read(path.clone()).access;
                let stats = vfs::directory_stats(&path, || request.load(Relaxed));
                (stats, access)
            });
            let task = cx.spawn(async move |this, cx| {
                let result = read.await;
                let _ = this.update(cx, |this, cx| {
                    this.result = Some(result);
                    cx.notify();
                });
            });
            Self {
                result: None,
                cancelled,
                _task: task,
            }
        })
    }
}

impl Drop for DirectoryProperties {
    fn drop(&mut self) {
        self.cancelled.store(true, Relaxed);
    }
}

impl Render for DirectoryProperties {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let details = v_flex().min_w_0().gap_1().text_sm();
        let muted = cx.theme().muted_foreground;
        let Some((stats, access)) = &self.result else {
            return details.child(div().text_color(muted).child("正在统计文件夹内容…"));
        };
        let details = match stats {
            Ok(stats) => details
                .child(format!("直接包含　{} 项", stats.children))
                .child(format!(
                    "含子文件夹　{} 个文件、{} 个文件夹",
                    stats.files, stats.folders
                ))
                .when(stats.other > 0, |details| {
                    details.child(format!("其他项目　{} 项", stats.other))
                })
                .child(format!(
                    "{}　{}",
                    if stats.read_errors == 0 {
                        "总大小"
                    } else {
                        "已读取内容大小"
                    },
                    format_size(stats.bytes)
                ))
                .when(stats.read_errors > 0, |details| {
                    details.child(
                        div()
                            .text_color(muted)
                            .child(format!("{} 项无法读取，统计可能不完整", stats.read_errors)),
                    )
                }),
            Err(error) => details.child(
                div()
                    .text_color(muted)
                    .child(format!("无法统计文件夹内容：{error}")),
            ),
        };
        details.when_some(access.as_ref(), |details, access| {
            details.child(access_details(access))
        })
    }
}

pub(super) fn access_details(access: &EntryAccess) -> impl IntoElement + use<> {
    v_flex()
        .min_w_0()
        .gap_1()
        .child(format!("所有者　{}", access.owner))
        .child(format!("所属组　{}", access.group))
        .child(format!(
            "权限　{} ({:04o})",
            format_permissions(access.mode),
            access.mode
        ))
}
