use std::io;
use thiserror::Error;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, Error)]
pub enum Error {
    #[error("标签数据库错误: {0}")]
    TagDatabase(#[from] turso::Error),

    #[error("标签数据库数据无法解析: {0}")]
    InvalidTagData(String),

    #[error("标签路径编码错误: {0}")]
    TagPathEncoding(#[from] serde_json::Error),

    #[error("无法确定用户配置目录")]
    NoConfigDir,

    #[error("IO 错误: {0}")]
    Io(#[from] io::Error),

    #[error("快捷键配置无效：{0}")]
    InvalidShortcuts(String),

    #[error("自定义脚本的 id 必须是唯一的非零 UUID")]
    InvalidScriptId,

    #[error("脚本列表已在外部修改，已重新加载最新版本，请核对后再保存")]
    ScriptsChanged(Vec<crate::config::scripts::CustomAction>),

    #[error("已存在其他文件管理器的服务文件：{0}")]
    FileManagerConflict(String),
    #[error("尚未安装 ktfm 文件选择器组件")]
    ChooserNotInstalled,

    #[error("无效的外部终端程序：{0}")]
    InvalidExternalTerminal(String),

    #[error("配置解析失败: {0}")]
    ConfigParse(#[from] toml::de::Error),

    #[error("配置序列化失败: {0}")]
    ConfigSerialize(#[from] toml::ser::Error),
}
