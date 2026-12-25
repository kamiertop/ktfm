//! 识别压缩格式，在后台任务中创建或解压归档。

pub mod format;

mod control;
pub use control::{ArchivePasswordError, JobControl};

use std::ffi::OsStr;

pub use format::CompressionFormat;

#[cfg(target_os = "linux")]
mod compress;
#[cfg(target_os = "linux")]
mod extract;
#[cfg(target_os = "linux")]
mod listing;
#[cfg(target_os = "linux")]
mod reader;
#[cfg(target_os = "linux")]
mod sevenzip;

use std::io;
use std::path::{Path, PathBuf};

/// 归档内部单个成员的元数据，用于免解压预览。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveEntry {
    pub path: PathBuf,
    pub is_dir: bool,
    /// 解压后字节数；目录或单文件裸压缩流在未解压时为 `None`。
    pub size: Option<u64>,
}

/// 归档只读预览结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveListing {
    pub entries: Vec<ArchiveEntry>,
    pub truncated: bool,
    pub total_size: u64,
}

/// 只读列举归档成员而不解压到磁盘。
///
/// # Errors
///
/// 格式不受支持、需要密码、归档损坏或读取失败时返回错误。
pub fn list_entries(source: &Path, limit: usize) -> io::Result<ArchiveListing> {
    #[cfg(target_os = "linux")]
    {
        listing::list_entries(source, limit)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (source, limit);
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// 解压目标与输出规则。默认在归档旁边按顶层成员数量摆放。
#[derive(Clone, Default)]
pub struct ExtractOptions {
    pub directory: Option<PathBuf>,
    pub always_create_folder: bool,
}

/// 解压成功后返回发布的文件或目录路径，同名项目会保留。
///
/// # Errors
///
/// 归档格式不受支持、内容无法安全提取或文件系统写入失败时返回错误。
pub fn extract_here(source: &Path) -> io::Result<PathBuf> {
    extract_controlled(source, None, &JobControl::default())
}

/// 将归档就地解压，支持输入密码和取消。
///
/// # Errors
///
/// 需要密码、归档内容无效、任务取消或读写失败时返回错误。
pub fn extract_controlled(
    source: &Path,
    password: Option<&str>,
    control: &JobControl,
) -> io::Result<PathBuf> {
    extract_to(source, &ExtractOptions::default(), password, control)
}

/// 将归档解压到选定目录，支持输入密码和取消。
///
/// # Errors
///
/// 目标目录不可用、需要密码、归档内容无效、任务取消或读写失败时返回错误。
pub fn extract_to(
    source: &Path,
    options: &ExtractOptions,
    password: Option<&str>,
    control: &JobControl,
) -> io::Result<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        extract::extract_to(source, options, password, control)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (source, options, password, control);
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// 将同目录下选中的项目写入指定格式的新压缩包，返回实际输出路径。
///
/// # Errors
///
/// 名称、格式或密码无效，源路径不在同一目录，或归档读写失败时返回错误。
pub fn compress(
    sources: &[PathBuf],
    name: &OsStr,
    format: CompressionFormat,
    password: Option<&str>,
) -> io::Result<PathBuf> {
    compress_controlled(sources, name, format, password, &JobControl::default())
}

/// 创建归档，允许在最终发布前取消。
///
/// # Errors
///
/// 参数无效、任务取消或读写失败时返回错误。
pub fn compress_controlled(
    sources: &[PathBuf],
    name: &OsStr,
    format: CompressionFormat,
    password: Option<&str>,
    control: &JobControl,
) -> io::Result<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        compress::compress(sources, name, format, password, control)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (sources, name, format, password, control);
        Err(io::ErrorKind::Unsupported.into())
    }
}
