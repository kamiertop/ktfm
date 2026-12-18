//! 缩略图的内存缓存与异步加载管道。
//!
//! 内存未命中时先读取共享磁盘缓存，再按视口优先级排队生成。
//! 生成成功后可写入共享缓存，失败暂存在内存，结果只通知已绑定的预览。

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::Read;
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use gpui_kit::{
    Context, DevicePixels, Entity, Image, ImageFormat, Priority, RenderImage, SvgRenderer, SvgSize,
    WeakEntity,
};
use sys::desktop_thumbnail::{
    DesktopThumbnailFactory, DesktopThumbnailSize, ThumbnailCancellation,
};
use sys::thumbnail_cache::ThumbnailCache;
use uuid::Uuid;
use vfs::Entry;

use super::App;
use super::file_area::{GridPreview, PreviewAvailability};

/// 限制磁盘扫描与图片解码的并发，避免抢占界面和目录扫描资源。
const MAX_READS: usize = 16;
const DESKTOP_TIMEOUT: Duration = Duration::from_secs(5);
/// 文件仍在写入时等待稳定，和 Nautilus 的缩略图队列采用相同的等待时间。
const STABLE_FILE_AGE: Duration = Duration::from_secs(3);
/// SVG 源文件读取上限，避免超大文件拖垮解析。
const MAX_SVG_BYTES: u64 = 2 * 1024 * 1024;
const CACHE_BYTE_LIMIT: usize = 64 * 1024 * 1024;
const CACHE_RECORD_LIMIT: usize = 2048;
const RESIDENT_BYTE_LIMIT: usize = 256 * 1024 * 1024;
const RESIDENT_RECORD_LIMIT: usize = 2048;
pub(super) const FAILED_RETRY: Duration = Duration::from_secs(30);

fn generation_limit(available_cpus: usize) -> usize {
    // 与 Nautilus 一致，按可用 CPU 数的一半向上取整。
    available_cpus.max(1).div_ceil(2)
}

fn decode(bytes: Vec<u8>, renderer: &SvgRenderer) -> Option<Arc<RenderImage>> {
    Image::from_bytes(ImageFormat::Png, bytes)
        .to_image_data(renderer.clone())
        .ok()
}

fn generate_image(
    program: &str,
    renderer: &SvgRenderer,
    generate: impl FnOnce() -> Option<Vec<u8>>,
) -> Option<(Vec<u8>, Arc<RenderImage>)> {
    let started = Instant::now();
    let result = generate().and_then(|bytes| {
        let image = decode(bytes.clone(), renderer)?;
        Some((bytes, image))
    });
    tracing::debug!(
        target: "ktfm_perf",
        program,
        success = result.is_some(),
        elapsed_ms = started.elapsed().as_millis(),
        "缩略图生成与解码"
    );
    result
}

/// 读取受限大小的 SVG 并按请求尺寸光栅化，保持纵横比。
fn render_svg(path: &Path, device_size: u16, renderer: &SvgRenderer) -> Option<Arc<RenderImage>> {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(MAX_SVG_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_SVG_BYTES {
        return None;
    }
    let side = DevicePixels(i32::from(device_size.max(1)));
    let svg = renderer.parse_svg(&bytes).ok()?;
    renderer
        .render_parsed(&svg, SvgSize::Size(gpui_kit::size(side, side)))
        .ok()
}

/// 缩略图以文件元数据为键，跨面板、跨快照、跨会话复用；
/// 缺少元数据的条目（读取时 lstat 已失败）不生成缩略图。
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct ThumbnailKey {
    path: PathBuf,
    modified: SystemTime,
    size: u64,
    created: Option<SystemTime>,
    resolution: u16,
}

impl ThumbnailKey {
    pub(super) fn new(entry: &Entry) -> Option<Self> {
        Some(Self {
            path: entry.path.clone(),
            modified: entry.modified?,
            size: entry.size?,
            created: entry.created,
            resolution: 256,
        })
    }

    pub(super) const fn at_resolution(mut self, resolution: u16) -> Self {
        self.resolution = resolution;
        self
    }

    pub(super) fn matches_entry(&self, entry: &Entry) -> bool {
        entry.modified == Some(self.modified)
            && entry.size == Some(self.size)
            && entry.created == self.created
    }

    pub(super) fn belongs_to(
        &self,
        snapshot: &daemon::browse::DirectorySnapshot,
        resolution: u16,
    ) -> bool {
        self.resolution == resolution
            && snapshot.indices.get(&self.path).is_some_and(|&index| {
                let entry = &snapshot.directory.entries[index];
                self.matches_entry(entry)
            })
    }

    fn is_current(&self) -> bool {
        fs::symlink_metadata(&self.path).is_ok_and(|metadata| {
            metadata.is_file()
                && metadata.len() == self.size
                && metadata.modified().ok() == Some(self.modified)
                && metadata.created().ok() == self.created
        })
    }
}

enum ThumbnailState {
    Ready(Arc<RenderImage>),
    /// 暂时失败，冷却后新视口请求可以重试。
    Failed(Instant),
}

impl ThumbnailState {
    fn update_preview(&self, preview: &Entity<GridPreview>, cx: &mut Context<App>) {
        match self {
            Self::Ready(image) => GridPreview::show_thumbnail(preview, image, cx),
            Self::Failed(_) => {
                GridPreview::set_availability(preview, PreviewAvailability::Unavailable, cx);
            }
        }
    }
}

pub(super) struct ThumbnailPriority {
    pub(super) visible: bool,
    pub(super) order: usize,
}

#[derive(Default)]
struct ThumbnailMemory {
    entries: HashMap<ThumbnailKey, CachedThumbnail>,
    resident: HashMap<ThumbnailKey, ResidentThumbnail>,
    resident_bytes: usize,
    bytes: usize,
    clock: u64,
}

struct ResidentThumbnail {
    image: CachedThumbnail,
    panes: HashSet<Uuid>,
}

struct CachedThumbnail {
    state: ThumbnailState,
    bytes: usize,
    last_used: u64,
    previews: Vec<WeakEntity<GridPreview>>,
}

impl ThumbnailMemory {
    fn get(&mut self, key: &ThumbnailKey) -> Option<&mut CachedThumbnail> {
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

    fn remove(&mut self, key: &ThumbnailKey) -> Option<CachedThumbnail> {
        let entry = self.entries.remove(key)?;
        self.bytes -= entry.bytes;
        Some(entry)
    }

    fn insert(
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
    fn retain_for_pane(&mut self, key: &ThumbnailKey, pane: Uuid) -> bool {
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

    fn release_for_pane(&mut self, key: &ThumbnailKey, pane: Uuid) {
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

    fn evict_resident(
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

    fn evict(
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

pub(super) struct Thumbnails {
    ffmpeg: Option<PathBuf>,
    desktop: Option<&'static DesktopThumbnailFactory>,
    prefer_desktop: bool,
    disk: Option<ThumbnailCache>,
    reads: usize,
    generating: usize,
    generation_limit: usize,
    reads_waiting: VecDeque<(ThumbnailKey, u16)>,
    backlog: VecDeque<ThumbnailKey>,
    memory: ThumbnailMemory,
    pending: HashMap<ThumbnailKey, PendingThumbnail>,
    viewports: HashMap<Uuid, HashMap<ThumbnailKey, ThumbnailPriority>>,
    visible_panes: Vec<Uuid>,
    resident_by_pane: HashMap<Uuid, HashSet<ThumbnailKey>>,
    preference_revision: u64,
}

struct PendingThumbnail {
    panes: Vec<Uuid>,
    previews: Vec<WeakEntity<GridPreview>>,
    cancelled: Arc<ThumbnailCancellation>,
    generating: bool,
    desktop_size: DesktopThumbnailSize,
}

impl Thumbnails {
    pub(super) fn new(prefer_desktop: bool) -> Self {
        Self {
            ffmpeg: sys::opener::resolve_executable("ffmpeg"),
            desktop: DesktopThumbnailFactory::init(DesktopThumbnailSize::Large),
            prefer_desktop,
            disk: ThumbnailCache::open(),
            reads: 0,
            generating: 0,
            generation_limit: generation_limit(
                thread::available_parallelism().map_or(1, NonZeroUsize::get),
            ),
            reads_waiting: VecDeque::new(),
            backlog: VecDeque::new(),
            memory: ThumbnailMemory::default(),
            viewports: HashMap::new(),
            visible_panes: Vec::new(),
            resident_by_pane: HashMap::new(),
            preference_revision: 0,
            pending: HashMap::new(),
        }
    }

    pub(super) fn set_desktop_preference(&mut self, prefer: bool, cx: &mut Context<App>) {
        if self.prefer_desktop == prefer {
            return;
        }
        self.prefer_desktop = prefer;
        self.preference_revision += 1;
        if self.desktop.is_none() {
            return;
        }
        for pending in self.pending.drain().map(|(_, pending)| pending) {
            pending.cancelled.cancel();
            refresh_previews(&pending.previews, cx);
        }
        self.backlog.clear();
        self.reads_waiting.clear();
        self.memory.entries.retain(|_, entry| {
            let retry = matches!(entry.state, ThumbnailState::Failed(_));
            if retry {
                refresh_previews(&entry.previews, cx);
            }
            !retry
        });
    }

    pub(super) const fn preference_revision(&self) -> u64 {
        self.preference_revision
    }

    fn desktop_factory(&self) -> Option<&'static DesktopThumbnailFactory> {
        self.desktop.filter(|_| self.prefer_desktop)
    }

    /// 网格项绑定时同步读取内存缓存里的缩略图；未加载、已失败或不在缓存中返回空引用。
    ///
    /// 绘制期间（`on_prepaint`）发出的通知不会安排新帧，若等到那时再命中缓存，
    /// 封面要等到下一次无关重绘才出现；绑定时就带上图像则首帧直接显示封面。
    pub(super) fn cached_image(&mut self, key: &ThumbnailKey) -> Weak<RenderImage> {
        let Some(entry) = self.memory.get(key) else {
            return Weak::new();
        };
        match &entry.state {
            ThumbnailState::Ready(image) => Arc::downgrade(image),
            ThumbnailState::Failed(_) => Weak::new(),
        }
    }

    /// 把预览登记到内存缓存项或等待中的任务上，淘汰、取消或完成时才会通知到它。
    /// 带着缩略图创建的预览不会再经过 `on_prepaint` 发起请求，必须在这里登记。
    pub(super) fn track_preview(&mut self, key: &ThumbnailKey, preview: &Entity<GridPreview>) {
        let subscriber = preview.downgrade();
        if let Some(entry) = self.memory.get(key) {
            register_preview(&mut entry.previews, subscriber);
        } else if let Some(pending) = self.pending.get_mut(key) {
            register_preview(&mut pending.previews, subscriber);
        }
    }

    pub(super) fn release_pane(&mut self, pane_id: Uuid) {
        if let Some(keys) = self.resident_by_pane.remove(&pane_id) {
            for key in keys {
                self.memory.release_for_pane(&key, pane_id);
            }
        }
        self.viewports.remove(&pane_id);
        self.prune_pane(pane_id, |_| false);
    }

    pub(super) fn update_viewport(
        &mut self,
        pane_id: Uuid,
        priorities: HashMap<ThumbnailKey, ThumbnailPriority>,
    ) {
        self.prune_pane(pane_id, |key| priorities.contains_key(key));
        for (key, priority) in &priorities {
            if priority.visible {
                self.retain_for_pane(key, pane_id);
            }
        }
        self.viewports.insert(pane_id, priorities);
    }

    pub(super) fn retain_pane_files(
        &mut self,
        pane: Uuid,
        mut keep: impl FnMut(&ThumbnailKey) -> bool,
    ) {
        if let Some(keys) = self.resident_by_pane.get_mut(&pane) {
            keys.retain(|key| {
                if keep(key) {
                    true
                } else {
                    self.memory.release_for_pane(key, pane);
                    false
                }
            });
        }
    }

    fn retain_for_pane(&mut self, key: &ThumbnailKey, pane: Uuid) {
        if self.memory.retain_for_pane(key, pane) {
            self.resident_by_pane
                .entry(pane)
                .or_default()
                .insert(key.clone());
        }
    }

    fn prune_pane(&mut self, pane_id: Uuid, keep: impl Fn(&ThumbnailKey) -> bool) {
        self.pending.retain(|key, pending| {
            if !keep(key) {
                pending.panes.retain(|&pane| pane != pane_id);
            }
            if pending.panes.is_empty() && !pending.generating {
                pending.cancelled.cancel();
                false
            } else {
                true
            }
        });
        self.reads_waiting
            .retain(|(key, _)| self.pending.contains_key(key));
        self.backlog.retain(|key| self.pending.contains_key(key));
    }

    /// 网格项向队列注册自己的预览实体，完成时只通知该实体。
    pub(super) fn request(
        &mut self,
        key: &ThumbnailKey,
        desktop_size: DesktopThumbnailSize,
        pane_id: Uuid,
        preview: Option<&Entity<GridPreview>>,
        cx: &mut Context<App>,
    ) {
        let subscriber = preview.map(Entity::downgrade);
        if self.memory.entries.get(key).is_some_and(|entry| {
            matches!(entry.state, ThumbnailState::Failed(at) if at.elapsed() >= FAILED_RETRY)
        }) {
            self.memory.remove(key);
        }
        if let Some(entry) = self.memory.get(key) {
            if let (Some(preview), Some(subscriber)) = (preview, subscriber) {
                register_preview(&mut entry.previews, subscriber);
                entry.state.update_preview(preview, cx);
            }
            return;
        }
        if let Some(preview) = preview {
            GridPreview::set_availability(preview, PreviewAvailability::Loading, cx);
        }
        if let Some(pending) = self.pending.get_mut(key) {
            if !pending.panes.contains(&pane_id) {
                pending.panes.push(pane_id);
            }
            if let Some(subscriber) = subscriber {
                register_preview(&mut pending.previews, subscriber);
            }
            return;
        }
        self.pending.insert(
            key.clone(),
            PendingThumbnail {
                panes: vec![pane_id],
                previews: subscriber.into_iter().collect(),
                cancelled: Arc::new(ThumbnailCancellation::default()),
                generating: false,
                desktop_size,
            },
        );
        self.reads_waiting.push_back((key.clone(), key.resolution));
    }

    fn read(&mut self, key: ThumbnailKey, device_size: u16, cx: &Context<App>) {
        let cancelled = self.pending[&key].cancelled.clone();
        self.reads += 1;
        let path = key.path.clone();
        let renderer = cx.svg_renderer();
        let job_key = key.clone();
        // SVG 原生渲染：解析快、任意尺寸清晰，不走 ffmpeg 也不落盘。
        let native_svg = self.desktop_factory().is_none()
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"));
        let disk = self.disk.clone();
        let stopped = cancelled.clone();
        let job = cx.background_executor().spawn_with_priority(Priority::Low, async move {
            if stopped.is_cancelled() {
                return None;
            }
            if native_svg {
                // 解析失败使用内存中的失败记录。
                return Some(
                    render_svg(&path, device_size, &renderer)
                        .map_or_else(|| ThumbnailState::Failed(Instant::now()), ThumbnailState::Ready),
                );
            }
            // 等待期间其他窗口或程序可能已生成缩略图，先查共享缓存。
            if let Some(disk) = disk.as_ref()
                && let Some(source) =
                    disk.source_with_metadata(&path, job_key.modified, job_key.size)
            {
                let started = Instant::now();
                if let Some(image) = disk.load_thumbnail_at_least(&source, device_size)
                    .and_then(|bytes| decode(bytes, &renderer))
                {
                    tracing::debug!(target: "ktfm_perf", cache = "hit", elapsed_ms = started.elapsed().as_millis(), "缩略图磁盘读取与解码");
                    return Some(ThumbnailState::Ready(image));
                }
            }
            // 缓存未命中，交给生成队列。
            None
        });
        cx.spawn(async move |app, cx| {
            let state = job.await;
            let _ = app.update(cx, |app, cx| {
                let visible_panes = app.visible_thumbnail_panes();
                let cache = &mut app.thumbnails;
                cache.reads -= 1;
                if !cancelled.is_cancelled() {
                    match state {
                        Some(state) => cache.finish(key, state, cx),
                        None => cache.queue_generation(key, cancelled, cx),
                    }
                }
                cache.pump(&visible_panes, cx);
            });
        })
        .detach();
    }

    fn queue_generation(
        &mut self,
        key: ThumbnailKey,
        cancelled: Arc<ThumbnailCancellation>,
        cx: &Context<App>,
    ) {
        let Some(delay) = key
            .modified
            .elapsed()
            .ok()
            .and_then(|age| STABLE_FILE_AGE.checked_sub(age))
        else {
            self.backlog.push_back(key);
            return;
        };
        let timer = cx.background_executor().timer(delay);
        cx.spawn(async move |app, cx| {
            timer.await;
            if !cancelled.is_cancelled() {
                let _ = app.update(cx, |app, cx| {
                    let visible_panes = app.visible_thumbnail_panes();
                    app.thumbnails.backlog.push_back(key);
                    app.thumbnails.pump(&visible_panes, cx);
                });
            }
        })
        .detach();
    }

    /// 优先服务选中窗格，忽略已经滚出网格绑定范围的预览。
    pub(super) fn pump(&mut self, visible_panes: &[Uuid], cx: &mut Context<App>) {
        self.visible_panes.clear();
        self.visible_panes.extend_from_slice(visible_panes);
        self.evict(cx);
        while self.reads < MAX_READS
            && let Some(index) =
                self.next_job(self.reads_waiting.iter().map(|(key, _)| key), visible_panes)
        {
            let (key, size) = self.reads_waiting.remove(index).expect("读取队列非空");
            self.read(key, size, cx);
        }
        while self.generating < self.generation_limit
            && let Some(position) = self.next_job(self.backlog.iter(), visible_panes)
        {
            let key = self.backlog.remove(position).expect("积压队列非空");
            self.start_generation(key, cx);
        }
    }

    fn start_generation(&mut self, key: ThumbnailKey, cx: &mut Context<App>) {
        let desktop_size = self.pending[&key].desktop_size;
        let desktop = self
            .desktop_factory()
            .and_then(|_| DesktopThumbnailFactory::init(desktop_size));
        let ffmpeg = self.ffmpeg.clone();
        // 未安装缩略图助手是环境问题而非文件问题，不写失败标记，
        // 由内存中的失败记录限制重试频率。
        if desktop.is_none() && ffmpeg.is_none() {
            self.finish(key, ThumbnailState::Failed(Instant::now()), cx);
            return;
        }
        self.generating += 1;
        let disk = self.disk.clone();
        let path = key.path.clone();
        let renderer = cx.svg_renderer();
        let job_key = key.clone();
        let pending = self.pending.get_mut(&key).expect("生成任务仍在等待");
        // 已启动的生成继续写入共享缓存，返回目录时可以直接复用。
        pending.generating = true;
        let cancelled = pending.cancelled.clone();
        let executor = cx.background_executor().clone();
        let stopped = cancelled.clone();
        // 磁盘缓存读取和目录扫描优先，生成任务只占用后台空闲槽位。
        let job = cx
            .background_executor()
            .spawn_with_priority(Priority::Low, async move {
                let is_cancelled = || stopped.is_cancelled();
                if is_cancelled() {
                    return None;
                }
                let source = disk.as_ref().and_then(|disk| disk.source(&path));
                if !job_key.is_current() {
                    return Some(ThumbnailState::Failed(Instant::now()));
                }
                let result = desktop
                    .and_then(|factory| {
                        let timer = executor.timer(DESKTOP_TIMEOUT);
                        let cancellation = stopped.clone();
                        let deadline = executor.spawn(async move {
                            timer.await;
                            cancellation.stop_desktop();
                        });
                        let result = generate_image("gnome-desktop", &renderer, || {
                            factory.thumbnail(&path, &stopped)
                        });
                        drop(deadline);
                        result.map(|(bytes, image)| (bytes, image, desktop_size.pixels()))
                    })
                    .or_else(|| {
                        ffmpeg.and_then(|program| {
                            generate_image("ffmpeg", &renderer, || {
                                sys::media::thumbnail_at_size(
                                    &program,
                                    &path,
                                    job_key.resolution,
                                    is_cancelled,
                                )
                            })
                            .map(|(bytes, image)| (bytes, image, job_key.resolution))
                        })
                    });
                if stopped.is_cancelled() {
                    return None;
                }
                Some(match result {
                    Some((bytes, image, cache_size)) => {
                        // 生成期间文件可能被替换，校验未变才落盘。
                        if job_key.is_current()
                            && let Some(disk) = disk.as_ref()
                            && let Some(source) = source.as_ref()
                        {
                            let _ = disk.save_thumbnail_at_size(source, &bytes, cache_size);
                        }
                        ThumbnailState::Ready(image)
                    }
                    None => {
                        if path
                            .extension()
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
                            && let Some(image) = render_svg(&path, job_key.resolution, &renderer)
                        {
                            return Some(ThumbnailState::Ready(image));
                        }
                        ThumbnailState::Failed(Instant::now())
                    }
                })
            });
        cx.spawn(async move |app, cx| {
            let state = job.await;
            let _ = app.update(cx, |app, cx| {
                let visible_panes = app.visible_thumbnail_panes();
                let cache = &mut app.thumbnails;
                cache.generating -= 1;
                if let Some(state) = state
                    && !cancelled.is_cancelled()
                {
                    cache.finish(key, state, cx);
                }
                cache.pump(&visible_panes, cx);
            });
        })
        .detach();
    }

    fn next_job<'a>(
        &self,
        queue: impl Iterator<Item = &'a ThumbnailKey>,
        visible_panes: &[Uuid],
    ) -> Option<usize> {
        let allow_prefetch = self.memory.bytes < CACHE_BYTE_LIMIT
            || self
                .memory
                .entries
                .iter()
                .any(|(key, entry)| entry.bytes > 0 && !self.is_pinned(key));
        queue
            .enumerate()
            .filter_map(|(index, key)| {
                let rank = visible_panes
                    .iter()
                    .enumerate()
                    .filter_map(|(rank, pane)| {
                        let priority = self.viewports.get(pane)?.get(key)?;
                        (priority.visible || allow_prefetch).then_some((
                            !priority.visible,
                            rank,
                            priority.order,
                        ))
                    })
                    .min()?;
                Some((rank, index))
            })
            .min()
            .map(|(_, index)| index)
    }

    fn finish(&mut self, key: ThumbnailKey, state: ThumbnailState, cx: &mut Context<App>) {
        let mut previews = self
            .pending
            .remove(&key)
            .map_or_else(Vec::new, |pending| pending.previews);
        previews.retain(|preview| {
            let Some(preview) = preview.upgrade() else {
                return false;
            };
            state.update_preview(&preview, cx);
            true
        });
        let displaying_panes: Vec<_> = self
            .visible_panes
            .iter()
            .copied()
            .filter(|pane| {
                self.viewports
                    .get(pane)
                    .and_then(|viewport| viewport.get(&key))
                    .is_some_and(|priority| priority.visible)
            })
            .collect();
        self.memory.insert(key.clone(), state, previews);
        for pane in displaying_panes {
            self.retain_for_pane(&key, pane);
        }
        self.evict(cx);
    }

    fn is_pinned(&self, key: &ThumbnailKey) -> bool {
        Self::key_is_pinned(&self.viewports, &self.visible_panes, key)
    }

    fn key_is_pinned(
        viewports: &HashMap<Uuid, HashMap<ThumbnailKey, ThumbnailPriority>>,
        visible_panes: &[Uuid],
        key: &ThumbnailKey,
    ) -> bool {
        visible_panes.iter().any(|pane| {
            viewports
                .get(pane)
                .and_then(|viewport| viewport.get(key))
                .is_some_and(|priority| priority.visible)
        })
    }

    fn evict(&mut self, cx: &mut Context<App>) {
        let resident =
            self.memory
                .evict_resident(RESIDENT_BYTE_LIMIT, RESIDENT_RECORD_LIMIT, |key| {
                    Self::key_is_pinned(&self.viewports, &self.visible_panes, key)
                });
        for (key, entry) in resident {
            for pane in entry.panes {
                if let Some(keys) = self.resident_by_pane.get_mut(&pane) {
                    keys.remove(&key);
                }
            }
            Self::drop_entry(entry.image, cx);
        }
        for entry in self
            .memory
            .evict(CACHE_BYTE_LIMIT, CACHE_RECORD_LIMIT, |key| {
                Self::key_is_pinned(&self.viewports, &self.visible_panes, key)
            })
        {
            Self::drop_entry(entry, cx);
        }
    }

    fn drop_entry(entry: CachedThumbnail, cx: &mut Context<App>) {
        if let ThumbnailState::Ready(image) = entry.state {
            refresh_previews(&entry.previews, cx);
            cx.drop_image(image, None);
        }
    }
}

fn refresh_previews(previews: &[WeakEntity<GridPreview>], cx: &mut Context<App>) {
    for preview in previews.iter().filter_map(WeakEntity::upgrade) {
        GridPreview::set_availability(&preview, PreviewAvailability::Loading, cx);
    }
}

fn register_preview(
    previews: &mut Vec<WeakEntity<GridPreview>>,
    subscriber: WeakEntity<GridPreview>,
) {
    if !previews.contains(&subscriber) {
        previews.retain(|preview| preview.upgrade().is_some());
        previews.push(subscriber);
    }
}

impl Drop for Thumbnails {
    fn drop(&mut self) {
        for pending in self.pending.values() {
            pending.cancelled.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, VecDeque};
    use std::sync::Arc;
    use std::time::{Duration, Instant, UNIX_EPOCH};

    use gpui_kit::{DevicePixels, SvgRenderer};
    use uuid::Uuid;
    use vfs::{Entry, EntryKind};

    use super::{
        DesktopThumbnailSize, PendingThumbnail, ThumbnailCancellation, ThumbnailKey,
        ThumbnailMemory, ThumbnailPriority, ThumbnailState, Thumbnails, decode, generation_limit,
    };

    #[test]
    fn thumbnail_generation_limit_scales_with_available_cpus() {
        assert_eq!(
            [1, 2, 4, 8, 12, 16, 24, 64].map(generation_limit),
            [1, 1, 2, 4, 6, 8, 12, 32],
        );
    }

    #[test]
    fn releases_thumbnail_work_only_when_no_pane_needs_it() {
        let left = Uuid::new_v4();
        let right = Uuid::new_v4();
        let key = |path: &str| ThumbnailKey {
            path: path.into(),
            modified: UNIX_EPOCH,
            size: 1,
            created: None,
            resolution: 256,
        };
        let old = key("/old/video.mp4");
        let shared = key("/shared/video.mp4");
        let old_cancelled = Arc::new(ThumbnailCancellation::default());
        let shared_cancelled = Arc::new(ThumbnailCancellation::default());
        let mut thumbnails = Thumbnails {
            ffmpeg: None,
            desktop: None,
            prefer_desktop: false,
            disk: None,
            reads: 0,
            generating: 0,
            generation_limit: generation_limit(4),
            reads_waiting: VecDeque::new(),
            backlog: VecDeque::from([old.clone(), shared.clone()]),
            memory: ThumbnailMemory::default(),
            viewports: HashMap::new(),
            visible_panes: Vec::new(),
            resident_by_pane: HashMap::new(),
            preference_revision: 0,
            pending: HashMap::from([
                (
                    old.clone(),
                    PendingThumbnail {
                        panes: vec![left],
                        previews: Vec::new(),
                        cancelled: old_cancelled.clone(),
                        generating: false,
                        desktop_size: DesktopThumbnailSize::Large,
                    },
                ),
                (
                    shared.clone(),
                    PendingThumbnail {
                        panes: vec![left, right],
                        previews: Vec::new(),
                        cancelled: shared_cancelled.clone(),
                        generating: false,
                        desktop_size: DesktopThumbnailSize::Large,
                    },
                ),
            ]),
        };
        thumbnails.viewports.insert(
            left,
            HashMap::from([(
                old.clone(),
                ThumbnailPriority {
                    visible: true,
                    order: 0,
                },
            )]),
        );
        thumbnails.viewports.insert(
            right,
            HashMap::from([(
                shared.clone(),
                ThumbnailPriority {
                    visible: true,
                    order: 0,
                },
            )]),
        );
        assert_eq!(thumbnails.next_job(thumbnails.backlog.iter(), &[]), None);
        assert_eq!(
            thumbnails.next_job(thumbnails.backlog.iter(), &[right, left]),
            Some(1)
        );
        thumbnails.release_pane(left);
        assert!(old_cancelled.is_cancelled());
        assert!(!thumbnails.pending.contains_key(&old));
        assert!(!shared_cancelled.is_cancelled());
        assert_eq!(
            thumbnails.backlog.make_contiguous(),
            std::slice::from_ref(&shared)
        );

        thumbnails.backlog.clear();
        thumbnails.pending.get_mut(&shared).unwrap().generating = true;
        thumbnails.release_pane(right);
        assert!(!shared_cancelled.is_cancelled());
        assert_eq!(thumbnails.pending[&shared].panes, [] as [Uuid; 0]);
    }

    #[test]
    fn evicts_the_least_recently_used_image_at_the_decoded_byte_limit() {
        let png = one_pixel_png();
        let renderer = SvgRenderer::new(Arc::new(()));
        let images: Vec<_> = (0..3)
            .map(|_| decode(png.to_vec(), &renderer).unwrap())
            .collect();
        let keys: Vec<_> = (0..3)
            .map(|i| ThumbnailKey {
                path: format!("/images/{i}.png").into(),
                modified: UNIX_EPOCH,
                size: 4096,
                created: None,
                resolution: 256,
            })
            .collect();
        let mut memory = ThumbnailMemory::default();
        memory.insert(
            keys[0].clone(),
            ThumbnailState::Ready(images[0].clone()),
            Vec::new(),
        );
        memory.insert(
            keys[1].clone(),
            ThumbnailState::Ready(images[1].clone()),
            Vec::new(),
        );
        assert!(memory.get(&keys[0]).is_some());
        memory.insert(
            keys[2].clone(),
            ThumbnailState::Ready(images[2].clone()),
            Vec::new(),
        );

        assert_eq!(memory.bytes, 12);
        let evicted = memory.evict(8, 10, |_| false);
        assert!(
            matches!(&evicted[..], [entry] if matches!(&entry.state, ThumbnailState::Ready(image) if Arc::ptr_eq(image, &images[1])))
        );
        assert_eq!(memory.bytes, 8);
        assert!(memory.get(&keys[0]).is_some());
        assert!(memory.get(&keys[1]).is_none());
        assert!(memory.get(&keys[2]).is_some());
    }

    #[test]
    fn displayed_thumbnails_survive_prefetch_eviction_until_the_last_pane_releases() {
        let renderer = SvgRenderer::new(Arc::new(()));
        let image = decode(one_pixel_png().to_vec(), &renderer).unwrap();
        let key = ThumbnailKey {
            path: "/video.mp4".into(),
            modified: UNIX_EPOCH,
            size: 1,
            created: None,
            resolution: 256,
        };
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let mut memory = ThumbnailMemory::default();
        memory.insert(
            key.clone(),
            ThumbnailState::Ready(image.clone()),
            Vec::new(),
        );
        assert!(memory.retain_for_pane(&key, first));
        assert!(memory.retain_for_pane(&key, second));
        memory.release_for_pane(&key, first);
        assert_eq!(memory.bytes, 0);
        assert_eq!(memory.evict(0, 0, |_| false).len(), 0);
        assert!(matches!(&memory.get(&key).unwrap().state,
            ThumbnailState::Ready(resident) if Arc::ptr_eq(&image, resident)));
        memory.release_for_pane(&key, second);
        assert_eq!(memory.evict(0, 0, |_| false).len(), 1);
        assert!(memory.get(&key).is_none());
    }

    #[test]
    fn resident_budget_evicts_the_oldest_offscreen_thumbnail() {
        let renderer = SvgRenderer::new(Arc::new(()));
        let image = decode(one_pixel_png().to_vec(), &renderer).unwrap();
        let pane = Uuid::new_v4();
        let key = |name: &str| ThumbnailKey {
            path: name.into(),
            modified: UNIX_EPOCH,
            size: 1,
            created: None,
            resolution: 256,
        };
        let (visible, old, recent) = (key("/visible"), key("/old"), key("/recent"));
        let mut memory = ThumbnailMemory::default();
        for key in [&visible, &old, &recent] {
            memory.insert(
                key.clone(),
                ThumbnailState::Ready(image.clone()),
                Vec::new(),
            );
            assert!(memory.retain_for_pane(key, pane));
        }
        assert_eq!(memory.resident_bytes, 12);
        let evicted = memory.evict_resident(8, 8, |key| *key == visible);
        assert_eq!(evicted.len(), 1);
        assert_eq!(evicted[0].0, old);
        assert!(evicted[0].1.panes.contains(&pane));
        assert_eq!(memory.resident_bytes, 8);
        assert!(memory.get(&visible).is_some());
        assert!(memory.get(&recent).is_some());
    }

    #[test]
    fn binding_seeds_previews_from_the_memory_cache() {
        let renderer = SvgRenderer::new(Arc::new(()));
        let image = decode(one_pixel_png().to_vec(), &renderer).unwrap();
        let key = |path: &str| ThumbnailKey {
            path: path.into(),
            modified: UNIX_EPOCH,
            size: 1,
            created: None,
            resolution: 256,
        };
        let mut thumbnails = Thumbnails {
            ffmpeg: None,
            desktop: None,
            prefer_desktop: false,
            disk: None,
            reads: 0,
            generating: 0,
            generation_limit: generation_limit(4),
            reads_waiting: VecDeque::new(),
            backlog: VecDeque::new(),
            memory: ThumbnailMemory::default(),
            viewports: HashMap::new(),
            visible_panes: Vec::new(),
            resident_by_pane: HashMap::new(),
            preference_revision: 0,
            pending: HashMap::new(),
        };
        thumbnails.memory.insert(
            key("/ready.png"),
            ThumbnailState::Ready(image.clone()),
            Vec::new(),
        );
        thumbnails.memory.insert(
            key("/failed.png"),
            ThumbnailState::Failed(Instant::now()),
            Vec::new(),
        );
        let ready = thumbnails.cached_image(&key("/ready.png"));
        assert!(Arc::ptr_eq(&ready.upgrade().unwrap(), &image));
        assert!(
            thumbnails
                .cached_image(&key("/failed.png"))
                .upgrade()
                .is_none()
        );
        assert!(
            thumbnails
                .cached_image(&key("/missing.png"))
                .upgrade()
                .is_none()
        );
    }

    /// 1×1 的 PNG，解码后占 4 字节。
    fn one_pixel_png() -> &'static [u8] {
        b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR\x00\x00\x00\x01\
            \x00\x00\x00\x01\x08\x06\x00\x00\x00\x1f\x15\xc4\x89\x00\x00\x00\x0d\
            IDAT\x78\x9c\x63\x60\x68\xf8\xff\x1f\x00\x04\x82\x02\x7f\xe7\xd8\x5a\x6c\
            \x00\x00\x00\x00IEND\xae\x42\x60\x82"
    }

    #[test]
    fn renders_svg_files_at_the_requested_size() {
        use std::io::Write as _;

        let renderer = SvgRenderer::new(Arc::new(()));
        let root = std::env::temp_dir().join(format!("ktfm-test-svg-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let svg = root.join("vector.svg");
        std::fs::File::create(&svg)
            .unwrap()
            .write_all(
                br##"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="32">
                    <rect width="64" height="32" fill="#336699"/>
                </svg>"##,
            )
            .unwrap();
        let image = super::render_svg(&svg, 96, &renderer).expect("应能渲染 SVG");
        // 保持纵横比：宽为请求尺寸，高按 2:1 缩小。
        assert_eq!(
            image.size(0),
            gpui_kit::size(DevicePixels(96), DevicePixels(48))
        );

        let broken = root.join("broken.svg");
        std::fs::File::create(&broken)
            .unwrap()
            .write_all(b"<svg xmlns=\"http://www.w3.org/2000/svg\"")
            .unwrap();
        assert!(super::render_svg(&broken, 96, &renderer).is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn keys_follow_file_metadata_and_skip_entries_without_it() {
        let mut entry = Entry {
            origin: vfs::EntryOrigin::Local,
            identity: None,
            name: "image.png".into(),
            path: "/photos/image.png".into(),
            kind: EntryKind::File,
            size: Some(4096),
            modified: Some(UNIX_EPOCH),
            created: None,
            accessed: None,
            access: None,
        };
        let before = ThumbnailKey::new(&entry).unwrap();
        assert_eq!(before, ThumbnailKey::new(&entry).unwrap());
        entry.modified = Some(UNIX_EPOCH + Duration::from_nanos(1));
        assert_ne!(before, ThumbnailKey::new(&entry).unwrap());
        entry.modified = None;
        assert!(ThumbnailKey::new(&entry).is_none());
    }
}
