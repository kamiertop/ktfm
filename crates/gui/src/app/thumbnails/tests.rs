use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant, UNIX_EPOCH};

use gpui_kit::{DevicePixels, SvgRenderer};
use uuid::Uuid;
use vfs::{Entry, EntryKind};

use super::{
    DesktopThumbnailSize, PendingThumbnail, ThumbnailCancellation, ThumbnailKey, ThumbnailMemory,
    ThumbnailPriority, ThumbnailState, Thumbnails, decode, generation_limit,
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

    // 新目录预取不打断旧任务，首屏缺少槽位时才让出。
    thumbnails.generating = 1;
    thumbnails.generation_limit = 1;
    thumbnails.visible_panes.push(left);
    thumbnails.enqueue_generation(key("/new/nearby.mp4"));
    assert!(!shared_cancelled.is_cancelled());
    let visible = key("/new/visible.mp4");
    thumbnails.update_viewport(
        left,
        HashMap::from([(
            visible.clone(),
            ThumbnailPriority {
                visible: true,
                order: 0,
            },
        )]),
    );
    thumbnails.enqueue_generation(visible);
    assert!(shared_cancelled.is_cancelled());
    assert!(!thumbnails.pending.contains_key(&shared));
    assert_eq!(thumbnails.generating, 1);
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
