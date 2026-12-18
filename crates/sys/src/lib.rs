//! 应用与桌面环境、系统工具和存储设备的集成。

#[cfg(target_os = "linux")]
pub mod clipboard;
#[cfg(target_os = "linux")]
pub mod desktop_thumbnail;
#[cfg(target_os = "linux")]
pub mod file_manager;
pub mod media;
pub mod mime;
pub mod mount;
pub mod opener;
#[cfg(target_os = "linux")]
pub mod preview;
pub mod scripts;
#[cfg(target_os = "linux")]
pub mod thumbnail_cache;
pub mod trash;
