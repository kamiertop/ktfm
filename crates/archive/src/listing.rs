//! 只读列举归档内部成员，供免解压预览使用。

use std::fs::File;
use std::io;
use std::path::Path;

use rustix::fs::{Mode, OFlags, open};

use crate::format::suffix;
use crate::reader::{Entry, Reader, Utf8Locale};
use crate::{ArchiveEntry, ArchiveListing};

/// 只读扫描归档文件，返回最多 `limit` 个成员条目及是否被截断。
pub(super) fn list_entries(source: &Path, limit: usize) -> io::Result<ArchiveListing> {
    let (kind, stem) = suffix(source).ok_or(io::ErrorKind::Unsupported)?;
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

    let _locale = Utf8Locale::enter()?;
    let mut reader = Reader::open(file, kind, None, None)?;
    let mut entries = Vec::new();
    let mut truncated = false;
    let mut total_size = 0u64;

    while let Some(entry) = reader.next_entry()? {
        match entry {
            Entry::Directory(path) => {
                if entries.len() < limit {
                    entries.push(ArchiveEntry {
                        path,
                        is_dir: true,
                        size: None,
                    });
                } else {
                    truncated = true;
                    break;
                }
            }
            Entry::File { path, size, .. } => {
                if entries.len() < limit {
                    total_size = total_size.saturating_add(size);
                    entries.push(ArchiveEntry {
                        path,
                        is_dir: false,
                        size: Some(size),
                    });
                } else {
                    truncated = true;
                    break;
                }
            }
            Entry::Raw | Entry::EmptyRaw => {
                let size = matches!(entry, Entry::EmptyRaw).then_some(0);
                if entries.len() < limit {
                    entries.push(ArchiveEntry {
                        path: stem.into(),
                        is_dir: false,
                        size,
                    });
                } else {
                    truncated = true;
                }
                break;
            }
        }
    }

    Ok(ArchiveListing {
        entries,
        truncated,
        total_size,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::{CompressionFormat, compress};

    #[test]
    fn lists_zip_members_without_extracting_and_respects_limit() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let folder = root.path().join("demo");
        fs::create_dir(&folder)?;
        fs::write(folder.join("a.txt"), "hello")?;
        fs::write(folder.join("b.txt"), "world!")?;
        let archive = compress(
            std::slice::from_ref(&folder),
            "demo".as_ref(),
            CompressionFormat::Zip,
            None,
        )?;

        let listing = list_entries(&archive, 50)?;
        assert!(!listing.truncated);
        assert_eq!(listing.total_size, 11);
        assert!(
            listing
                .entries
                .iter()
                .any(|e| e.path == Path::new("demo/a.txt") && e.size == Some(5) && !e.is_dir)
        );
        assert!(
            listing
                .entries
                .iter()
                .any(|e| e.path == Path::new("demo/b.txt") && e.size == Some(6) && !e.is_dir)
        );

        let limited = list_entries(&archive, 1)?;
        assert_eq!(limited.entries.len(), 1);
        assert!(limited.truncated);
        Ok(())
    }
}
