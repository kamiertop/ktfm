use std::cmp::{Ordering, Reverse};
use std::path::Path;

use vfs::{Entry, EntryKind, natural_name};

use crate::file_type::file_type;

/// 可用作文件列表排序依据的列。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SortColumn {
    Name,
    Size,
    Kind,
    Modified,
    Created,
    Accessed,
    Location,
    Owner,
    Group,
    Permissions,
}

/// 选中列的排序方向。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SortDirection {
    Ascending,
    Descending,
}

/// 文件列表的排序规则。默认规则按条目在原始列表中的索引排序。
#[derive(Clone, Copy, Default, PartialEq, Eq)]
#[must_use]
pub struct FileSort(Option<(SortColumn, SortDirection)>);

impl FileSort {
    /// 构造按指定列和方向排序的规则。
    pub fn new(column: SortColumn, direction: SortDirection) -> Self {
        Self(Some((column, direction)))
    }

    /// 返回用户选中的排序列和方向。默认顺序没有选中的列。
    #[must_use]
    pub fn selection(self) -> Option<(SortColumn, SortDirection)> {
        self.0
    }

    /// 判断是否按条目在原始列表中的索引排序。
    #[must_use]
    pub fn is_default(self) -> bool {
        self.0.is_none()
    }

    /// 判断是否按大小排序。此时目录使用子项计数。
    #[must_use]
    pub fn by_size(self) -> bool {
        matches!(self.0, Some((SortColumn::Size, _)))
    }

    /// 按当前规则原地重排可见条目的索引。按大小排序时，`child_count` 提供目录的子项计数。
    ///
    /// # Panics
    ///
    /// 按指定列排序时，如果访问的索引超出 `entries` 的范围，则会 panic。
    // 当前使用串行排序。`file_sort` 基准中，千级目录串行更快；
    // 约 9.5 万项时，Rayon 四线程的大小和类型排序约快 2.3、3.3 倍，
    // 已排好的名称几乎无收益。后续评估并行时按列和规模选择。
    pub fn order(
        self,
        entries: &[Entry],
        visible: &mut [usize],
        child_count: impl Fn(usize) -> Option<u64>,
    ) {
        let Some((column, direction)) = self.0 else {
            visible.sort_unstable();
            return;
        };
        if column == SortColumn::Kind {
            // 只生成一次类型键，避免比较时反复解析文件扩展名。
            visible.sort_by_cached_key(|&index| type_sort_key(entries, index, direction));
            return;
        }
        visible.sort_unstable_by(|&left, &right| self.compare(entries, left, right, &child_count));
    }

    /// 按当前规则比较两个条目。按指定列排序时，目录排在普通文件之前。
    ///
    /// # Panics
    ///
    /// 按指定列排序时，如果任一索引超出 `entries` 的范围，则会 panic。
    #[must_use]
    pub fn compare(
        self,
        entries: &[Entry],
        left: usize,
        right: usize,
        child_count: impl Fn(usize) -> Option<u64>,
    ) -> Ordering {
        let Some((column, direction)) = self.0 else {
            return left.cmp(&right);
        };
        let a = &entries[left];
        let b = &entries[right];
        let folders = (a.kind != EntryKind::Directory).cmp(&(b.kind != EntryKind::Directory));
        if folders != Ordering::Equal {
            return folders;
        }
        let ordered = match column {
            SortColumn::Name => direction_order(natural_name(&a.name, &b.name), direction),
            SortColumn::Size if a.kind == EntryKind::Directory => {
                compare_optional(child_count(left), child_count(right), direction)
            }
            SortColumn::Size => compare_optional(a.size, b.size, direction),
            SortColumn::Kind => direction_order(
                file_type(a.kind, a.display_path().unwrap_or(&a.path))
                    .sort_key()
                    .cmp(file_type(b.kind, b.display_path().unwrap_or(&b.path)).sort_key()),
                direction,
            ),
            SortColumn::Modified => compare_optional(a.modified, b.modified, direction),
            SortColumn::Created => compare_optional(a.created, b.created, direction),
            SortColumn::Accessed => compare_optional(a.accessed, b.accessed, direction),
            SortColumn::Location => compare_optional(
                a.display_path().and_then(Path::parent),
                b.display_path().and_then(Path::parent),
                direction,
            ),
            SortColumn::Owner => compare_optional(
                a.access.as_ref().map(|access| access.owner.as_ref()),
                b.access.as_ref().map(|access| access.owner.as_ref()),
                direction,
            ),
            SortColumn::Group => compare_optional(
                a.access.as_ref().map(|access| access.group.as_ref()),
                b.access.as_ref().map(|access| access.group.as_ref()),
                direction,
            ),
            SortColumn::Permissions => compare_optional(
                a.access.as_ref().map(|access| access.mode),
                b.access.as_ref().map(|access| access.mode),
                direction,
            ),
        };
        ordered
            .then_with(|| natural_name(&a.name, &b.name))
            .then_with(|| a.path.cmp(&b.path))
    }
}

#[derive(Eq, PartialEq)]
struct NaturalName<'a>(&'a std::ffi::OsStr);
impl Ord for NaturalName<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        natural_name(self.0, other.0)
    }
}
impl PartialOrd for NaturalName<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// 返回类型排序键，依次比较是否为目录、类型键、名称和路径。
///
/// # Panics
///
/// 如果 `index` 超出 `entries` 的范围，则会 panic。
#[must_use]
pub fn type_sort_key(
    entries: &[Entry],
    index: usize,
    direction: SortDirection,
) -> (
    bool,
    Option<&'static str>,
    Option<Reverse<&'static str>>,
    impl Ord + '_,
    &Path,
) {
    let entry = &entries[index];
    let kind = file_type(entry.kind, entry.display_path().unwrap_or(&entry.path)).sort_key();
    let (ascending, descending) = if direction == SortDirection::Descending {
        (None, Some(Reverse(kind)))
    } else {
        (Some(kind), None)
    };
    (
        entry.kind != EntryKind::Directory,
        ascending,
        descending,
        NaturalName(&entry.name),
        &entry.path,
    )
}

fn direction_order(order: Ordering, direction: SortDirection) -> Ordering {
    if direction == SortDirection::Descending {
        order.reverse()
    } else {
        order
    }
}

fn compare_optional<T: Ord>(a: Option<T>, b: Option<T>, direction: SortDirection) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => direction_order(a.cmp(&b), direction),
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (None, None) => Ordering::Equal,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn numbered_files() {
        let mut names = ["图10", "图02", "图2", "图1", "图99999999999999999999999"];
        names.sort_by(|a, b| natural_name(a.as_ref(), b.as_ref()));
        assert_eq!(
            names,
            ["图1", "图2", "图02", "图10", "图99999999999999999999999"]
        );
    }
    use super::*;
    use std::time::{Duration, SystemTime};

    #[test]
    fn identical_names_sort_by_full_path() {
        let entries = ["/root/z/hit", "/root/a/hit"].map(|path| Entry {
            origin: vfs::EntryOrigin::Local,
            identity: None,
            name: "hit".into(),
            path: path.into(),
            kind: EntryKind::File,
            size: None,
            modified: None,
            created: None,
            accessed: None,
            access: None,
        });
        for column in [SortColumn::Name, SortColumn::Kind] {
            let mut visible = [0, 1];
            FileSort::new(column, SortDirection::Ascending).order(&entries, &mut visible, |_| None);
            assert_eq!(visible, [1, 0]);
        }
    }
    #[test]
    fn cached_kind_and_direct_comparison_agree() {
        let entries = ["图10.png", "图2.png", "图1.png"].map(|name| Entry {
            origin: vfs::EntryOrigin::Local,
            identity: None,
            name: name.into(),
            path: name.into(),
            kind: EntryKind::File,
            size: None,
            modified: None,
            created: None,
            accessed: None,
            access: None,
        });
        for direction in [SortDirection::Ascending, SortDirection::Descending] {
            let sort = FileSort::new(SortColumn::Kind, direction);
            let mut rows = [0, 1, 2];
            sort.order(&entries, &mut rows, |_| None);
            assert_eq!(rows, [2, 1, 0]);
            assert!(rows.is_sorted_by(|a, b| sort.compare(&entries, *a, *b, |_| None).is_le()));
        }
    }
    #[test]
    fn size_sort_uses_cached_directory_counts() {
        let entries = ["first", "second", "unknown"].map(|name| Entry {
            origin: vfs::EntryOrigin::Local,
            identity: None,
            name: name.into(),
            path: name.into(),
            kind: EntryKind::Directory,
            size: None,
            modified: None,
            created: None,
            accessed: None,
            access: None,
        });
        let mut visible = [0, 1, 2];
        let counts = [Some(3), Some(8), None];
        FileSort::new(SortColumn::Size, SortDirection::Descending).order(
            &entries,
            &mut visible,
            |index| counts[index],
        );
        assert_eq!(visible, [1, 0, 2]);
    }

    #[test]
    fn list_sort_uses_raw_metadata_and_keeps_missing_values_last() {
        let entry = |name: &str, kind, size, seconds: Option<u64>| Entry {
            origin: vfs::EntryOrigin::Local,
            identity: None,
            name: name.into(),
            path: name.into(),
            kind,
            size,
            modified: seconds.map(|seconds| SystemTime::UNIX_EPOCH + Duration::from_secs(seconds)),
            created: None,
            accessed: None,
            access: None,
        };
        let entries = [
            entry("folder", EntryKind::Directory, None, Some(1_u64)),
            entry("a", EntryKind::File, Some(100), Some(30)),
            entry("b", EntryKind::File, Some(9), Some(50)),
            entry("c", EntryKind::File, None, None),
        ];
        let mut visible = [0, 1, 2, 3];

        FileSort::new(SortColumn::Size, SortDirection::Ascending).order(
            &entries,
            &mut visible,
            |_| None,
        );
        assert_eq!(visible, [0, 2, 1, 3]);
        FileSort::new(SortColumn::Size, SortDirection::Descending).order(
            &entries,
            &mut visible,
            |_| None,
        );
        assert_eq!(visible, [0, 1, 2, 3]);
        FileSort::new(SortColumn::Modified, SortDirection::Descending).order(
            &entries,
            &mut visible,
            |_| None,
        );
        assert_eq!(visible, [0, 2, 1, 3]);
        FileSort::default().order(&entries, &mut visible, |_| None);
        assert_eq!(visible, [0, 1, 2, 3]);
    }
}
