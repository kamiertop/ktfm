use gpui_kit::base::Disableable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::{ActiveTheme, Sizable as _, h_flex};
use gpui_kit::div;
use gpui_kit::prelude::*;

use super::{Preferences, preference_row};
use crate::app::file_area::format_size;

pub(super) enum CacheStatus {
    Idle,
    Reading,
    Clearing,
    Usage(u64),
    Failed(String),
}

impl Preferences {
    pub(super) fn update_thumbnail_cache(&mut self, clear: bool, cx: &mut Context<Self>) {
        if matches!(
            self.cache_status,
            CacheStatus::Reading | CacheStatus::Clearing
        ) {
            return;
        }
        self.cache_status = if clear {
            CacheStatus::Clearing
        } else {
            CacheStatus::Reading
        };
        let work = cx.background_spawn(async move {
            let cache = sys::thumbnail_cache::ThumbnailCache::open()
                .ok_or_else(|| std::io::Error::other("找不到缓存目录"))?;
            if clear {
                cache.clear()
            } else {
                cache.disk_usage()
            }
        });
        cx.spawn(async move |preferences, cx| {
            let result = work.await;
            let _ = preferences.update(cx, |preferences, cx| {
                preferences.cache_status = match result {
                    Ok(bytes) => CacheStatus::Usage(bytes),
                    Err(error) => CacheStatus::Failed(error.to_string()),
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn cache_page(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (description, error) = match &self.cache_status {
            CacheStatus::Idle | CacheStatus::Reading => ("正在读取…".into(), false),
            CacheStatus::Clearing => ("正在清理…".into(), false),
            CacheStatus::Usage(bytes) => (format_size(*bytes), false),
            CacheStatus::Failed(error) => (error.clone(), true),
        };
        let theme = cx.theme();
        let detail_color = if error {
            theme.danger
        } else {
            theme.muted_foreground
        };
        preference_row(
            "ktfm 磁盘缩略图缓存",
            h_flex()
                .gap_3()
                .child(div().text_sm().text_color(detail_color).child(description))
                .child(
                    Button::new("clear-thumbnail-cache")
                        .label("清理缓存")
                        .small()
                        .disabled(matches!(
                            self.cache_status,
                            CacheStatus::Idle
                                | CacheStatus::Reading
                                | CacheStatus::Clearing
                                | CacheStatus::Usage(0)
                        ))
                        .on_click(
                            cx.listener(|this, _, _, cx| this.update_thumbnail_cache(true, cx)),
                        ),
                ),
        )
    }
}
