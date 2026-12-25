//! 回收站项目身份校验、删除确认与防并发锁。

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use crate::files::FileError;
use vfs::{Entry, EntryKind, EntryOrigin, FileIdentity};

use super::{ItemResult, TrashUndoBatch};

// 回收站的载荷和元数据分开保存，避免本进程的并发任务操作同一个条目。
pub(super) static TRASH_JOBS: Mutex<()> = Mutex::new(());

/// 从界面快照保留回收站项目的身份与原位置，避免操作等待期间被替换的项目。
#[derive(Clone)]
pub struct TrashItem {
    pub path: PathBuf,
    pub original_path: Option<PathBuf>,
    pub identity: Option<FileIdentity>,
}

impl TrashItem {
    #[must_use]
    pub fn from_entry(entry: &Entry) -> Option<Self> {
        let EntryOrigin::Trash {
            identity,
            original_path,
            ..
        } = &entry.origin
        else {
            return None;
        };
        (entry.kind != EntryKind::Missing).then(|| Self {
            path: entry.path.clone(),
            original_path: original_path.clone(),
            identity: *identity,
        })
    }

    #[must_use]
    pub fn name(&self) -> &OsStr {
        self.original_path
            .as_deref()
            .and_then(Path::file_name)
            .or_else(|| self.path.file_name())
            .unwrap_or(self.path.as_os_str())
    }

    pub(super) fn validate(&self) -> io::Result<()> {
        if Some(FileIdentity::read(&self.path)?) != self.identity {
            return Err(io::Error::other(FileError::TrashChanged));
        }
        Ok(())
    }
}

/// 放入回收站失败的项目，保存操作前的身份以便确认后删除。
pub struct TrashFailure {
    pub path: PathBuf,
    pub error: io::Error,
    pub(super) identity: Option<FileIdentity>,
}

impl TrashFailure {
    /// 尝试移到回收站，失败时保留原始错误和项目身份。
    pub fn attempt(
        path: PathBuf,
        batch: &mut TrashUndoBatch,
        control: &archive::JobControl,
    ) -> Result<PathBuf, Self> {
        let _guard = TRASH_JOBS.lock().unwrap_or_else(PoisonError::into_inner);
        let identity = FileIdentity::read(&path).ok();
        match batch.put(&path, control) {
            Ok(()) => Ok(path),
            Err(error) => Err(Self {
                path,
                error,
                identity,
            }),
        }
    }

    /// 只在用户确认后执行，拒绝删除等待确认期间被替换的项目。
    pub fn delete(self, control: &archive::JobControl) -> Option<ItemResult> {
        let _guard = TRASH_JOBS.lock().unwrap_or_else(PoisonError::into_inner);
        (!control.is_cancelled()).then(|| delete_local_item(self.path, self.identity))
    }
}

/// 等待确认期间保留路径和项目身份，防止删除同路径的替换项目。
pub struct PermanentDeleteTarget {
    pub path: PathBuf,
    pub(super) identity: Option<FileIdentity>,
}

impl PermanentDeleteTarget {
    #[must_use]
    pub fn capture(path: PathBuf) -> Self {
        let identity = FileIdentity::read(&path).ok();
        Self { path, identity }
    }
}

pub(super) fn delete_local_item(path: PathBuf, expected: Option<FileIdentity>) -> ItemResult {
    let result = FileIdentity::read(&path).and_then(|identity| {
        if Some(identity) != expected {
            return Err(io::Error::other(FileError::DeleteChanged));
        }
        sys::trash::delete_permanently(&path)
    });
    ItemResult {
        source: Some(path),
        target: None,
        result,
    }
}
