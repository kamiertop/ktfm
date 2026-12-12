//! 加密 7z 的读写。成员路径校验和临时目录由归档层统一负责。

use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use sevenz_rust2::encoder_options::AesEncoderOptions;
use sevenz_rust2::{ArchiveEntry, ArchiveReader, ArchiveWriter, EncoderMethod, Error, Password};

use crate::control::CheckedRead;
use crate::extract::{member_path, write_file};
use crate::{ArchivePasswordError, JobControl};

pub(super) fn writer(file: File, password: &str) -> io::Result<ArchiveWriter<File>> {
    let mut writer = ArchiveWriter::new(file).map_err(seven_zip_error)?;
    writer
        .set_content_methods(vec![
            AesEncoderOptions::new(Password::from(password)).into(),
            EncoderMethod::LZMA2.into(),
        ])
        .set_encrypt_header(true);
    Ok(writer)
}

pub(super) fn append(
    writer: &mut ArchiveWriter<File>,
    file: &File,
    path: &Path,
    metadata: &Metadata,
    control: &JobControl,
) -> io::Result<()> {
    let name = path.to_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "7z 成员名称必须是有效的 Unicode",
        )
    })?;
    if metadata.is_dir() {
        writer
            .push_archive_entry(ArchiveEntry::new_directory(name), None::<File>)
            .map_err(seven_zip_error)?;
    } else {
        let input = CheckedRead::new(file.take(metadata.len()), control).counting();
        let mut entry = ArchiveEntry::new_file(name);
        entry.has_windows_attributes = true;
        entry.windows_attributes = 0x8000 | ((metadata.mode() & 0xffff) << 16);
        let entry = writer
            .push_archive_entry(entry, Some(input))
            .map_err(seven_zip_error)?;
        if entry.size != metadata.len() || file.metadata()?.len() != metadata.len() {
            return Err(io::Error::other(format!(
                "文件在压缩过程中发生变化：{}",
                path.display()
            )));
        }
    }
    Ok(())
}

pub(super) fn extract(
    file: File,
    root: &Path,
    password: &str,
    control: &JobControl,
) -> io::Result<()> {
    let input = CheckedRead::new(file, control);
    let mut reader =
        ArchiveReader::new_with_memory_limit(input, Password::from(password), 512 * 1024)
            .map_err(|error| password_error(error, control))?;
    reader.set_thread_count(1);
    let total = reader
        .archive()
        .files
        .iter()
        .fold(0u64, |sum, entry| sum.saturating_add(entry.size));
    vfs::check_space(root, total)?;
    control.set_total(total);
    reader
        .for_each_entries(|entry, data| {
            control.check()?;
            // 7z 的高位属性可携带 Unix 文件类型，低位的重解析点也不能提取。
            let attrs = entry.windows_attributes;
            let file_type = (attrs >> 16) & 0o170_000;
            if entry.is_anti_item
                || attrs & 0x400 != 0
                || !matches!(file_type, 0 | 0o040_000 | 0o100_000)
            {
                return Err(
                    io::Error::new(io::ErrorKind::Unsupported, "归档包含链接或特殊文件").into(),
                );
            }
            let target = member_path(root, Path::new(&entry.name))?;
            if entry.is_directory {
                fs::create_dir_all(target)?;
            } else {
                write_file(
                    &mut CheckedRead::new(data, control).counting(),
                    &target,
                    if entry.has_windows_attributes && attrs & 0x8000 != 0 {
                        attrs >> 16
                    } else {
                        0
                    },
                    control,
                )?;
            }
            Ok(true)
        })
        .map_err(|error| password_error(error, control))
}

fn seven_zip_error(error: Error) -> io::Error {
    match error {
        Error::Io(error, _) => error,
        other => io::Error::other(other),
    }
}

fn password_error(error: Error, control: &JobControl) -> io::Error {
    if let Err(cancelled) = control.check() {
        return cancelled;
    }
    match error {
        Error::MaybeBadPassword(_)
        | Error::PasswordRequired
        | Error::ChecksumVerificationFailed => {
            io::Error::other(ArchivePasswordError { retry: true })
        }
        other => seven_zip_error(other),
    }
}
