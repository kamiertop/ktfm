use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use std::{fs, io};

use crate::access::{AccessReader, EntryAccess};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// 条目本身的类型。符号链接独立分类，丢失的引用标为 `Missing`。
pub enum EntryKind {
    Directory,
    File,
    Symlink,
    Other,
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryOrigin {
    Local,
    Trash(Box<TrashOrigin>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashOrigin {
    pub original_path: Option<PathBuf>,
    pub deletion_date: Option<String>,
    pub identity: Option<FileIdentity>,
    pub top_level: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileIdentity(u64, u64, i64, i64);

impl FileIdentity {
    pub fn read(path: &Path) -> io::Result<Self> {
        Self::from_metadata(&fs::symlink_metadata(path)?)
    }

    #[must_use]
    pub fn same_inode(self, other: Self) -> bool {
        (self.0, self.1) == (other.0, other.1)
    }

    #[cfg(unix)]
    pub fn from_metadata(metadata: &fs::Metadata) -> io::Result<Self> {
        use std::os::unix::fs::MetadataExt as _;

        Ok(Self(
            metadata.dev(),
            metadata.ino(),
            metadata.ctime(),
            metadata.ctime_nsec(),
        ))
    }

    #[cfg(not(unix))]
    pub fn from_metadata(_: &fs::Metadata) -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// 路径及其已知元数据。无法读取的元数据保留为空。
pub struct Entry {
    pub name: OsString,
    pub path: PathBuf,
    pub origin: EntryOrigin,
    pub identity: Option<FileIdentity>,
    pub kind: EntryKind,
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
    pub accessed: Option<SystemTime>,
    pub access: Option<EntryAccess>,
}

impl Entry {
    #[must_use]
    pub fn deletion_date(&self) -> Option<&str> {
        match &self.origin {
            EntryOrigin::Local => None,
            EntryOrigin::Trash(info) => info.deletion_date.as_deref(),
        }
    }

    /// 回收站条目展示原位置，文件操作仍使用实际路径。
    #[must_use]
    pub fn display_path(&self) -> Option<&Path> {
        match &self.origin {
            EntryOrigin::Local => Some(&self.path),
            EntryOrigin::Trash(info) => info.original_path.as_deref(),
        }
    }

    /// 按 Unix 文件名惯例，以点开头的名称视为隐藏。
    #[must_use]
    pub fn is_hidden(&self) -> bool {
        self.name.as_encoded_bytes().starts_with(b".")
    }
}

#[derive(Debug, PartialEq, Eq)]
/// 一批可读取的条目，连同枚举期间遇到的局部错误数。
#[derive(Clone)]
pub struct Directory {
    pub entries: Vec<Entry>,
    pub read_errors: usize,
}

impl Directory {
    pub fn sort_entries(&mut self) {
        sort_directory_entries(&mut self.entries);
    }
}

/// 枚举当前目录，不递归。取消时返回 Interrupted。
pub fn read_directory(path: &Path, cancelled: impl Fn() -> bool) -> io::Result<Directory> {
    read_directory_inner(path, cancelled, None)
}

/// 每读取 100 项报告一次累积进度，由调用方决定何时提交视图。
pub fn read_directory_progressively(
    path: &Path,
    cancelled: impl Fn() -> bool,
    mut publish: impl FnMut(&Directory),
) -> io::Result<Directory> {
    read_directory_inner(path, cancelled, Some(&mut publish))
}

fn read_directory_inner(
    path: &Path,
    cancelled: impl Fn() -> bool,
    mut publish: Option<&mut dyn FnMut(&Directory)>,
) -> io::Result<Directory> {
    let mut next_batch = 100;
    let check_cancelled = || {
        if cancelled() {
            Err(io::Error::from(io::ErrorKind::Interrupted))
        } else {
            Ok(())
        }
    };

    check_cancelled()?;
    let mut directory = Directory {
        entries: Vec::new(),
        read_errors: 0,
    };

    let mut reader = PathEntryReader::default();
    for item in fs::read_dir(path)? {
        check_cancelled()?;
        let Ok(item) = item else {
            directory.read_errors += 1;
            continue;
        };
        let metadata = item.metadata().ok();
        let kind = match &metadata {
            Some(metadata) => entry_kind(metadata.file_type()),
            None => match item.file_type() {
                Ok(kind) => entry_kind(kind),
                Err(_) => {
                    directory.read_errors += 1;
                    continue;
                }
            },
        };
        directory
            .entries
            .push(reader.build_entry(item.file_name(), item.path(), kind, metadata));
        if directory.entries.len() == next_batch
            && let Some(publish) = publish.as_mut()
        {
            next_batch += 100;
            publish(&directory);
        }
    }

    check_cancelled()?;
    sort_directory_entries(&mut directory.entries);
    check_cancelled()?;
    Ok(directory)
}

/// 只读取监听器报告的路径，并复用其余条目的元数据。
pub fn update_directory<S: std::hash::BuildHasher>(
    previous: &Directory,
    paths: std::collections::HashSet<PathBuf, S>,
    cancelled: impl Fn() -> bool,
) -> io::Result<Directory> {
    let mut reader = PathEntryReader::default();
    let mut entries = Vec::with_capacity(previous.entries.len());
    for entry in &previous.entries {
        if cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if !paths.contains(&entry.path) {
            entries.push(entry.clone());
        }
    }
    // 已移除变更项，按本批最多新增的条目数一次预留，避免新增一个文件导致容量翻倍。
    entries.reserve_exact(paths.len());
    for path in paths {
        if cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        match reader.try_read(path) {
            Ok(entry) => entries.push(entry),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    sort_directory_entries(&mut entries);
    Ok(Directory {
        entries,
        read_errors: previous.read_errors,
    })
}

fn sort_directory_entries(entries: &mut [Entry]) {
    // 同类条目按原始名称排序，保留非 UTF-8 文件名。
    entries.sort_unstable_by(|a, b| {
        (a.kind != EntryKind::Directory)
            .cmp(&(b.kind != EntryKind::Directory))
            .then_with(|| crate::natural_name(&a.name, &b.name))
    });
}

/// 读取标签引用，并保留暂时不可访问的路径供用户管理。
pub fn read_references(paths: Vec<PathBuf>, cancelled: impl Fn() -> bool) -> io::Result<Directory> {
    let mut directory = read_ordered_references(paths, cancelled)?;
    directory.entries.sort_unstable_by(|a, b| {
        (a.kind != EntryKind::Directory, &a.name, &a.path).cmp(&(
            b.kind != EntryKind::Directory,
            &b.name,
            &b.path,
        ))
    });
    Ok(directory)
}

/// 按传入顺序读取引用，保留最近访问记录的先后次序。
pub fn read_ordered_references(
    paths: Vec<PathBuf>,
    cancelled: impl Fn() -> bool,
) -> io::Result<Directory> {
    let mut entries = Vec::with_capacity(paths.len());
    let mut read_errors = 0;
    let mut reader = PathEntryReader::default();
    for path in paths {
        if cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let entry = reader.read(path);
        read_errors += usize::from(entry.kind == EntryKind::Missing);
        entries.push(entry);
    }
    Ok(Directory {
        entries,
        read_errors,
    })
}

/// 按路径读取条目，在同一个任务中复用所有者与所属组缓存。
#[derive(Default)]
pub struct PathEntryReader(AccessReader);

impl PathEntryReader {
    pub fn read(&mut self, path: PathBuf) -> Entry {
        let metadata = fs::symlink_metadata(&path).ok();
        self.entry_from_metadata(path, metadata)
    }

    /// 读取已知变动的条目，调用者可区分删除和权限等错误。
    pub fn try_read(&mut self, path: PathBuf) -> io::Result<Entry> {
        let metadata = fs::symlink_metadata(&path)?;
        Ok(self.entry_from_metadata(path, Some(metadata)))
    }

    fn entry_from_metadata(&mut self, path: PathBuf, metadata: Option<fs::Metadata>) -> Entry {
        let kind = metadata.as_ref().map_or(EntryKind::Missing, |metadata| {
            entry_kind(metadata.file_type())
        });
        let name = path.file_name().unwrap_or(path.as_os_str()).to_os_string();
        self.build_entry(name, path, kind, metadata)
    }

    fn build_entry(
        &mut self,
        name: OsString,
        path: PathBuf,
        kind: EntryKind,
        metadata: Option<fs::Metadata>,
    ) -> Entry {
        Entry {
            name,
            path,
            origin: EntryOrigin::Local,
            identity: metadata
                .as_ref()
                .and_then(|m| FileIdentity::from_metadata(m).ok()),
            kind,
            size: metadata
                .as_ref()
                .filter(|metadata| metadata.is_file())
                .map(fs::Metadata::len),
            modified: metadata
                .as_ref()
                .and_then(|metadata| metadata.modified().ok()),
            created: metadata
                .as_ref()
                .and_then(|metadata| metadata.created().ok()),
            access: metadata.as_ref().and_then(|metadata| self.0.read(metadata)),
            accessed: metadata.and_then(|metadata| metadata.accessed().ok()),
        }
    }
}

/// 只统计目录的直接项目；无法完整读取时返回 None。
pub fn read_child_count(path: &Path, cancelled: impl Fn() -> bool) -> io::Result<Option<u64>> {
    if cancelled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let Ok(children) = fs::read_dir(path) else {
        return Ok(None);
    };
    let mut count = 0;
    for child in children {
        if cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if child.is_err() {
            return Ok(None);
        }
        count += 1;
    }
    Ok(Some(count))
}

fn entry_kind(kind: fs::FileType) -> EntryKind {
    if kind.is_dir() {
        EntryKind::Directory
    } else if kind.is_file() {
        EntryKind::File
    } else if kind.is_symlink() {
        EntryKind::Symlink
    } else {
        EntryKind::Other
    }
}

/// 计算逻辑字节数。目录累加其内容，符号链接只计链接自身。
pub fn entry_size(path: &Path, cancelled: impl Fn() -> bool) -> io::Result<u64> {
    Ok(measure_entry(path, cancelled, false)?.bytes)
}

#[derive(Debug, Default)]
pub struct DirectoryStats {
    pub children: usize,
    pub files: usize,
    pub folders: usize,
    pub other: usize,
    pub bytes: u64,
    pub read_errors: usize,
}

/// 统计目录及子目录的内容。逐项保留读取失败数，并跳过符号链接的目标。
pub fn directory_stats(path: &Path, cancelled: impl Fn() -> bool) -> io::Result<DirectoryStats> {
    measure_entry(path, cancelled, true)
}

fn measure_entry(
    path: &Path,
    cancelled: impl Fn() -> bool,
    allow_partial: bool,
) -> io::Result<DirectoryStats> {
    let mut pending = vec![(path.to_owned(), 0usize)];
    let mut stats = DirectoryStats::default();
    while let Some((path, depth)) = pending.pop() {
        if cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(_) if allow_partial && depth > 0 => {
                stats.read_errors += 1;
                continue;
            }
            Err(error) => return Err(error),
        };
        if allow_partial && depth == 0 && !metadata.is_dir() {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        if depth > 0 {
            if metadata.is_dir() {
                stats.folders += 1;
            } else if metadata.is_file() {
                stats.files += 1;
            } else {
                stats.other += 1;
            }
        }
        if metadata.is_dir() {
            let children = match fs::read_dir(path) {
                Ok(children) => children,
                Err(_) if allow_partial && depth > 0 => {
                    stats.read_errors += 1;
                    continue;
                }
                Err(error) => return Err(error),
            };
            for item in children {
                if cancelled() {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                match item {
                    Ok(item) => {
                        stats.children += usize::from(depth == 0);
                        pending.push((item.path(), depth + 1));
                    }
                    Err(_) if allow_partial => stats.read_errors += 1,
                    Err(error) => return Err(error),
                }
            }
        } else if metadata.is_file() || metadata.is_symlink() {
            stats.bytes = stats.bytes.saturating_add(metadata.len());
        }
    }
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn directory_stats_counts_nested_entries_without_following_links() -> io::Result<()> {
        use std::os::unix::fs::symlink;

        let root =
            std::env::temp_dir().join(format!("ktfm-test-directory-stats-{}", std::process::id()));
        fs::create_dir(&root)?;
        let result = (|| {
            let folder = root.join("folder");
            fs::create_dir_all(folder.join("nested"))?;
            fs::write(folder.join(".hidden"), b"abc")?;
            fs::write(folder.join("nested/child"), b"defg")?;
            fs::write(root.join("outside"), vec![0; 512])?;
            let link = folder.join("link");
            symlink("../outside", &link)?;

            let stats = directory_stats(&folder, || false)?;
            assert_eq!(
                (stats.children, stats.files, stats.folders, stats.other),
                (3, 2, 1, 1)
            );
            assert_eq!(stats.bytes, 7 + fs::symlink_metadata(link)?.len());
            assert_eq!(stats.bytes, entry_size(&folder, || false)?);
            assert_eq!(stats.read_errors, 0);
            assert_eq!(
                directory_stats(&folder, || true).unwrap_err().kind(),
                io::ErrorKind::Interrupted
            );
            Ok(())
        })();
        fs::remove_dir_all(root)?;
        result
    }

    #[test]
    fn preserves_distinct_paths_for_same_name_and_missing_references() -> io::Result<()> {
        let root =
            std::env::temp_dir().join(format!("ktfm-test-references-{}", std::process::id()));
        fs::create_dir(&root)?;
        let result = (|| {
            fs::create_dir(root.join("a"))?;
            fs::create_dir(root.join("b"))?;
            let first = root.join("a/same");
            let second = root.join("b/same");
            fs::write(&first, "")?;
            fs::write(&second, "")?;
            let missing = root.join("z-missing");
            let ordered = read_ordered_references(
                vec![missing.clone(), second.clone(), first.clone()],
                || false,
            )?;
            assert_eq!(
                ordered
                    .entries
                    .iter()
                    .map(|entry| &entry.path)
                    .collect::<Vec<_>>(),
                [&missing, &second, &first]
            );
            let directory =
                read_references(vec![missing.clone(), second.clone(), first.clone()], || {
                    false
                })?;
            assert_eq!(directory.read_errors, 1);
            assert_eq!(
                directory
                    .entries
                    .iter()
                    .map(|entry| &entry.path)
                    .collect::<Vec<_>>(),
                [&first, &second, &missing]
            );
            assert_eq!(directory.entries[0].name, directory.entries[1].name);
            assert_eq!(directory.entries[2].kind, EntryKind::Missing);
            Ok(())
        })();
        fs::remove_dir_all(root)?;
        result
    }

    #[test]
    fn applies_only_reported_directory_changes() -> io::Result<()> {
        let path = std::env::temp_dir().join(format!("ktfm-test-delta-{}", std::process::id()));
        fs::create_dir(&path)?;
        let result = (|| {
            let old = path.join("old.mp4");
            let new = path.join("new.mp4");
            let modified = path.join("modified.mp4");
            let untouched = path.join("untouched.mp4");
            for file in [&old, &modified, &untouched] {
                fs::write(file, b"x")?;
            }
            let before = read_directory(&path, || false)?;
            let added = path.join("extra.mp4");
            fs::write(&added, b"x")?;
            let expanded = update_directory(
                &before,
                std::collections::HashSet::from([added.clone()]),
                || false,
            )?;
            assert_eq!(expanded.entries.len(), before.entries.len() + 1);
            assert!(expanded.entries.capacity() < before.entries.len() * 2);
            fs::remove_file(added)?;
            fs::rename(&old, &new)?;
            fs::write(&modified, b"changed")?;
            fs::write(&untouched, b"not reported yet")?;
            let delta = update_directory(
                &before,
                std::collections::HashSet::from([old, new, modified]),
                || false,
            )?;
            let entries = delta
                .entries
                .iter()
                .map(|entry| (entry.name.to_string_lossy(), entry.size))
                .collect::<Vec<_>>();
            assert_eq!(
                entries,
                [
                    ("modified.mp4".into(), Some(7)),
                    ("new.mp4".into(), Some(1)),
                    ("untouched.mp4".into(), Some(1)),
                ]
            );
            Ok(())
        })();
        fs::remove_dir_all(path)?;
        result
    }

    #[test]
    fn reports_each_batch_before_the_complete_directory() -> io::Result<()> {
        let path =
            std::env::temp_dir().join(format!("ktfm-test-progressive-{}", std::process::id()));
        fs::create_dir(&path)?;
        let result = (|| {
            for index in (0..225).rev() {
                fs::write(path.join(format!("{index:03}.jpg")), "")?;
            }
            let mut lengths = Vec::new();
            let directory = read_directory_progressively(
                &path,
                || false,
                |batch| {
                    lengths.push(batch.entries.len());
                },
            )?;
            assert_eq!(lengths, [100, 200]);
            assert_eq!(directory, read_directory(&path, || false)?);
            Ok(())
        })();
        fs::remove_dir_all(path)?;
        result
    }

    #[test]
    fn reads_only_immediate_entries_and_sorts_folders_first() -> io::Result<()> {
        let path = std::env::temp_dir().join(format!("ktfm-test-directory-{}", std::process::id()));
        fs::create_dir(&path)?;
        let result = (|| {
            fs::create_dir(path.join("z-folder"))?;
            fs::create_dir_all(path.join("z-folder/subfolder/deeper"))?;
            fs::write(path.join("z-folder/nested"), "123")?;
            fs::write(path.join("b.txt"), "12")?;
            fs::write(path.join(".a.txt"), "")?;
            #[cfg(unix)]
            let raw_name = {
                use std::os::unix::ffi::OsStringExt;
                let name = OsString::from_vec(vec![0xff, b'x']);
                fs::write(path.join(&name), "")?;
                std::os::unix::fs::symlink("missing", path.join("dangling"))?;
                name
            };

            let directory = read_directory(&path, || false)?;
            assert_eq!(directory.read_errors, 0);
            assert_eq!(directory.entries[0].kind, EntryKind::Directory);
            assert_eq!(directory.entries[0].name, "z-folder");
            assert_eq!(
                read_child_count(&directory.entries[0].path, || false)?,
                Some(2)
            );
            assert_eq!(directory.entries[1].name, ".a.txt");
            assert!(directory.entries[1].is_hidden());
            assert_eq!(directory.entries[2].name, "b.txt");
            #[cfg(unix)]
            {
                assert_eq!(directory.entries[3].kind, EntryKind::Symlink);
                assert_eq!(directory.entries[4].name, raw_name);
            }
            assert_eq!(directory.entries.len(), if cfg!(unix) { 5 } else { 3 });
            assert_eq!(entry_size(&path.join("b.txt"), || false)?, 2);
            assert_eq!(entry_size(&path.join("z-folder"), || false)?, 3);
            let expected_total = if cfg!(unix) { 12 } else { 5 };
            assert_eq!(entry_size(&path, || false)?, expected_total);
            assert_eq!(
                entry_size(&path, || true).unwrap_err().kind(),
                io::ErrorKind::Interrupted
            );

            let calls = std::cell::Cell::new(0);
            let error = read_directory(&path, || {
                let count = calls.get();
                calls.set(count + 1);
                count >= 2
            })
            .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::Interrupted);
            Ok(())
        })();
        fs::remove_dir_all(&path)?;
        result
    }
}
