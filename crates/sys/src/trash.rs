use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Default)]
pub struct TrashInfo {
    pub original_path: Option<PathBuf>,
    pub deletion_date: Option<String>,
}

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::Trash;

#[cfg(not(target_os = "linux"))]
pub struct Trash;

#[cfg(not(target_os = "linux"))]
impl Trash {
    pub fn open() -> io::Result<Self> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn paths(&self, _: impl Fn() -> bool) -> Vec<io::Result<std::path::PathBuf>> {
        Vec::new()
    }

    pub fn info(&self, _: &Path) -> io::Result<TrashInfo> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn directory(&self, _: &Path, _: &Path) -> io::Result<PathBuf> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn validate_export(&self, _: &Path, _: &Path) -> io::Result<bool> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn finish_export(&self, _: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn restore(&self, _: &Path) -> io::Result<std::path::PathBuf> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn restore_expected(&self, _: &Path, _: &Path) -> io::Result<PathBuf> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn remove(&self, _: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub fn stamp(&self) {}
}

/// 交给桌面回收站处理。失败时保留原文件。
pub fn put(path: &Path) -> io::Result<()> {
    if !cfg!(target_os = "linux") {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let output = Command::new("gio")
        .args(["trash", "--"])
        .arg(path)
        .output()?;
    if output.status.success() {
        Ok(())
    } else {
        let error = String::from_utf8_lossy(&output.stderr);
        Err(io::Error::other(format!(
            "{}：{}",
            output.status,
            error.trim()
        )))
    }
}

/// 彻底删除指定项目。目录会递归删除，符号链接只删除链接本身。
pub fn delete_permanently(path: &Path) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        linux::delete_permanently(path)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// 检查项目及其子目录是否包含挂载点。
#[cfg(target_os = "linux")]
pub fn ensure_removable_payload(path: &Path) -> io::Result<()> {
    linux::ensure_removable_payload(path)
}
