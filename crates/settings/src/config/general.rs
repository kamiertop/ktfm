use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[serde(default)]
pub struct GeneralConfig {
    pub check_updates: bool,
    pub ignored_update_version: Option<String>,
    pub file_chooser: bool,
    pub file_manager_mode: FileManagerMode,
    pub activation_policy: ActivationPolicy,
    pub startup_behavior: StartupBehavior,
    pub theme: ThemePreference,
    pub language: LanguagePreference,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FileManagerMode {
    #[default]
    Off,
    WhileRunning,
    Always,
}

impl FileManagerMode {
    pub fn listens(self) -> bool {
        self != Self::Off
    }

    pub fn activates_on_demand(self) -> bool {
        self == Self::Always
    }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LanguagePreference {
    #[default]
    System,
    English,
    ChineseSimplified,
}

#[cfg(test)]
mod tests {
    use super::{GeneralConfig, LanguagePreference};

    #[test]
    fn language_defaults_and_round_trips() {
        let mut general: GeneralConfig = toml::from_str("check_updates = true").unwrap();
        assert_eq!(general.language, LanguagePreference::System);
        for (language, value) in [
            (LanguagePreference::System, "system"),
            (LanguagePreference::English, "english"),
            (LanguagePreference::ChineseSimplified, "chinese_simplified"),
        ] {
            general.language = language;
            let encoded = toml::to_string(&general).unwrap();
            assert!(encoded.contains(&format!("language = \"{value}\"")));
            assert_eq!(toml::from_str::<GeneralConfig>(&encoded).unwrap(), general);
        }
    }
}
