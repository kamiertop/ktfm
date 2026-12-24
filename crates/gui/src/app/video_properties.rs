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
                tr!("video.reading_video_information")
            } else {
                tr!("video.could_not_read_video_information")
            };
            return details.child(div().text_color(cx.theme().muted_foreground).child(label));
        };
        details
            .when_some(info.duration, |details, duration| {
                details.child(tr!("video.duration", value = format_duration(duration)))
            })
            .when_some(info.dimensions, |details, (width, height)| {
                details.child(tr!("video.resolution", width = width, height = height))
            })
            .when_some(info.frame_rate, |details, fps| {
                details.child(tr!("video.frame_rate_fps", fps = format!("{:.2}", fps)))
            })
            .when_some(info.codec.as_deref(), |details, codec| {
                details.child(tr!("video.video_codec", codec = codec))
            })
            .when_some(info.audio_codec.as_deref(), |details, codec| {
                details.child(tr!("video.audio_codec", codec = codec))
            })
            .when_some(info.bit_rate, |details, bit_rate| {
                details.child(tr!(
                    "video.total_bitrate_kb_s",
                    value = bit_rate.div_ceil(1000)
                ))
            })
    }
}

fn format_duration(duration: Duration) -> String {
    let total = duration.as_secs();
    let hours = total / 3600;
    let minutes = total / 60 % 60;
    let seconds = total % 60;
    match (hours, minutes) {
        (0, 0) if total == 0 && !duration.is_zero() => tr!("video.less_than_1_s").to_owned(),
        (0, 0) => tr!("video.seconds", seconds = seconds),
        (0, _) => tr!("video.minutes", minutes = minutes, seconds = seconds),
        _ => tr!(
            "video.hours",
            hours = hours,
            minutes = minutes,
            seconds = seconds
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{Duration, format_duration};

    #[test]
    fn duration_uses_localized_units() {
        assert_eq!(format_duration(Duration::from_millis(366_066)), "6 min 6 s");
        assert_eq!(format_duration(Duration::from_secs(3661)), "1 h 1 min 1 s");
        assert_eq!(format_duration(Duration::from_millis(66)), "Less than 1 s");
    }
}
