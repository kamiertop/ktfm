//! 本地条目枚举、元数据和目录监听。

mod access;
#[cfg(target_os = "linux")]
mod space;
pub use access::EntryAccess;
#[cfg(target_os = "linux")]
pub use space::check_space;

mod local;

pub use local::{
    Directory, DirectoryStats, Entry, EntryKind, EntryOrigin, FileIdentity, PathEntryReader,
    TrashOrigin, directory_stats, entry_size, read_child_count, read_directory,
    read_directory_progressively, read_ordered_references, read_references, update_directory,
};

mod watch;
pub use watch::{DirectoryChanges, DirectoryWatch, hidden_under};

#[cfg(target_os = "linux")]
mod staging;
#[cfg(target_os = "linux")]
pub use staging::OutputDirectory;

use std::cmp::Ordering;
/// 按原始字节比较数字段，避免长编号溢出或非 UTF-8 名称丢失。
pub fn natural_name(left: &std::ffi::OsStr, right: &std::ffi::OsStr) -> Ordering {
    let (mut a, mut b) = (left.as_encoded_bytes(), right.as_encoded_bytes());
    while let (Some(x), Some(y)) = (a.first(), b.first()) {
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let (left_len, right_len) = (
                a.iter()
                    .take_while(|right_number| right_number.is_ascii_digit())
                    .count(),
                b.iter()
                    .take_while(|right_number| right_number.is_ascii_digit())
                    .count(),
            );
            let (left_number, right_number) = (&a[..left_len], &b[..right_len]);
            let left_number =
                &left_number[left_number.iter().take_while(|&&d| d == b'0').count()..];
            let right_number =
                &right_number[right_number.iter().take_while(|&&d| d == b'0').count()..];
            let order = left_number
                .len()
                .cmp(&right_number.len())
                .then_with(|| left_number.cmp(right_number))
                .then(left_len.cmp(&right_len));
            if order != Ordering::Equal {
                return order;
            }
            a = &a[left_len..];
            b = &b[right_len..];
        } else {
            if x != y {
                return x.cmp(y);
            }
            a = &a[1..];
            b = &b[1..];
        }
    }
    a.len().cmp(&b.len())
}
