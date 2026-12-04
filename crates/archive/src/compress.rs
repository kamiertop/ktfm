//! 将选中项目写入临时压缩包，关闭写入器后再发布。

use std::ffi::{CStr, CString, OsStr, c_char, c_int, c_void};
use std::fs::{File, Metadata};
use std::io::{self, Read, Write};
use std::num::NonZeroUsize;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::thread::available_parallelism;

use rustix::fs::{Dir, Mode, OFlags, openat};

use zeroize::Zeroizing;

use crate::JobControl;
use crate::control::CheckedRead;
use crate::format::CompressionFormat;
use crate::reader::Utf8Locale;
use crate::sevenzip;
use vfs::OutputDirectory;

const INPUT_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::NONBLOCK)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

// SAFETY: 声明与 libarchive 的 Linux C ABI 一致，仅供本模块调用。
#[allow(unsafe_code)]
#[link(name = "archive")]
unsafe extern "C" {
    fn archive_write_new() -> *mut c_void;
    fn archive_write_set_format_zip(writer: *mut c_void) -> c_int;
    fn archive_write_set_format_7zip(writer: *mut c_void) -> c_int;
    fn archive_write_set_format_pax_restricted(writer: *mut c_void) -> c_int;
    fn archive_write_add_filter_by_name(writer: *mut c_void, name: *const c_char) -> c_int;
    fn archive_write_set_options(writer: *mut c_void, options: *const c_char) -> c_int;
    fn archive_write_set_passphrase(writer: *mut c_void, password: *const c_char) -> c_int;
    fn archive_write_open_fd(writer: *mut c_void, fd: c_int) -> c_int;
    fn archive_write_header(writer: *mut c_void, entry: *mut c_void) -> c_int;
    fn archive_write_data(writer: *mut c_void, data: *const c_void, size: usize) -> isize;
    fn archive_write_finish_entry(writer: *mut c_void) -> c_int;
    fn archive_write_close(writer: *mut c_void) -> c_int;
    fn archive_write_free(writer: *mut c_void) -> c_int;
    fn archive_error_string(writer: *mut c_void) -> *const c_char;
    fn archive_entry_new() -> *mut c_void;
    fn archive_entry_free(entry: *mut c_void);
    fn archive_entry_set_pathname(entry: *mut c_void, name: *const c_char);
    fn archive_entry_set_mode(entry: *mut c_void, mode: libc::mode_t);
    fn archive_entry_set_size(entry: *mut c_void, size: i64);
    fn archive_entry_set_mtime(entry: *mut c_void, secs: libc::time_t, nanos: libc::c_long);
}

pub(super) fn compress(
    sources: &[PathBuf],
    name: &OsStr,
    format: CompressionFormat,
    password: Option<&str>,
    control: &JobControl,
) -> io::Result<PathBuf> {
    control.check()?;
    if format.requires_password() != password.is_some()
        || password.is_some_and(|value| value.is_empty() || value.contains('\0'))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "压缩格式与密码设置不符",
        ));
    }
    if Path::new(name).file_name() != Some(name) || name.as_bytes().contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "请输入有效的文件名",
        ));
    }
    let first = sources.first().ok_or(io::ErrorKind::InvalidInput)?;
    let parent = first.parent().ok_or(io::ErrorKind::InvalidInput)?;
    if sources.iter().any(|path| path.parent() != Some(parent)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "请选择同一目录中的项目",
        ));
    }
    let directory = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let directory = OutputDirectory::open(directory)?;
    let input = directory.file();
    let mut total = 0u64;
    append_sources(input, sources, control, |_, _, metadata| {
        if metadata.is_file() {
            total = total.saturating_add(metadata.len());
        }
        Ok(())
    })?;
    control.set_total(total);
    let staging = directory.temporary(".ktfm-compress-")?;
    let staged = staging.path().join("output");
    let output = File::create_new(&staged)?;
    if format == CompressionFormat::EncryptedSevenZip
        && let Some(password) = password
    {
        let mut writer = sevenzip::writer(output, password)?;
        append_sources(input, sources, control, |file, path, metadata| {
            sevenzip::append(&mut writer, file, path, metadata, control)
        })?;
        control.check()?;
        writer.finish()?.sync_all()?;
    } else {
        let _locale = Utf8Locale::enter()?;
        let mut writer = Writer::open(output, format, password)?;
        append_sources(input, sources, control, |file, path, metadata| {
            writer.append_entry(file, path, metadata, control)
        })?;
        control.check()?;
        writer.finish()?;
    }
    control.begin_publish()?;
    directory.publish(&staged, name, Some(OsStr::new(format.extension())))
}

fn append_sources(
    directory: &File,
    sources: &[PathBuf],
    control: &JobControl,
    mut write: impl FnMut(&File, &Path, &Metadata) -> io::Result<()>,
) -> io::Result<()> {
    for source in sources {
        control.check()?;
        let component = source.file_name().ok_or(io::ErrorKind::InvalidInput)?;
        let file = File::from(openat(directory, component, INPUT_FLAGS, Mode::empty())?);
        append(file, Path::new(component), control, &mut write)?;
    }
    Ok(())
}

fn append(
    file: File,
    path: &Path,
    control: &JobControl,
    write: &mut impl FnMut(&File, &Path, &Metadata) -> io::Result<()>,
) -> io::Result<()> {
    control.check()?;
    let metadata = file.metadata()?;
    if metadata.is_dir() {
        write(&file, path, &metadata)?;
        // 保持目录描述符有效，避免递归时跟随被替换的链接。
        append_children(&file, path, control, write)?;
    } else if metadata.is_file() {
        write(&file, path, &metadata)?;
    } else {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("无法压缩特殊文件：{}", path.display()),
        ));
    }
    Ok(())
}

fn append_children(
    directory: &File,
    path: &Path,
    control: &JobControl,
    write: &mut impl FnMut(&File, &Path, &Metadata) -> io::Result<()>,
) -> io::Result<()> {
    for child in Dir::read_from(directory)? {
        control.check()?;
        let child = child?;
        let name = child.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        let member = path.join(OsStr::from_bytes(name.to_bytes()));
        let file = File::from(openat(directory, name, INPUT_FLAGS, Mode::empty())?);
        append(file, &member, control, write)?;
    }
    Ok(())
}

struct Writer {
    handle: NonNull<c_void>,
    output: File,
}

impl Writer {
    fn open(output: File, format: CompressionFormat, password: Option<&str>) -> io::Result<Self> {
        // SAFETY: 分配独占的写入器，文件描述符由 Writer 保持打开。
        #[allow(unsafe_code)]
        unsafe {
            let handle = NonNull::new(archive_write_new())
                .ok_or_else(|| io::Error::other("无法创建归档写入器"))?;
            let writer = Self { handle, output };
            let ptr = handle.as_ptr();
            let (container, filter): (unsafe extern "C" fn(*mut c_void) -> c_int, _) = match format
            {
                CompressionFormat::Zip | CompressionFormat::EncryptedZip => {
                    (archive_write_set_format_zip, None)
                }
                CompressionFormat::SevenZip => (archive_write_set_format_7zip, None),
                CompressionFormat::EncryptedSevenZip => {
                    return Err(io::ErrorKind::Unsupported.into());
                }
                CompressionFormat::Tar => (archive_write_set_format_pax_restricted, None),
                CompressionFormat::TarGz => {
                    (archive_write_set_format_pax_restricted, Some(c"gzip"))
                }
                CompressionFormat::TarBz2 => {
                    (archive_write_set_format_pax_restricted, Some(c"bzip2"))
                }
                CompressionFormat::TarXz => (archive_write_set_format_pax_restricted, Some(c"xz")),
                CompressionFormat::TarZst => {
                    (archive_write_set_format_pax_restricted, Some(c"zstd"))
                }
            };
            writer.check(container(ptr))?;
            if let Some(filter) = filter {
                writer.check(archive_write_add_filter_by_name(ptr, filter.as_ptr()))?;
            }
            if format == CompressionFormat::TarZst {
                // 归档任务可以并行，单个任务最多使用四个 Zstd 工作线程。
                let workers = available_parallelism().map_or(1, NonZeroUsize::get).min(4);
                if workers > 1 {
                    let option = CString::new(format!("zstd:threads={workers}"))?;
                    writer.check(archive_write_set_options(ptr, option.as_ptr()))?;
                }
            }
            if let Some(password) = password {
                let mut secret = Zeroizing::new(Vec::with_capacity(password.len() + 1));
                secret.extend_from_slice(password.as_bytes());
                secret.push(0);
                writer.check(archive_write_set_options(
                    ptr,
                    c"zip:encryption=aes256".as_ptr(),
                ))?;
                writer.check(archive_write_set_passphrase(ptr, secret.as_ptr().cast()))?;
            }
            writer.check(archive_write_open_fd(
                handle.as_ptr(),
                writer.output.as_raw_fd(),
            ))?;
            Ok(writer)
        }
    }

    fn append_entry(
        &mut self,
        file: &File,
        path: &Path,
        metadata: &Metadata,
        control: &JobControl,
    ) -> io::Result<()> {
        self.header(path, metadata)?;
        if metadata.is_file() {
            let mut input = CheckedRead::new(file.take(metadata.len()), control).counting();
            if io::copy(&mut input, self)? != metadata.len()
                || file.metadata()?.len() != metadata.len()
            {
                return Err(io::Error::other(format!(
                    "文件在压缩过程中发生变化：{}",
                    path.display()
                )));
            }
        }
        self.finish_entry()
    }

    fn header(&mut self, path: &Path, metadata: &Metadata) -> io::Result<()> {
        let name = CString::new(path.as_os_str().as_bytes())?;
        let size = if metadata.is_file() {
            i64::try_from(metadata.len()).map_err(io::Error::other)?
        } else {
            0
        };
        // 时间戳和模式类型随 Linux 目标的 C ABI 变化。
        #[allow(clippy::useless_conversion)]
        let seconds = libc::time_t::try_from(metadata.mtime()).map_err(io::Error::other)?;
        #[allow(clippy::useless_conversion)]
        let nanos = libc::c_long::try_from(metadata.mtime_nsec()).map_err(io::Error::other)?;
        // SAFETY: libarchive 复制成员路径，写入头部后释放临时成员对象。
        #[allow(unsafe_code)]
        unsafe {
            let entry = NonNull::new(archive_entry_new())
                .ok_or_else(|| io::Error::other("无法创建归档成员"))?;
            let entry = entry.as_ptr();
            archive_entry_set_pathname(entry, name.as_ptr());
            archive_entry_set_mode(entry, metadata.mode() as libc::mode_t);
            archive_entry_set_size(entry, size);
            archive_entry_set_mtime(entry, seconds, nanos);
            let status = archive_write_header(self.handle.as_ptr(), entry);
            archive_entry_free(entry);
            self.check(status)
        }
    }

    fn finish_entry(&mut self) -> io::Result<()> {
        // SAFETY: 写入器和当前成员仍有效。
        #[allow(unsafe_code)]
        let status = unsafe { archive_write_finish_entry(self.handle.as_ptr()) };
        self.check(status)
    }

    fn finish(self) -> io::Result<()> {
        // SAFETY: 写入器和输出文件仍由 self 持有。
        #[allow(unsafe_code)]
        let status = unsafe { archive_write_close(self.handle.as_ptr()) };
        self.check(status)?;
        self.output.sync_all()
    }

    fn check(&self, status: c_int) -> io::Result<()> {
        if status == 0 {
            Ok(())
        } else {
            Err(self.error())
        }
    }

    fn error(&self) -> io::Error {
        // SAFETY: 错误字符串归写入器所有，在下一次调用前拷贝。
        #[allow(unsafe_code)]
        let message = unsafe {
            let text = archive_error_string(self.handle.as_ptr());
            (!text.is_null()).then(|| CStr::from_ptr(text).to_string_lossy().into_owned())
        };
        io::Error::other(message.unwrap_or_else(|| "无法写入压缩包".to_owned()))
    }
}

impl Write for Writer {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        // SAFETY: 缓冲区在调用期间可读，写入器最多读取 buffer.len() 字节。
        #[allow(unsafe_code)]
        let count = unsafe {
            archive_write_data(self.handle.as_ptr(), buffer.as_ptr().cast(), buffer.len())
        };
        usize::try_from(count).map_err(|_| self.error())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        // SAFETY: handle 由当前实例独占，输出文件在释放后才关闭。
        #[allow(unsafe_code)]
        unsafe {
            archive_write_free(self.handle.as_ptr())
        };
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{CompressionFormat, OsStr, io};
    use crate::compress;

    #[test]
    fn zip_round_trips_a_selection_and_preserves_existing_output() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let folder = temp.path().join("照片");
        let file = temp.path().join("清单.txt");
        fs::create_dir_all(folder.join("空目录"))?;
        fs::write(folder.join("图片.txt"), "内容")?;
        fs::write(&file, "清单")?;
        fs::write(temp.path().join("归档.zip"), "已有文件")?;

        let output = compress(
            &[folder, file],
            OsStr::new("归档"),
            CompressionFormat::Zip,
            None,
        )?;
        assert_eq!(output, temp.path().join("归档 (2).zip"));
        assert_eq!(
            fs::read_to_string(temp.path().join("归档.zip"))?,
            "已有文件"
        );
        let unpacked = crate::extract_here(&output)?;
        assert!(unpacked.join("照片/空目录").is_dir());
        assert_eq!(fs::read_to_string(unpacked.join("照片/图片.txt"))?, "内容");
        assert_eq!(fs::read_to_string(unpacked.join("清单.txt"))?, "清单");
        Ok(())
    }

    #[test]
    fn concurrent_compressions_publish_separate_outputs() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("清单.txt");
        fs::write(&source, "内容")?;
        let run = || {
            compress(
                std::slice::from_ref(&source),
                OsStr::new("归档"),
                CompressionFormat::Zip,
                None,
            )
        };
        std::thread::scope(|scope| {
            let first = scope.spawn(run);
            let second = run()?;
            let first = first.join().unwrap()?;
            assert_ne!(first, second);
            for result in [first, second] {
                assert_eq!(fs::read_to_string(crate::extract_here(&result)?)?, "内容");
            }
            Ok(())
        })
    }

    #[test]
    fn formats_use_the_selected_encoding_and_keep_the_extension_when_numbered() -> io::Result<()> {
        use crate::{JobControl, compress_controlled, extract_controlled};
        use CompressionFormat::{SevenZip, Tar, TarBz2, TarGz, TarXz, TarZst};

        let temp = tempfile::tempdir()?;
        let source = temp.path().join("文件.txt");
        fs::write(&source, "内容")?;

        for (format, offset, signature) in [
            (Tar, 257, &b"ustar"[..]),
            (TarGz, 0, &b"\x1f\x8b"[..]),
            (TarBz2, 0, &b"BZh"[..]),
            (TarXz, 0, &b"\xfd7zXZ\0"[..]),
            (TarZst, 0, &b"\x28\xb5\x2f\xfd"[..]),
            (SevenZip, 0, &b"7z\xbc\xaf\x27\x1c"[..]),
        ] {
            let suffix = format.extension();
            fs::write(temp.path().join(format!("自定义.{suffix}")), "已有文件")?;
            let compression = JobControl::default();
            let output = compress_controlled(
                std::slice::from_ref(&source),
                OsStr::new("自定义"),
                format,
                None,
                &compression,
            )?;
            let size = fs::metadata(&source)?.len();
            assert_eq!(compression.progress(), Some((size, size)));
            assert_eq!(output, temp.path().join(format!("自定义 (2).{suffix}")));
            assert_eq!(
                fs::read(&output)?.get(offset..offset + signature.len()),
                Some(signature)
            );
            let extraction = JobControl::default();
            assert_eq!(
                fs::read_to_string(extract_controlled(&output, None, &extraction)?)?,
                "内容"
            );
            if format == SevenZip {
                assert_eq!(extraction.progress(), None);
            } else {
                let (processed, total) = extraction.progress().unwrap();
                assert_eq!(total, fs::metadata(&output)?.len());
                assert!(processed > 0 && processed <= total);
            }
        }
        Ok(())
    }

    #[test]
    fn encrypted_seven_zip_requests_password_and_round_trips() -> io::Result<()> {
        use std::os::unix::fs::PermissionsExt;

        use crate::{ArchivePasswordError, JobControl, extract_controlled};

        let temp = tempfile::tempdir()?;
        let folder = temp.path().join(r"目录\名称");
        fs::create_dir_all(folder.join("空目录"))?;
        fs::write(folder.join(r"文件\名称.txt"), "内容")?;
        fs::set_permissions(
            folder.join(r"文件\名称.txt"),
            fs::Permissions::from_mode(0o755),
        )?;
        let output = compress(
            &[folder],
            OsStr::new("加密"),
            CompressionFormat::EncryptedSevenZip,
            Some("测试密码"),
        )?;
        let missing = crate::extract_here(&output).unwrap_err();
        assert!(
            missing
                .get_ref()
                .and_then(|error| error.downcast_ref::<ArchivePasswordError>())
                .is_some_and(|error| !error.retry),
            "{missing}"
        );
        let wrong =
            extract_controlled(&output, Some("错误密码"), &JobControl::default()).unwrap_err();
        assert!(
            wrong
                .get_ref()
                .and_then(|error| error.downcast_ref::<ArchivePasswordError>())
                .is_some_and(|error| error.retry),
            "{wrong}"
        );
        let target = extract_controlled(&output, Some("测试密码"), &JobControl::default())?;
        assert!(target.join("空目录").is_dir());
        let extracted = target.join(r"文件\名称.txt");
        assert_eq!(fs::read_to_string(&extracted)?, "内容");
        assert_ne!(fs::metadata(extracted)?.permissions().mode() & 0o100, 0);
        Ok(())
    }

    #[test]
    fn cancelled_archive_jobs_do_not_publish_outputs() -> io::Result<()> {
        use crate::{JobControl, compress_controlled, extract_controlled};

        let temp = tempfile::tempdir()?;
        let source = temp.path().join("文件.txt");
        fs::write(&source, "内容")?;
        let sources = std::slice::from_ref(&source);
        let cancelled = JobControl::default();
        cancelled.cancel();
        let name = OsStr::new("压缩包");
        let format = CompressionFormat::Zip;
        assert!(compress_controlled(sources, name, format, None, &cancelled).is_err());
        assert_eq!(fs::read_dir(temp.path())?.count(), 1);

        let output = compress(sources, name, format, None)?;
        assert!(extract_controlled(&output, None, &cancelled).is_err());
        assert_eq!(fs::read_dir(temp.path())?.count(), 2);
        Ok(())
    }

    #[test]
    fn encrypted_zip_requires_a_password_and_cannot_be_unpacked_without_one() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let source = temp.path().join("文件.txt");
        fs::write(&source, "内容")?;
        let sources = std::slice::from_ref(&source);
        let name = OsStr::new("加密");
        let format = CompressionFormat::EncryptedZip;
        assert!(compress(sources, name, format, None).is_err());
        let output = compress(sources, name, format, Some("测试密码"))?;
        assert_eq!(output, temp.path().join("加密.zip"));
        let missing = crate::extract_here(&output).unwrap_err();
        assert!(
            missing
                .get_ref()
                .and_then(|error| error.downcast_ref::<crate::ArchivePasswordError>())
                .is_some_and(|error| !error.retry)
        );
        assert_eq!(fs::read_dir(temp.path())?.count(), 2);
        let extracted =
            crate::extract_controlled(&output, Some("测试密码"), &crate::JobControl::default())?;
        assert_eq!(fs::read_to_string(extracted)?, "内容");
        Ok(())
    }
}
