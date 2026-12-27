//! 目录快照、文件名搜索和排序。

use hashbrown::{HashTable, hash_table};
use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::Relaxed;

use vfs::{Directory, EntryKind, EntryOrigin, FileIdentity, PathEntryReader, TrashOrigin};

mod counts;
mod ripgrep;
mod search;
pub use ripgrep::{ContentFilter, ContentLine, Previews, SearchMatcher, SearchMode};
mod sort;

pub use counts::{ChildCount, ChildCountMonitor, ChildCountUpdate};
pub use search::search_directory;
pub use sort::{FileSort, SortColumn, SortDirection, type_sort_key};

/// 一次浏览读取的结果，以及按路径定位条目的索引。
#[derive(Clone)]
pub struct DirectorySnapshot {
    pub previews: Previews,
    pub directory: Directory,
    indices: HashTable<usize>,
    hasher: RandomState,
}

impl DirectorySnapshot {
    /// 读取目录或标签引用。取消时返回 `Interrupted`。
    pub fn read(source: ReadSource, cancelled: &AtomicBool) -> io::Result<Self> {
        Self::read_entries(source, cancelled).map(Self::new)
    }

    /// 读取原始条目，复查时可先与现有快照比较再构建索引。
    pub fn read_entries(source: ReadSource, cancelled: &AtomicBool) -> io::Result<Directory> {
        let is_cancelled = || cancelled.load(Relaxed);
        let directory = match source {
            ReadSource::Directory(path) => vfs::read_directory(&path, is_cancelled)?,
            ReadSource::Recent(paths) => vfs::read_ordered_references(paths, is_cancelled)?,
            ReadSource::Tag(paths) => vfs::read_references(paths, is_cancelled)?,
            ReadSource::Trash => read_trash(is_cancelled)?,
            ReadSource::TrashFolder { root, relative } => {
                let trash = sys::trash::Trash::open()?;
                let path = trash.directory(&root, &relative)?;
                let mut directory = vfs::read_directory(&path, is_cancelled)?;
                let info = trash.info(&root).unwrap_or_default();
                for entry in &mut directory.entries {
                    if is_cancelled() {
                        return Err(io::ErrorKind::Interrupted.into());
                    }
                    entry.origin = EntryOrigin::Trash(Box::new(TrashOrigin {
                        original_path: info
                            .original_path
                            .as_ref()
                            .map(|root| root.join(&relative).join(&entry.name)),
                        deletion_date: info.deletion_date.clone(),
                        identity: FileIdentity::read(&entry.path).ok(),
                        top_level: false,
                    }));
                }
                directory
            }
            ReadSource::MissingTag => return Err(io::Error::other("标签已删除")),
        };
        Ok(directory)
    }

    /// 返回符合筛选条件的条目索引。未指定排序时保留快照顺序。
    #[must_use]
    pub fn visible_entries(
        &self,
        matcher: Option<&NameMatcher>,
        show_hidden: bool,
        sort: FileSort,
        counts: &HashMap<usize, ChildCount>,
        cancelled: &AtomicBool,
    ) -> Vec<usize> {
        let mut visible = filtered_entries(&self.directory, matcher, show_hidden, cancelled);
        if !sort.is_default() && !cancelled.load(Relaxed) {
            sort.order(&self.directory.entries, &mut visible, |index| {
                counts.get(&index).and_then(|entry| entry.count)
            });
        }
        visible
    }

    /// 为已有目录结果建立路径索引。
    #[must_use]
    pub fn new(directory: Directory) -> Self {
        let mut snapshot = Self {
            indices: HashTable::with_capacity(directory.entries.len()),
            hasher: RandomState::new(),
            directory,
            previews: HashMap::new(),
        };
        snapshot.reindex();
        snapshot
    }

    // 索引只存下标，路径由条目持有。删除或重排条目后须重建索引。
    fn reindex(&mut self) {
        self.indices.clear();
        for (index, entry) in self.directory.entries.iter().enumerate() {
            index_entry(
                &mut self.indices,
                &self.hasher,
                &self.directory.entries,
                &entry.path,
            )
            .insert(index);
        }
    }

    #[must_use]
    pub fn index_of(&self, path: &Path) -> Option<usize> {
        self.indices
            .find(self.hasher.hash_one(path), |&i| {
                self.directory.entries[i].path == path
            })
            .copied()
    }

    pub fn remove_paths(&mut self, paths: &std::collections::HashSet<PathBuf, impl BuildHasher>) {
        self.directory
            .entries
            .retain(|entry| !paths.contains(&entry.path));
        self.previews.retain(|path, _| !paths.contains(path));
        self.reindex();
    }

    /// 追加搜索结果，保持已显示条目的索引稳定。
    pub fn append(&mut self, batch: Directory) {
        let entries = &mut self.directory.entries;
        for entry in batch.entries {
            match index_entry(&mut self.indices, &self.hasher, entries, &entry.path) {
                hash_table::Entry::Occupied(index) => entries[*index.get()] = entry,
                hash_table::Entry::Vacant(index) => {
                    index.insert(entries.len());
                    entries.push(entry);
                }
            }
        }
        self.directory.read_errors += batch.read_errors;
    }
}

fn index_entry<'a>(
    indices: &'a mut HashTable<usize>,
    hasher: &RandomState,
    entries: &[vfs::Entry],
    path: &Path,
) -> hash_table::Entry<'a, usize> {
    indices.entry(
        hasher.hash_one(path),
        |&i| entries[i].path == path,
        |&i| hasher.hash_one(&entries[i].path),
    )
}

/// 目录快照的读取来源，包括已失效的标签。
pub enum ReadSource {
    Directory(PathBuf),
    Recent(Vec<PathBuf>),
    Tag(Vec<PathBuf>),
    MissingTag,
    Trash,
    TrashFolder { root: PathBuf, relative: PathBuf },
}

fn read_trash(cancelled: impl Fn() -> bool) -> io::Result<Directory> {
    let trash = sys::trash::Trash::open()?;
    let mut reader = PathEntryReader::default();
    let mut directory = Directory {
        entries: Vec::new(),
        read_errors: 0,
    };
    for path in trash.paths(&cancelled) {
        if cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let Ok(path) = path else {
            directory.read_errors += 1;
            continue;
        };
        let info = trash.info(&path).unwrap_or_default();
        let original_path = info.original_path;
        let identity = FileIdentity::read(&path).ok();
        let mut entry = reader.read(path);
        if entry.kind == EntryKind::Missing {
            directory.read_errors += 1;
            continue;
        }
        if let Some(name) = original_path.as_deref().and_then(Path::file_name) {
            name.clone_into(&mut entry.name);
        }
        entry.origin = EntryOrigin::Trash(Box::new(TrashOrigin {
            original_path,
            deletion_date: info.deletion_date,
            identity,
            top_level: true,
        }));
        directory.entries.push(entry);
    }
    order_trash_entries(&mut directory.entries);
    Ok(directory)
}

fn order_trash_entries(entries: &mut [vfs::Entry]) {
    entries.sort_unstable_by(|a, b| {
        b.deletion_date()
            .cmp(&a.deletion_date())
            .then_with(|| (&a.name, &a.path).cmp(&(&b.name, &b.path)))
    });
}

fn filtered_entries(
    directory: &Directory,
    matcher: Option<&NameMatcher>,
    show_hidden: bool,
    cancelled: &AtomicBool,
) -> Vec<usize> {
    directory
        .entries
        .iter()
        .enumerate()
        .take_while(|_| !cancelled.load(Relaxed))
        .filter(|(_, entry)| {
            (show_hidden
                || !entry.is_hidden()
                || matches!(&entry.origin, EntryOrigin::Trash(info) if info.top_level))
                && matcher.is_some_and(|matcher| matcher.matches(&entry.name))
        })
        .map(|(index, _)| index)
        .collect()
}

/// 文件名查询在开始匹配前编译一次，供目录快照和递归扫描共用。
#[derive(Clone, Default)]
pub enum NameMatcher {
    #[default]
    All,
    Literal(String),
    CaseInsensitiveLiteral(String),
    Regex(regex::Regex),
}

impl NameMatcher {
    pub fn new(query: &str, case_sensitive: bool, regex: bool) -> Result<Self, regex::Error> {
        if query.is_empty() {
            Ok(Self::All)
        } else if regex {
            regex::RegexBuilder::new(query)
                .case_insensitive(!case_sensitive)
                .size_limit(1 << 20)
                .build()
                .map(Self::Regex)
        } else if case_sensitive {
            Ok(Self::Literal(query.to_owned()))
        } else {
            Ok(Self::CaseInsensitiveLiteral(query.to_lowercase()))
        }
    }

    pub fn matches(&self, name: &std::ffi::OsStr) -> bool {
        if matches!(self, Self::All) {
            return true;
        }
        let name = name.to_string_lossy();
        match self {
            Self::All => true,
            Self::Literal(query) => name.contains(query),
            Self::CaseInsensitiveLiteral(query) => {
                if name
                    .bytes()
                    .all(|byte| byte.is_ascii() && !byte.is_ascii_uppercase())
                {
                    name.contains(query)
                } else {
                    name.to_lowercase().contains(query)
                }
            }
            Self::Regex(regex) => regex.is_match(&name),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;
    use vfs::{Entry, EntryKind};

    #[test]
    fn index_survives_growth_duplicates_and_removal() {
        let mut reader = PathEntryReader::default();
        let entry = reader.read("same".into());
        let mut snapshot = DirectorySnapshot::new(Directory {
            entries: vec![entry.clone(), entry],
            read_errors: 0,
        });
        assert_eq!(snapshot.index_of(Path::new("same")), Some(1));
        snapshot.append(Directory {
            entries: (0..300)
                .map(|i| reader.read(format!("item-{i}").into()))
                .collect(),
            read_errors: 0,
        });
        assert_eq!(snapshot.index_of(Path::new("item-299")), Some(301));
        snapshot.remove_paths(&std::collections::HashSet::from([PathBuf::from("same")]));
        assert_eq!(snapshot.index_of(Path::new("same")), None);
        for (i, entry) in snapshot.directory.entries.iter().enumerate() {
            assert_eq!(snapshot.index_of(&entry.path), Some(i));
        }
    }

    #[test]
    fn trash_lists_newer_files_before_older_directories() {
        let entry = |name: &str, kind, date: Option<&str>| {
            let mut entry = PathEntryReader::default().read(PathBuf::from(name));
            entry.kind = kind;
            entry.origin = EntryOrigin::Trash(Box::new(TrashOrigin {
                original_path: None,
                deletion_date: date.map(str::to_owned),
                identity: None,
                top_level: true,
            }));
            entry
        };
        let mut entries = [
            entry("旧目录", EntryKind::Directory, Some("2026-12-01T10:30:00")),
            entry("未知日期", EntryKind::File, None),
            entry("新文件", EntryKind::File, Some("2026-12-03T09:15:00")),
        ];
        order_trash_entries(&mut entries);
        assert_eq!(
            entries.map(|entry| entry.name),
            ["新文件", "旧目录", "未知日期"].map(std::ffi::OsString::from)
        );
    }

    #[test]
    fn filename_matching_preserves_literal_and_regex_semantics() {
        let name = OsStr::new("Photo[2].JPG");
        assert!(NameMatcher::new("[2]", false, false).unwrap().matches(name));
        assert!(!NameMatcher::new("jpg", true, false).unwrap().matches(name));
        let pattern = r"^photo\[\d+\]\.jpg$";
        assert!(
            NameMatcher::new(pattern, false, true)
                .unwrap()
                .matches(name)
        );
        assert!(!NameMatcher::new(pattern, true, true).unwrap().matches(name));
        assert!(NameMatcher::new("[", false, true).is_err());
    }
    #[test]
    fn filters_by_name_and_visibility_without_reordering() {
        let directory = Directory {
            entries: ["照片", ".Photo.jpg", "Photo 1.png", "photo 2.png"]
                .into_iter()
                .map(|name| Entry {
                    origin: EntryOrigin::Local,
                    identity: None,
                    name: name.into(),
                    path: name.into(),
                    kind: EntryKind::File,
                    size: None,
                    modified: None,
                    created: None,
                    accessed: None,
                    access: None,
                })
                .collect(),
            read_errors: 0,
        };
        let cancelled = AtomicBool::new(false);
        assert_eq!(
            filtered_entries(&directory, Some(&NameMatcher::All), false, &cancelled),
            [0, 2, 3]
        );
        assert_eq!(
            filtered_entries(
                &directory,
                Some(&NameMatcher::new("photo", false, false).unwrap()),
                false,
                &cancelled
            ),
            [2, 3]
        );
        assert_eq!(
            filtered_entries(
                &directory,
                Some(&NameMatcher::new("photo", false, false).unwrap()),
                true,
                &cancelled
            ),
            [1, 2, 3]
        );
        cancelled.store(true, Relaxed);
        assert_eq!(
            filtered_entries(&directory, Some(&NameMatcher::All), true, &cancelled),
            Vec::<usize>::new()
        );
    }
}
