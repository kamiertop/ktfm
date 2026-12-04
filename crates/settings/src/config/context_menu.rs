//! 右键菜单的用户自定义顺序和可见性。

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

pub type ContextMenuConfig = BTreeMap<String, ContextMenuLayout>;

/// 动作用稳定的字符串标识，旧版本可以保留尚不认识的项。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContextMenuLayout {
    pub order: Vec<String>,
    pub hidden: BTreeSet<String>,
}

#[cfg(test)]
mod tests {
    use crate::config::AppConfig;

    #[test]
    fn menu_customization_round_trips_and_is_optional() -> Result<(), Box<dyn std::error::Error>> {
        let old: AppConfig = toml::from_str("")?;
        assert!(old.context_menus.is_empty());

        let saved: AppConfig = toml::from_str(
            r#"
            [context_menus.file]
            order = ["properties", "open"]
            hidden = ["trash"]
            "#,
        )?;
        let encoded = toml::to_string(&saved)?;
        let loaded: AppConfig = toml::from_str(&encoded)?;
        assert_eq!(loaded.context_menus, saved.context_menus);
        assert_eq!(loaded.context_menus["file"].order, ["properties", "open"]);
        assert!(loaded.context_menus["file"].hidden.contains("trash"));
        Ok(())
    }
}
