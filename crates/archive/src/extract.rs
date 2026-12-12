//! 在私有临时目录解压，完成后一次发布结果。

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path, PathBuf};

use rustix::fs::{Mode, OFlags, open};

use crate::control::CheckedRead;
use crate::format::{CompressKind, suffix};
use crate::reader::{Entry, Reader, Utf8Locale};
use crate::sevenzip;
use crate::{ExtractOptions, JobControl};
use vfs::OutputDirectory;

pub(super) fn extract_to(
    source: &Path,
    options: &ExtractOptions,
    password: Option<&str>,
    control: &JobControl,
) -> io::Result<PathBuf> {
    control.check()?;
    let (kind, stem) = suffix(source).ok_or(io::ErrorKind::Unsupported)?;
    let directory = options
        .directory
        .as_deref()
        .or_else(|| source.parent())
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let fd = open(
        source,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::NOFOLLOW,
        Mode::empty(),
    )?;
    let file = File::from(fd);
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "压缩包必须是普通文件",
        ));
    }
    let directory = OutputDirectory::open(directory)?;
    let staging = directory.temporary(".ktfm-extract-")?;
    let payload = staging.path().join("payload");
    fs::create_dir(&payload)?;

    if matches!(kind, CompressKind::SevenZip)
        && let Some(password) = password
    {
        sevenzip::extract(file, &payload, password, control)?;
    } else {
        let _locale = Utf8Locale::enter()?;
        let progress = matches!(
            kind,
            CompressKind::Tar
                | CompressKind::Flate2
                | CompressKind::Bzip2
                | CompressKind::Xz2
                | CompressKind::Zstd
        )
        .then_some(control);
        if let Some(control) = progress {
            control.set_total(metadata.len());
        }
        let mut reader = Reader::open(file, kind, password, progress)?;
        loop {
            control.check()?;
            let Some(entry) = reader.next_entry()? else {
                break;
            };
            match entry {
                Entry::Directory(path) => fs::create_dir_all(member_path(&payload, &path)?)?,
                Entry::File { path, mode, size } => {
                    vfs::check_space(&payload, size)?;
                    write_file(&mut reader, &member_path(&payload, &path)?, mode, control)?
                }
                Entry::Raw | Entry::EmptyRaw => {
                    let mut empty = io::empty();
                    let input: &mut dyn Read = if matches!(entry, Entry::EmptyRaw) {
                        &mut empty
                    } else {
                        &mut reader
                    };
                    write_file(input, &member_path(&payload, Path::new(stem))?, 0, control)?;
                    break;
                }
            }
        }
    }
    control.begin_publish()?;
    let mut children = fs::read_dir(&payload)?;
    let Some(first) = children.next().transpose()? else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "归档没有可解压的项目",
        ));
    };
    if options.always_create_folder || children.next().transpose()?.is_some() {
        directory.publish(&payload, stem, None)
    } else {
        let name = first.file_name();
        let path = Path::new(&name);
        let (stem, extension) = if first.file_type()?.is_dir() {
            (name.as_os_str(), None)
        } else {
            (path.file_stem().unwrap_or(&name), path.extension())
        };
        directory.publish(&first.path(), stem, extension)
    }
}

pub(super) fn member_path(root: &Path, path: &Path) -> io::Result<PathBuf> {
    let mut target = root.to_owned();
    for component in path.components() {
        match component {
            Component::Normal(name) => target.push(name),
            Component::CurDir => {}
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("归档成员的路径超出解压目录：{}", path.display()),
                ));
            }
        }
    }
    Ok(target)
}

pub(super) fn write_file(
    reader: &mut dyn Read,
    target: &Path,
    mode: u32,
    control: &JobControl,
) -> io::Result<()> {
    let parent = target.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(parent)?;
    // 由 umask 限制新文件权限，只从归档恢复普通执行位。
    let mut output = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o666 | (mode & 0o111))
        .open(target)?;
    io::copy(&mut CheckedRead::new(reader, control), &mut output)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::extract_here;

    fn tar(source: &Path, names: &[&str]) -> io::Result<()> {
        let mut output = File::create(source)?;
        for name in names {
            let mut entry = [0_u8; 1024];
            entry[..name.len()].copy_from_slice(name.as_bytes());
            entry[100..108].copy_from_slice(b"0000644\0");
            entry[124..136].copy_from_slice(b"00000000001\0");
            entry[148..156].fill(b' ');
            entry[156] = b'0';
            let checksum: u32 = entry[..512].iter().copied().map(u32::from).sum();
            entry[148..156].copy_from_slice(format!("{checksum:06o}\0 ").as_bytes());
            entry[512] = b'x';
            output.write_all(&entry)?;
        }
        output.write_all(&[0; 1024])
    }

    #[test]
    fn publishes_single_root_or_groups_multiple_roots_without_overwriting() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let source = directory.path().join("example.TAR");
        tar(&source, &["folder/report.txt"])?;
        let target = extract_here(&source)?;
        assert_eq!(target, directory.path().join("folder"));
        assert_eq!(fs::read(target.join("report.txt"))?, b"x");

        tar(&source, &["report.txt", "second.txt"])?;
        fs::write(directory.path().join("example"), "已有文件")?;
        let target = extract_here(&source)?;
        assert_eq!(target, directory.path().join("example (2)"));
        assert_eq!(fs::read(target.join("second.txt"))?, b"x");
        assert_eq!(
            fs::read_to_string(directory.path().join("example"))?,
            "已有文件"
        );
        Ok(())
    }

    #[test]
    fn concurrent_extracts_use_the_requested_directory_and_keep_existing_names() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let source = root.path().join("example.tar");
        let destination = root.path().join("destination");
        fs::create_dir(&destination)?;
        fs::write(destination.join("example"), "已有文件")?;
        tar(&source, &["report.txt"])?;
        let options = ExtractOptions {
            directory: Some(destination.clone()),
            always_create_folder: true,
        };

        std::thread::scope(|scope| {
            let first =
                scope.spawn(|| crate::extract_to(&source, &options, None, &JobControl::default()));
            let second = crate::extract_to(&source, &options, None, &JobControl::default())?;
            let first = first.join().unwrap()?;
            assert_ne!(first, second);
            for result in [first, second] {
                assert_eq!(result.parent(), Some(destination.as_path()));
                assert_eq!(fs::read(result.join("report.txt"))?, b"x");
            }
            Ok::<_, io::Error>(())
        })?;
        assert_eq!(fs::read_to_string(destination.join("example"))?, "已有文件");
        assert!(!root.path().join("report.txt").exists());
        Ok(())
    }

    #[test]
    fn empty_gzip_stream_extracts_an_empty_file() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let source = directory.path().join("empty.txt.gz");
        // 压缩了零字节的有效 gzip 帧。
        fs::write(
            &source,
            [
                0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x03, 0x00, 0x00, 0x00,
                0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            ],
        )?;
        let target = extract_here(&source)?;
        assert_eq!(target, directory.path().join("empty.txt"));
        assert_eq!(fs::metadata(target)?.len(), 0);
        Ok(())
    }

    #[test]
    fn invalid_archive_returns_an_error_without_leaving_output() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        for name in ["invalid.zip", "invalid.tar", "invalid.7z", "invalid.rar"] {
            let source = directory.path().join(name);
            fs::write(&source, "不是归档")?;
            let error = extract_here(&source).unwrap_err();
            assert!(!error.get_ref().is_some_and(|error| {
                error
                    .downcast_ref::<crate::ArchivePasswordError>()
                    .is_some()
            }));
        }
        assert_eq!(fs::read_dir(directory.path())?.count(), 4);
        Ok(())
    }

    #[test]
    fn extraction_preserves_execution_without_restoring_special_permission_bits() -> io::Result<()>
    {
        let root = tempfile::tempdir()?;
        let source = root.path().join("script");
        fs::write(&source, "#!/bin/sh\nexit 0\n")?;
        fs::set_permissions(&source, fs::Permissions::from_mode(0o4755))?;
        let archive = crate::compress(
            &[source],
            std::ffi::OsStr::new("script"),
            crate::CompressionFormat::Tar,
            None,
        )?;
        let target = extract_here(&archive)?;
        let mode = fs::metadata(target)?.permissions().mode();
        assert_ne!(mode & 0o100, 0);
        assert_eq!(mode & 0o7000, 0);
        Ok(())
    }

    #[test]
    fn unsafe_member_leaves_no_extracted_result() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let source = directory.path().join("example.tar");
        tar(&source, &["report.txt", "../outside.txt"])?;
        assert_eq!(
            extract_here(&source).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(fs::read_dir(directory.path())?.count(), 1);
        Ok(())
    }
}
