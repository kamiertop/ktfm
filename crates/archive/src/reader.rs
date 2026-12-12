//! libarchive 读取器，仅向提取层暴露普通文件和目录。

use std::ffi::{CStr, c_char, c_int, c_uint, c_void};
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{self, NonNull};

use zeroize::Zeroizing;

use crate::format::CompressKind;
use crate::{ArchivePasswordError, JobControl};

const ARCHIVE_EOF: c_int = 1;
const ARCHIVE_FORMAT_EMPTY: c_int = 0x60000;
const ARCHIVE_FORMAT_RAW: c_int = 0x90000;
const ARCHIVE_FILTER_GZIP: c_int = 1;
const ARCHIVE_FILTER_BZIP2: c_int = 2;
const ARCHIVE_FILTER_XZ: c_int = 6;
const ARCHIVE_FILTER_ZSTD: c_int = 14;
const AE_IFDIR: c_uint = 0o040_000;
const AE_IFREG: c_uint = 0o100_000;

// SAFETY: 声明与 libarchive 的 Linux C ABI 一致，仅供本模块调用。
#[allow(unsafe_code)]
#[link(name = "archive")]
unsafe extern "C" {
    fn archive_read_has_encrypted_entries(reader: *mut c_void) -> c_int;
    fn archive_read_add_passphrase(reader: *mut c_void, passphrase: *const c_char) -> c_int;
    fn archive_filter_bytes(reader: *mut c_void, filter: c_int) -> i64;
    fn archive_read_new() -> *mut c_void;
    fn archive_read_free(reader: *mut c_void) -> c_int;
    fn archive_read_support_filter_by_code(reader: *mut c_void, code: c_int) -> c_int;
    fn archive_read_support_format_tar(reader: *mut c_void) -> c_int;
    fn archive_read_support_format_zip(reader: *mut c_void) -> c_int;
    fn archive_read_support_format_7zip(reader: *mut c_void) -> c_int;
    fn archive_read_support_format_rar(reader: *mut c_void) -> c_int;
    fn archive_read_support_format_rar5(reader: *mut c_void) -> c_int;
    fn archive_read_support_format_empty(reader: *mut c_void) -> c_int;
    fn archive_read_support_format_raw(reader: *mut c_void) -> c_int;
    fn archive_read_open_fd(reader: *mut c_void, fd: c_int, block_size: usize) -> c_int;
    fn archive_read_next_header(reader: *mut c_void, entry: *mut *mut c_void) -> c_int;
    fn archive_read_data(reader: *mut c_void, buffer: *mut c_void, size: usize) -> isize;
    fn archive_error_string(reader: *mut c_void) -> *const c_char;
    fn archive_format(reader: *mut c_void) -> c_int;
    fn archive_filter_code(reader: *mut c_void, index: c_int) -> c_int;
    fn archive_entry_filetype(entry: *mut c_void) -> c_uint;
    fn archive_entry_size(entry: *mut c_void) -> i64;
    fn archive_entry_perm(entry: *mut c_void) -> libc::mode_t;
    fn archive_entry_pathname(entry: *mut c_void) -> *const c_char;
    fn archive_entry_hardlink(entry: *mut c_void) -> *const c_char;
}

/// 让 libarchive 把归档中的 Unicode 文件名转换成 UTF-8，仅影响当前线程。
pub(super) struct Utf8Locale {
    current: libc::locale_t,
    previous: libc::locale_t,
}

impl Utf8Locale {
    pub(super) fn enter() -> io::Result<Self> {
        // SAFETY: 新区域设置由当前实例持有，线程原本的设置在 Drop 时恢复。
        #[allow(unsafe_code)]
        unsafe {
            let current =
                libc::newlocale(libc::LC_CTYPE_MASK, c"C.UTF-8".as_ptr(), ptr::null_mut());
            if current.is_null() {
                return Err(io::Error::last_os_error());
            }
            let previous = libc::uselocale(current);
            if previous.is_null() {
                let error = io::Error::last_os_error();
                libc::freelocale(current);
                return Err(error);
            }
            Ok(Self { current, previous })
        }
    }
}

impl Drop for Utf8Locale {
    fn drop(&mut self) {
        // SAFETY: previous 是同一线程上保存的设置，切回后 current 不再被使用。
        #[allow(unsafe_code)]
        unsafe {
            libc::uselocale(self.previous);
            libc::freelocale(self.current);
        }
    }
}

pub(super) struct Reader<'a> {
    handle: NonNull<c_void>,
    source: File,
    raw_filter: Option<c_int>,
    password_supplied: bool,
    progress: Option<&'a JobControl>,
}

pub(super) enum Entry {
    Directory(PathBuf),
    File { path: PathBuf, mode: u32, size: u64 },
    Raw,
    EmptyRaw,
}

impl<'a> Reader<'a> {
    pub(super) fn open(
        source: File,
        kind: CompressKind,
        password: Option<&str>,
        progress: Option<&'a JobControl>,
    ) -> io::Result<Self> {
        use CompressKind::{Bzip2, Flate2, Rar, SevenZip, Tar, UnSupported, Xz2, Zip, Zstd};

        // SAFETY: 分配独占的读取器，成功后由 Drop 释放。
        #[allow(unsafe_code)]
        let handle = NonNull::new(unsafe { archive_read_new() })
            .ok_or_else(|| io::Error::other("无法创建归档读取器"))?;
        let raw_filter = match kind {
            Flate2 => Some(ARCHIVE_FILTER_GZIP),
            Bzip2 => Some(ARCHIVE_FILTER_BZIP2),
            Xz2 => Some(ARCHIVE_FILTER_XZ),
            Zstd => Some(ARCHIVE_FILTER_ZSTD),
            _ => None,
        };
        let reader = Self {
            handle,
            source,
            raw_filter,
            password_supplied: password.is_some(),
            progress,
        };
        let ptr = handle.as_ptr();
        // SAFETY: ptr 是本函数独占的有效读取器，文件描述符由 reader 保持打开。
        #[allow(unsafe_code)]
        unsafe {
            match kind {
                Tar => {
                    for filter in [
                        ARCHIVE_FILTER_GZIP,
                        ARCHIVE_FILTER_BZIP2,
                        ARCHIVE_FILTER_XZ,
                        ARCHIVE_FILTER_ZSTD,
                    ] {
                        // 某个过滤器不可用时，仍可尝试其他 tar 格式。
                        archive_read_support_filter_by_code(ptr, filter);
                    }
                    reader.check(archive_read_support_format_tar(ptr))?;
                }
                Zip => reader.check(archive_read_support_format_zip(ptr))?,
                SevenZip => reader.check(archive_read_support_format_7zip(ptr))?,
                Rar => {
                    reader.check(archive_read_support_format_rar(ptr))?;
                    reader.check(archive_read_support_format_rar5(ptr))?;
                }
                Flate2 | Bzip2 | Xz2 | Zstd => {
                    if let Some(filter) = raw_filter {
                        reader.check(archive_read_support_filter_by_code(ptr, filter))?;
                    }
                    reader.check(archive_read_support_format_raw(ptr))?;
                    reader.check(archive_read_support_format_empty(ptr))?;
                }
                UnSupported => return Err(io::ErrorKind::Unsupported.into()),
            }
            if let Some(password) = password {
                if password.is_empty() || password.contains('\0') {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "请输入有效的密码",
                    ));
                }
                let mut secret = Zeroizing::new(Vec::with_capacity(password.len() + 1));
                secret.extend_from_slice(password.as_bytes());
                secret.push(0);
                reader.check(archive_read_add_passphrase(ptr, secret.as_ptr().cast()))?;
            }
            reader.check(archive_read_open_fd(
                ptr,
                reader.source.as_raw_fd(),
                64 * 1024,
            ))?;
        }
        Ok(reader)
    }

    fn check(&self, status: c_int) -> io::Result<()> {
        if status == 0 {
            Ok(())
        } else {
            Err(self.error())
        }
    }

    fn error(&self) -> io::Error {
        // SAFETY: 错误字符串归读取器所有，在下一次调用前拷贝。
        #[allow(unsafe_code)]
        let message = unsafe {
            let text = archive_error_string(self.handle.as_ptr());
            (!text.is_null()).then(|| CStr::from_ptr(text).to_string_lossy().into_owned())
        };
        io::Error::other(message.unwrap_or_else(|| "无法读取归档".to_owned()))
    }

    fn entry_error(&self) -> io::Error {
        // SAFETY: 仅在成功识别格式后查询加密状态。打开失败时直接读取错误文本。
        #[allow(unsafe_code)]
        let encrypted = unsafe {
            let reader = self.handle.as_ptr();
            archive_format(reader) != 0 && archive_read_has_encrypted_entries(reader) > 0
        };
        if encrypted {
            io::Error::other(ArchivePasswordError {
                retry: self.password_supplied,
            })
        } else {
            self.error()
        }
    }

    fn update_progress(&self) {
        if let Some(progress) = self.progress {
            // SAFETY: 读取器仍有效，-1 表示读取最外层输入的字节数。
            #[allow(unsafe_code)]
            let count = unsafe { archive_filter_bytes(self.handle.as_ptr(), -1) };
            if let Ok(count) = u64::try_from(count) {
                progress.set_completed(count);
            }
        }
    }

    pub(super) fn next_entry(&mut self) -> io::Result<Option<Entry>> {
        let reader = self.handle.as_ptr();
        let mut entry = ptr::null_mut();
        // SAFETY: 读取器仍有效，entry 在读取下一个成员前由读取器持有。
        #[allow(unsafe_code)]
        unsafe {
            let status = archive_read_next_header(reader, &raw mut entry);
            if status != 0 && status != ARCHIVE_EOF {
                return Err(self.entry_error());
            }
            self.update_progress();
            if let Some(filter) = self.raw_filter {
                if archive_filter_code(reader, 0) == filter {
                    match archive_format(reader) {
                        ARCHIVE_FORMAT_RAW if status == 0 => return Ok(Some(Entry::Raw)),
                        ARCHIVE_FORMAT_EMPTY if status == ARCHIVE_EOF => {
                            return Ok(Some(Entry::EmptyRaw));
                        }
                        _ => {}
                    }
                }
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "压缩内容与后缀不符",
                ));
            }
            if status == ARCHIVE_EOF {
                return Ok(None);
            }
            let name = archive_entry_pathname(entry);
            if name.is_null() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "归档成员缺少路径",
                ));
            }
            let path = Path::new(std::ffi::OsStr::from_bytes(CStr::from_ptr(name).to_bytes()));
            match archive_entry_filetype(entry) {
                AE_IFDIR => Ok(Some(Entry::Directory(path.to_owned()))),
                AE_IFREG if archive_entry_hardlink(entry).is_null() => Ok(Some(Entry::File {
                    path: path.to_owned(),
                    mode: archive_entry_perm(entry) as u32,
                    size: u64::try_from(archive_entry_size(entry)).unwrap_or_default(),
                })),
                _ => Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!("归档包含链接或特殊文件：{}", path.display()),
                )),
            }
        }
    }
}

impl Read for Reader<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        // SAFETY: 缓冲区在调用期间可写，读取器最多写入 buffer.len() 字节。
        #[allow(unsafe_code)]
        let count = unsafe {
            archive_read_data(
                self.handle.as_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
            )
        };
        let count = usize::try_from(count).map_err(|_| self.entry_error())?;
        self.update_progress();
        Ok(count)
    }
}

impl Drop for Reader<'_> {
    fn drop(&mut self) {
        // SAFETY: handle 由当前实例独占且仅在这里释放。
        #[allow(unsafe_code)]
        unsafe {
            archive_read_free(self.handle.as_ptr())
        };
    }
}
