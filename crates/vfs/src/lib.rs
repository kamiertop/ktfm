//! 本地条目枚举、元数据和目录监听。

mod access;
pub use access::EntryAccess;

mod local;

pub use local::{
    Directory, DirectoryStats, Entry, EntryKind, EntryOrigin, FileIdentity, PathEntryReader,
    directory_stats, entry_size, read_child_count, read_directory, read_directory_progressively,
    read_references, update_directory,
};

mod watch;
pub use watch::{DirectoryChanges, DirectoryWatch, hidden_under};

#[cfg(target_os = "linux")]
mod staging;
#[cfg(target_os = "linux")]
pub use staging::OutputDirectory;
