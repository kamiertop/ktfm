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
use std::time::{Duration, Instant};

use gpui_kit::{
    Context, DevicePixels, Entity, Image, ImageFormat, Priority, RenderImage, SvgRenderer, SvgSize,
    WeakEntity,
};
use sys::desktop_thumbnail::{
    DesktopThumbnailFactory, DesktopThumbnailSize, ThumbnailCancellation,
};
use sys::thumbnail_cache::ThumbnailCache;
use uuid::Uuid;

use super::App;
use super::file_area::{GridPreview, PreviewAvailability};

mod memory;
use memory::{CachedThumbnail, ThumbnailMemory, ThumbnailState};
pub(super) use memory::{ThumbnailKey, ThumbnailPriority};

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

/// 文件管理窗口和独立选择器共享缓存、生成队列和取消逻辑。
pub(super) trait ThumbnailHost: Sized + 'static {
    fn thumbnail_cache(&mut self) -> &mut Thumbnails;
    fn thumbnail_panes(&self) -> Vec<Uuid>;
    fn thumbnail_ready(_cx: &mut Context<Self>) {}
}

impl ThumbnailHost for App {
    fn thumbnail_cache(&mut self) -> &mut Thumbnails {
        &mut self.thumbnails
    }
    fn thumbnail_panes(&self) -> Vec<Uuid> {
        self.visible_thumbnail_panes()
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

    pub(super) fn set_desktop_preference(
        &mut self,
        prefer: bool,
        cx: &mut Context<impl ThumbnailHost>,
    ) {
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
        cx: &mut Context<impl ThumbnailHost>,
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

    fn read(&mut self, key: ThumbnailKey, device_size: u16, cx: &Context<impl ThumbnailHost>) {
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
        let job = cx.background_executor().spawn_with_priority(self.job_priority(&key), async move {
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
                let visible_panes = app.thumbnail_panes();
                let cache = app.thumbnail_cache();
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
        cx: &Context<impl ThumbnailHost>,
    ) {
        let Some(delay) = key
            .modified
            .elapsed()
            .ok()
            .and_then(|age| STABLE_FILE_AGE.checked_sub(age))
        else {
            self.enqueue_generation(key);
            return;
        };
        let timer = cx.background_executor().timer(delay);
        cx.spawn(async move |app, cx| {
            timer.await;
            if !cancelled.is_cancelled() {
                let _ = app.update(cx, |app, cx| {
                    let visible_panes = app.thumbnail_panes();
                    app.thumbnail_cache().enqueue_generation(key);
                    app.thumbnail_cache().pump(&visible_panes, cx);
                });
            }
        })
        .detach();
    }

    fn job_priority(&self, key: &ThumbnailKey) -> Priority {
        if self.is_pinned(key) {
            Priority::Medium
        } else {
            Priority::Low
        }
    }

    fn enqueue_generation(&mut self, key: ThumbnailKey) {
        // 可见项缺少生成槽位时，让一个已无人查看的任务退出。等原任务回调再释放计数。
        if self.generating >= self.generation_limit
            && self.is_pinned(&key)
            && let Some(obsolete) = self.pending.iter().find_map(|(key, pending)| {
                (pending.generating && pending.panes.is_empty()).then(|| key.clone())
            })
            && let Some(pending) = self.pending.remove(&obsolete)
        {
            pending.cancelled.cancel();
        }
        self.backlog.push_back(key);
    }

    /// 优先服务选中窗格，忽略已经滚出网格绑定范围的预览。
    pub(super) fn pump(&mut self, visible_panes: &[Uuid], cx: &mut Context<impl ThumbnailHost>) {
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

    fn start_generation(&mut self, key: ThumbnailKey, cx: &mut Context<impl ThumbnailHost>) {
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
        // 没有可见项等待时，允许已启动的生成继续写入共享缓存。
        pending.generating = true;
        let cancelled = pending.cancelled.clone();
        let executor = cx.background_executor().clone();
        let stopped = cancelled.clone();
        // 可见项使用普通优先级，预取只占后台空闲槽位。
        let priority = self.job_priority(&key);
        let job = cx
            .background_executor()
            .spawn_with_priority(priority, async move {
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
                let visible_panes = app.thumbnail_panes();
                let cache = app.thumbnail_cache();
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

    fn finish<T: ThumbnailHost>(
        &mut self,
        key: ThumbnailKey,
        state: ThumbnailState,
        cx: &mut Context<T>,
    ) {
        T::thumbnail_ready(cx);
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

    fn evict(&mut self, cx: &mut Context<impl ThumbnailHost>) {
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

    fn drop_entry(entry: CachedThumbnail, cx: &mut Context<impl ThumbnailHost>) {
        if let ThumbnailState::Ready(image) = entry.state {
            refresh_previews(&entry.previews, cx);
            cx.drop_image(image, None);
        }
    }
}

fn refresh_previews(previews: &[WeakEntity<GridPreview>], cx: &mut Context<impl ThumbnailHost>) {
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
mod tests;
