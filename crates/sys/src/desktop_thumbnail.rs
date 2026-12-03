//! 可选接入 Nautilus 使用的 GNOME 缩略图工厂及系统缩略图程序。

use std::ffi::{c_char, c_int};
use std::path::Path;
use std::ptr::{NonNull, null_mut};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use gio::glib::{ffi, gobject_ffi, translate::ToGlibPtr as _};
use gio::prelude::{CancellableExt as _, FileExt as _};
use libloading::Library;

type Object = gobject_ffi::GObject;
type Generate = unsafe extern "C" fn(
    *mut Object,
    *const c_char,
    *const c_char,
    *mut gio::ffi::GCancellable,
    *mut *mut ffi::GError,
) -> *mut Object;
type SavePng = unsafe extern "C" fn(
    *mut Object,
    *mut *mut c_char,
    *mut usize,
    *const c_char,
    *mut *mut c_char,
    *mut *mut c_char,
    *mut *mut ffi::GError,
) -> ffi::gboolean;

#[derive(Default)]
pub struct ThumbnailCancellation {
    cancelled: AtomicBool,
    desktop: gio::Cancellable,
}

impl ThumbnailCancellation {
    pub fn cancel(&self) {
        self.cancelled.store(true, Relaxed);
        self.stop_desktop();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }

    pub fn stop_desktop(&self) {
        self.desktop.cancel();
    }
}

/// 对应 GNOME 在 1×、2× 和更高显示缩放下选用的共享缓存档位。
#[derive(Clone, Copy, Default)]
pub enum DesktopThumbnailSize {
    #[default]
    Large = 1,
    ExtraLarge = 2,
    DoubleExtraLarge = 3,
}

impl DesktopThumbnailSize {
    #[must_use]
    pub fn for_scale(scale: f32) -> Self {
        if scale <= 1.0 {
            Self::Large
        } else if scale <= 2.0 {
            Self::ExtraLarge
        } else {
            Self::DoubleExtraLarge
        }
    }

    #[must_use]
    pub fn pixels(self) -> u16 {
        128 << self as u8
    }
}

pub struct DesktopThumbnailFactory {
    factory: NonNull<Object>,
    generate: Generate,
    save_png: SavePng,
    _library: Library,
}

// SAFETY: 工厂跨线程只调用 GNOME 明确标记为线程安全的生成函数，单例在整个进程中有效。
#[allow(unsafe_code)]
unsafe impl Sync for DesktopThumbnailFactory {}
// SAFETY: 动态库句柄和工厂在初始化后只读，工厂不会随线程结束释放。
#[allow(unsafe_code)]
unsafe impl Send for DesktopThumbnailFactory {}

impl DesktopThumbnailFactory {
    /// 从界面主线程初始化，供后台任务共享。
    pub fn init(size: DesktopThumbnailSize) -> Option<&'static Self> {
        static FACTORIES: [OnceLock<Option<DesktopThumbnailFactory>>; 3] =
            [const { OnceLock::new() }; 3];
        FACTORIES[size as usize - 1]
            .get_or_init(|| Self::open(size))
            .as_ref()
    }

    fn open(size: DesktopThumbnailSize) -> Option<Self> {
        gio::SettingsSchemaSource::default()?.lookup("org.gnome.desktop.thumbnailers", true)?;
        // SAFETY: 只加载固定 ABI 版本。函数签名对应 libgnome-desktop 与 GdkPixbuf 的公开 C API，
        // 保存动态库句柄以确保函数地址在工厂存活期间有效。
        #[allow(unsafe_code)]
        unsafe {
            type New = unsafe extern "C" fn(c_int) -> *mut Object;
            let library = Library::new("libgnome-desktop-4.so.2").ok()?;
            let generate = *library
                .get::<Generate>(b"gnome_desktop_thumbnail_factory_generate_thumbnail\0")
                .ok()?;
            let save_png = *library
                .get::<SavePng>(b"gdk_pixbuf_save_to_bufferv\0")
                .ok()?;
            let new = library
                .get::<New>(b"gnome_desktop_thumbnail_factory_new\0")
                .ok()?;
            let factory = NonNull::new(new(size as c_int))?;
            Some(Self {
                factory,
                generate,
                save_png,
                _library: library,
            })
        }
    }

    pub fn thumbnail(&self, path: &Path, cancel: &ThumbnailCancellation) -> Option<Vec<u8>> {
        if cancel.desktop.is_cancelled() || !std::fs::symlink_metadata(path).ok()?.is_file() {
            return None;
        }
        let file = gio::File::for_path(path);
        let uri = file.uri();
        let (content_type, _) = gio::content_type_guess(path.file_name().map(Path::new), None);
        let mime = gio::content_type_get_mime_type(&content_type)?;
        let mut buffer = null_mut();
        let mut len = 0;
        // SAFETY: URI、MIME 和取消句柄在调用期间有效；两个函数允许省略错误输出。
        // 工厂返回的完整 pixbuf 引用用 g_object_unref 释放，PNG 缓冲区用 g_free 释放。
        #[allow(unsafe_code)]
        unsafe {
            let image = NonNull::new((self.generate)(
                self.factory.as_ptr(),
                uri.to_glib_none().0,
                mime.to_glib_none().0,
                cancel.desktop.to_glib_none().0,
                null_mut(),
            ))?;
            let saved = (self.save_png)(
                image.as_ptr(),
                &raw mut buffer,
                &raw mut len,
                c"png".as_ptr(),
                null_mut(),
                null_mut(),
                null_mut(),
            );
            gobject_ffi::g_object_unref(image.as_ptr());
            let buffer = NonNull::new(buffer)?;
            let result = (saved != 0 && len <= 8 * 1024 * 1024)
                .then(|| std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), len).to_vec());
            ffi::g_free(buffer.as_ptr().cast());
            result
        }
    }
}
