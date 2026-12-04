use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[serde(default)]
// 各开关独立生效，分别持久化。
#[allow(clippy::struct_excessive_bools)]
pub struct OperationsConfig {
    /// 按下Delete键时的删除模式
    pub delete_mode: DeleteMode,

    /// 物理删除时是否弹出确认框，默认为 true
    pub confirm_permanent_delete: bool,

    /// 清空回收站时是否弹出确认框，默认为 true
    pub confirm_empty_trash: bool,

    /// 复制回原目录时创建副本，关闭后跳过该项目。
    pub duplicate_on_same_directory_paste: bool,

    /// 点击打开受支持的压缩包时，就地解压。
    pub extract_archives_on_activation: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DeleteMode {
    /// 移动到回收站，可恢复
    #[default]
    Trash,

    /// 物理删除，不可逆
    Permanent,
}

impl Default for OperationsConfig {
    fn default() -> Self {
        OperationsConfig {
            delete_mode: DeleteMode::default(),
            confirm_permanent_delete: true,
            confirm_empty_trash: true,
            duplicate_on_same_directory_paste: true,
            extract_archives_on_activation: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::OperationsConfig;

    #[test]
    fn archive_activation_defaults_to_extraction() {
        let old: OperationsConfig = toml::from_str("confirm_empty_trash = false").unwrap();
        assert!(old.extract_archives_on_activation);
        let disabled: OperationsConfig =
            toml::from_str("extract_archives_on_activation = false").unwrap();
        assert!(!disabled.extract_archives_on_activation);
    }

    #[test]
    fn same_directory_paste_defaults_to_creating_a_duplicate() {
        let old: OperationsConfig = toml::from_str("confirm_empty_trash = false").unwrap();
        assert!(old.duplicate_on_same_directory_paste);
        let disabled: OperationsConfig =
            toml::from_str("duplicate_on_same_directory_paste = false").unwrap();
        assert!(!disabled.duplicate_on_same_directory_paste);
    }
}
