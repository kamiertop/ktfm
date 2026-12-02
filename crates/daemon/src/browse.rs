//! 目录快照、文件名搜索和排序。

use std::collections::HashMap;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::Relaxed;

use vfs::Directory;

mod counts;
mod search;
mod sort;

pub use counts::{ChildCount, ChildCountMonitor, ChildCountUpdate};
pub use search::search_directory;
pub use sort::{FileSort, SortColumn, SortDirection, type_sort_key};

/// 一次浏览读取的结果，以及按路径定位条目的索引。
pub struct DirectorySnapshot {
    pub directory: Directory,
    pub indices: HashMap<PathBuf, usize>,
}

impl DirectorySnapshot {
    /// 读取目录或标签引用。取消时返回 `Interrupted`。
    pub fn read(source: ReadSource, cancelled: &AtomicBool) -> io::Result<Self> {
        let is_cancelled = || cancelled.load(Relaxed);
        let directory = match source {
            ReadSource::Directory(path) => vfs::read_directory(&path, is_cancelled)?,
            ReadSource::Tag(paths) => vfs::read_references(paths, is_cancelled)?,
            ReadSource::MissingTag => return Err(io::Error::other("标签已删除")),
        };
        Ok(Self::new(directory))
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
        let indices = directory
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| (entry.path.clone(), index))
            .collect();
        Self { directory, indices }
    }

    /// 追加搜索结果，保持已显示条目的索引稳定。
    pub fn append(&mut self, batch: Directory) {
        for entry in batch.entries {
            match self.indices.entry(entry.path.clone()) {
                std::collections::hash_map::Entry::Occupied(index) => {
                    self.directory.entries[*index.get()] = entry;
                }
                std::collections::hash_map::Entry::Vacant(index) => {
                    index.insert(self.directory.entries.len());
                    self.directory.entries.push(entry);
                }
            }
        }
        self.directory.read_errors += batch.read_errors;
    }
}

/// 目录快照的读取来源，包括已失效的标签。
pub enum ReadSource {
    Directory(PathBuf),
    Tag(Vec<PathBuf>),
    MissingTag,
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
            (show_hidden || !entry.is_hidden())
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
