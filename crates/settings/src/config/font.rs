//! 界面字体、等宽字体与界面字号。

use serde::{Deserialize, Serialize};

pub const DEFAULT_TEXT_SIZE: u16 = 16;
pub const TEXT_SIZES: [u16; 6] = [12, 13, 14, 15, 16, 18];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FontConfig {
    /// 空串表示使用界面系统默认字体。
    pub interface: String,
    /// 空串表示沿用应用默认等宽字体。
    pub monospace: String,
    pub text_size: u16,
}

impl Default for FontConfig {
    fn default() -> Self {
        Self {
            interface: String::new(),
            monospace: String::new(),
            text_size: DEFAULT_TEXT_SIZE,
        }
    }
}

impl FontConfig {
    /// 手动编辑配置时，将字号收敛到最近的可选档位。
    #[must_use]
    pub fn resolved_text_size(&self) -> u16 {
        TEXT_SIZES
            .into_iter()
            .min_by_key(|size| size.abs_diff(self.text_size))
            .unwrap_or(DEFAULT_TEXT_SIZE)
    }
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_TEXT_SIZE, FontConfig};
    use crate::config::AppConfig;

    #[test]
    fn old_configs_get_default_fonts_and_size_is_normalized() -> Result<(), toml::de::Error> {
        let config: AppConfig = toml::from_str("[general]\ntheme = 'dark'")?;
        assert_eq!(config.fonts, FontConfig::default());
        assert_eq!(config.fonts.resolved_text_size(), DEFAULT_TEXT_SIZE);

        let config: AppConfig = toml::from_str(
            "[fonts]\ninterface = 'Adwaita Sans'\nmonospace = 'Adwaita Mono'\ntext_size = 99",
        )?;
        assert_eq!(config.fonts.interface, "Adwaita Sans");
        assert_eq!(config.fonts.monospace, "Adwaita Mono");
        assert_eq!(config.fonts.resolved_text_size(), 18);
        Ok(())
    }
}
