//! 本地条目枚举、元数据和目录监听。

mod access;
pub use access::EntryAccess;

mod local;

pub use local::{
    Directory, Entry, EntryKind, PathEntryReader, entry_size, read_child_count, read_directory,
    read_references,
};

mod watch;
pub use watch::{DirectoryWatch, hidden_under};
