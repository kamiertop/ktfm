use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum FileDateFormat {
    #[default]
    Simple,
    Detailed,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[serde(default)]
pub struct ViewConfig {
    pub view_mode: ViewMode,
    #[serde(flatten)]
    pub recent: RecentConfig,
    /// 是否显示隐藏文件，默认为 false
    pub show_hidden_files: bool,
    /// 切换标签页时保留搜索、选区和滚动位置。
    pub remember_tab_state: bool,
    /// 文件列表时间列共用的日期显示方式。
    pub file_date_format: FileDateFormat,
    /// 使用 Nautilus 同款的 GNOME 工厂生成媒体缩略图。
    pub use_gnome_thumbnail_factory: bool,
}

impl Default for ViewConfig {
    fn default() -> Self {
        Self {
            view_mode: ViewMode::default(),
            recent: RecentConfig::default(),
            show_hidden_files: false,
            remember_tab_state: true,
            file_date_format: FileDateFormat::default(),
            use_gnome_thumbnail_factory: true,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ViewMode {
    /// 列表视图
    #[default]
    List,
    /// 网格视图
    Grid,
}

/// 沿用旧版视图段的字段名。
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(default)]
pub struct RecentConfig {
    #[serde(rename = "remember_recent")]
    pub enabled: bool,
    #[serde(rename = "recent_limit")]
    pub limit: usize,
}

impl Default for RecentConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            limit: 20,
        }
    }
}
impl RecentConfig {
    pub fn capacity(self) -> usize {
        self.limit.clamp(1, 100)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recent_preferences_keep_flat_keys() {
        let mut view: ViewConfig = toml::from_str("remember_recent=true").unwrap();
        assert!(view.recent.enabled);
        assert_eq!(view.recent.capacity(), 20);
        view.recent.limit = 0;
        assert_eq!(view.recent.capacity(), 1);
        view.recent.limit = 123;
        assert_eq!(view.recent.capacity(), 100);
        let encoded = toml::to_string(&view).unwrap();
        assert!(encoded.contains("recent_limit = 123"));
        assert_eq!(view, toml::from_str::<ViewConfig>(&encoded).unwrap());
    }
}
