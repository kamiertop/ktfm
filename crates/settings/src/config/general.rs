use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[serde(default)]
pub struct GeneralConfig {
    pub check_updates: bool,
    pub file_manager_service: bool,
    pub activation_policy: ActivationPolicy,
    pub startup_behavior: StartupBehavior,
    pub theme: ThemePreference,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ActivationPolicy {
    /// 双击进去
    #[default]
    Double,
    /// 单击进入
    Single,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum StartupBehavior {
    /// 启动时恢复主窗口的标签页和分栏
    #[default]
    RestoreLastDir,
    /// 启动时打开指定的目录
    OpenSpecifiedDir(PathBuf),
    /// 启动时打开用户的主目录
    HomeDir,
}
