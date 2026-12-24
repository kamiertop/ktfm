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
            return details.child(
                div()
                    .text_color(muted)
                    .child(tr!("properties.counting_folder_contents")),
            );
        };
        let details = match stats {
            Ok(stats) => details
                .child(tr!("properties.direct_children", value = stats.children))
                .child(tr!(
                    "properties.recursive_totals",
                    value = stats.files,
                    other = stats.folders
                ))
                .when(stats.other > 0, |details| {
                    details.child(tr!("properties.other_items", value = stats.other))
                })
                .child(format!(
                    "{}　{}",
                    if stats.read_errors == 0 {
                        tr!("properties.total_size")
                    } else {
                        tr!("properties.size_of_items_read")
                    },
                    format_size(stats.bytes)
                ))
                .when(stats.read_errors > 0, |details| {
                    details.child(div().text_color(muted).child(tr!(
                        "properties.unreadable_items_totals_may_be_incomplete",
                        value = stats.read_errors
                    )))
                }),
            Err(error) => details.child(div().text_color(muted).child(tr!(
                "properties.could_not_count_folder_contents",
                error = error
            ))),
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
        .child(tr!("properties.owner", value = access.owner))
        .child(tr!("properties.group", value = access.group))
        .child(tr!(
            "properties.permissions",
            value = format_permissions(access.mode),
            other = format!("{:04o}", access.mode)
        ))
}
