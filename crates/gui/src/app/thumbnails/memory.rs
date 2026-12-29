//! 缩略图键、内存缓存与常驻引用计数管理。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use gpui_kit::{Context, Entity, RenderImage, WeakEntity};
use uuid::Uuid;
use vfs::Entry;

use super::super::file_area::{GridPreview, PreviewAvailability};

/// 缩略图以文件元数据为键，跨面板、跨快照、跨会话复用；
/// 缺少元数据的条目（读取时 lstat 已失败）不生成缩略图。
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(in super::super) struct ThumbnailKey {
    pub(super) path: PathBuf,
    pub(super) modified: SystemTime,
    pub(super) size: u64,
    pub(super) created: Option<SystemTime>,
    pub(super) resolution: u16,
}

impl ThumbnailKey {
    pub(in super::super) fn new(entry: &Entry) -> Option<Self> {
        Some(Self {
            path: entry.path.clone(),
            modified: entry.modified?,
            size: entry.size?,
            created: entry.created,
            resolution: 256,
        })
    }

    pub(in super::super) const fn at_resolution(mut self, resolution: u16) -> Self {
        self.resolution = resolution;
        self
    }

    pub(in super::super) fn matches_entry(&self, entry: &Entry) -> bool {
        entry.modified == Some(self.modified)
            && entry.size == Some(self.size)
            && entry.created == self.created
    }

    pub(in super::super) fn belongs_to(
        &self,
        snapshot: &daemon::browse::DirectorySnapshot,
        resolution: u16,
    ) -> bool {
        self.resolution == resolution
            && snapshot.index_of(&self.path).is_some_and(|index| {
                let entry = &snapshot.directory.entries[index];
                self.matches_entry(entry)
            })
    }

    pub(super) fn is_current(&self) -> bool {
        fs::symlink_metadata(&self.path).is_ok_and(|metadata| {
            metadata.is_file()
                && metadata.len() == self.size
                && metadata.modified().ok() == Some(self.modified)
                && metadata.created().ok() == self.created
        })
    }
}

pub(super) enum ThumbnailState {
    Ready(Arc<RenderImage>),
    /// 暂时失败，冷却后新视口请求可以重试。
    Failed(Instant),
}

impl ThumbnailState {
    pub(super) fn update_preview(
        &self,
        preview: &Entity<GridPreview>,
        cx: &mut Context<impl Sized + 'static>,
    ) {
        match self {
            Self::Ready(image) => GridPreview::show_thumbnail(preview, image, cx),
            Self::Failed(_) => {
                GridPreview::set_availability(preview, PreviewAvailability::Unavailable, cx);
            }
        }
    }
}

pub(in super::super) struct ThumbnailPriority {
    pub(in super::super) visible: bool,
    pub(in super::super) order: usize,
}

#[derive(Default)]
pub(super) struct ThumbnailMemory {
    pub(super) entries: HashMap<ThumbnailKey, CachedThumbnail>,
    pub(super) resident: HashMap<ThumbnailKey, ResidentThumbnail>,
    pub(super) resident_bytes: usize,
    pub(super) bytes: usize,
    clock: u64,
}

pub(super) struct ResidentThumbnail {
    pub(super) image: CachedThumbnail,
    pub(super) panes: HashSet<Uuid>,
}

pub(super) struct CachedThumbnail {
    pub(super) state: ThumbnailState,
    pub(super) bytes: usize,
    last_used: u64,
    pub(super) previews: Vec<WeakEntity<GridPreview>>,
}

impl ThumbnailMemory {
    pub(super) fn get(&mut self, key: &ThumbnailKey) -> Option<&mut CachedThumbnail> {
        if let Some(resident) = self.resident.get_mut(key) {
            self.clock += 1;
            resident.image.last_used = self.clock;
            return Some(&mut resident.image);
        }
        let entry = self.entries.get_mut(key)?;
        self.clock += 1;
        entry.last_used = self.clock;
        Some(entry)
    }

    pub(super) fn remove(&mut self, key: &ThumbnailKey) -> Option<CachedThumbnail> {
        let entry = self.entries.remove(key)?;
        self.bytes -= entry.bytes;
        Some(entry)
    }

    pub(super) fn insert(
        &mut self,
        key: ThumbnailKey,
        state: ThumbnailState,
        previews: Vec<WeakEntity<GridPreview>>,
    ) {
        let bytes = match &state {
            ThumbnailState::Ready(image) => (0..image.frame_count())
                .filter_map(|frame| image.as_bytes(frame).map(<[u8]>::len))
                .sum(),
            ThumbnailState::Failed(_) => 0,
        };
        self.clock += 1;
        self.remove(&key);
        self.entries.insert(
            key,
            CachedThumbnail {
                state,
                bytes,
                last_used: self.clock,
                previews,
            },
        );
        self.bytes += bytes;
    }

    /// 已展示的封面随目录模型保留，多个窗格共享同一个解码对象。
    pub(super) fn retain_for_pane(&mut self, key: &ThumbnailKey, pane: Uuid) -> bool {
        if let Some(entry) = self.resident.get_mut(key) {
            entry.panes.insert(pane);
            return true;
        }
        if !self
            .entries
            .get(key)
            .is_some_and(|entry| matches!(entry.state, ThumbnailState::Ready(_)))
        {
            return false;
        }
        let Some(image) = self.remove(key) else {
            return false;
        };
        self.resident_bytes += image.bytes;
        self.resident.insert(
            key.clone(),
            ResidentThumbnail {
                image,
                panes: HashSet::from([pane]),
            },
        );
        true
    }

    pub(super) fn release_for_pane(&mut self, key: &ThumbnailKey, pane: Uuid) {
        if let Some(entry) = self.resident.get_mut(key) {
            entry.panes.remove(&pane);
            if entry.panes.is_empty()
                && let Some(mut released) = self.resident.remove(key)
            {
                self.clock += 1;
                released.image.last_used = self.clock;
                self.resident_bytes -= released.image.bytes;
                self.bytes += released.image.bytes;
                self.entries.insert(key.clone(), released.image);
            }
        }
    }

    pub(super) fn evict_resident(
        &mut self,
        byte_limit: usize,
        record_limit: usize,
        pinned: impl Fn(&ThumbnailKey) -> bool,
    ) -> Vec<(ThumbnailKey, ResidentThumbnail)> {
        let mut evicted = Vec::new();
        while self.resident_bytes > byte_limit || self.resident.len() > record_limit {
            let Some(key) = self
                .resident
                .iter()
                .filter(|(key, _)| !pinned(key))
                .min_by_key(|(_, entry)| entry.image.last_used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            if let Some(entry) = self.resident.remove(&key) {
                self.resident_bytes -= entry.image.bytes;
                evicted.push((key, entry));
            }
        }
        evicted
    }

    pub(super) fn evict(
        &mut self,
        byte_limit: usize,
        record_limit: usize,
        pinned: impl Fn(&ThumbnailKey) -> bool,
    ) -> Vec<CachedThumbnail> {
        if self.bytes <= byte_limit && self.entries.len() <= record_limit {
            return Vec::new();
        }
        let mut candidates: Vec<_> = self
            .entries
            .iter()
            .filter(|(key, _)| !pinned(key))
            .map(|(key, entry)| (entry.last_used, key.clone()))
            .collect();
        candidates.sort_unstable_by_key(|(last_used, _)| *last_used);
        let mut evicted = Vec::new();
        for (_, key) in candidates {
            if self.bytes <= byte_limit && self.entries.len() <= record_limit {
                break;
            }
            evicted.extend(self.remove(&key));
        }
        evicted
    }
}
