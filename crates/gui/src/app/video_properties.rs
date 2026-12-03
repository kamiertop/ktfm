use std::path::{Path, PathBuf};
use std::time::Duration;

use daemon::file_type::{FileType, file_type};
use gpui_kit::component::{ActiveTheme as _, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Entity, Task, Window, div};
use sys::media::VideoInfo;
use vfs::EntryKind;

pub(super) enum VideoProperties {
    Loading { _task: Task<()> },
    Loaded(Option<VideoInfo>),
}

impl VideoProperties {
    pub(super) fn for_entry(
        path: PathBuf,
        displayed_path: &Path,
        kind: EntryKind,
        cx: &mut gpui_kit::App,
    ) -> Option<Entity<Self>> {
        if !matches!(file_type(kind, displayed_path), FileType::Video) {
            return None;
        }
        Some(cx.new(|cx| {
            let read = cx.background_spawn(async move { sys::media::video_info(&path) });
            let task = cx.spawn(async move |this, cx| {
                let info = read.await;
                let _ = this.update(cx, |this, cx| {
                    *this = Self::Loaded(info);
                    cx.notify();
                });
            });
            Self::Loading { _task: task }
        }))
    }
}

impl Render for VideoProperties {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let details = v_flex().min_w_0().gap_1().text_sm();
        let Self::Loaded(Some(info)) = self else {
            let label = if matches!(self, Self::Loading { .. }) {
                "正在读取视频信息…"
            } else {
                "无法读取视频信息"
            };
            return details.child(div().text_color(cx.theme().muted_foreground).child(label));
        };
        details
            .when_some(info.duration, |details, duration| {
                details.child(format!("时长　{}", format_duration(duration)))
            })
            .when_some(info.dimensions, |details, (width, height)| {
                details.child(format!("分辨率　{width} × {height}"))
            })
            .when_some(info.frame_rate, |details, fps| {
                details.child(format!("帧率　{fps:.2} fps"))
            })
            .when_some(info.codec.as_deref(), |details, codec| {
                details.child(format!("视频编码　{codec}"))
            })
            .when_some(info.audio_codec.as_deref(), |details, codec| {
                details.child(format!("音频编码　{codec}"))
            })
            .when_some(info.bit_rate, |details, bit_rate| {
                details.child(format!("总码率　{} kb/s", bit_rate.div_ceil(1000)))
            })
    }
}

fn format_duration(duration: Duration) -> String {
    let total = duration.as_secs();
    let hours = total / 3600;
    let minutes = total / 60 % 60;
    let seconds = total % 60;
    match (hours, minutes) {
        (0, 0) if total == 0 && !duration.is_zero() => "不到 1 秒".to_owned(),
        (0, 0) => format!("{seconds} 秒"),
        (0, _) => format!("{minutes} 分 {seconds} 秒"),
        _ => format!("{hours} 小时 {minutes} 分 {seconds} 秒"),
    }
}

#[cfg(test)]
mod tests {
    use super::{Duration, format_duration};

    #[test]
    fn duration_uses_chinese_units() {
        assert_eq!(format_duration(Duration::from_millis(366_066)), "6 分 6 秒");
        assert_eq!(
            format_duration(Duration::from_secs(3661)),
            "1 小时 1 分 1 秒"
        );
        assert_eq!(format_duration(Duration::from_millis(66)), "不到 1 秒");
    }
}
