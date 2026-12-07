//! 配置模块：优先级 CLI 参数 > 环境变量 > 配置文件 > 默认值（设计文档 5.3）。
//!
//! CLI 与 GUI 共用同一份配置文件，保证两个入口行为一致。
//! 配置文件路径：优先 `WISHROUTE_CONFIG` 环境变量，其次当前目录 `config.toml`。

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

/// 用户偏好配置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AppConfig {
    /// 默认接口偏好。
    pub default_interface: Option<String>,
    /// 界面语言（CLI `--lang` 与 GUI 语言选择器共享）。
    pub lang: Option<String>,
    /// 常用规则：target 字符串 -> 出口接口名。
    #[serde(default)]
    pub rules: HashMap<String, String>,
}

/// 配置文件路径：优先 `WISHROUTE_CONFIG` 环境变量，其次 `./config.toml`。
pub fn config_path() -> PathBuf {
    std::env::var("WISHROUTE_CONFIG")
        .ok()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("config.toml"))
}

/// 从指定路径加载配置；文件不存在时返回默认值。
pub fn load_config_from(
    path: &std::path::Path,
) -> Result<AppConfig, Box<dyn std::error::Error>> {
    if path.exists() {
        let content = std::fs::read_to_string(path)?;
        let config = toml::from_str(&content)?;
        Ok(config)
    } else {
        Ok(AppConfig::default())
    }
}

/// 保存配置到指定路径。
pub fn save_config_to(path: &std::path::Path, config: &AppConfig) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let content = toml::to_string_pretty(config)?;
    std::fs::write(path, content)?;
    Ok(())
}

/// 按默认路径加载配置。
pub fn load_config() -> Result<AppConfig, Box<dyn std::error::Error>> {
    load_config_from(&config_path())
}

/// 按默认路径保存配置。
pub fn save_config(config: &AppConfig) -> Result<(), Box<dyn std::error::Error>> {
    save_config_to(&config_path(), config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn temp_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join("wishroute-config-tests");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir.join(name)
    }

    #[test]
    fn roundtrip_preserves_fields() {
        let path = temp_path("roundtrip.toml");
        let mut rules = HashMap::new();
        rules.insert("10.0.0.0/8".to_string(), "eth0".to_string());
        let config = AppConfig {
            default_interface: Some("wifi0".into()),
            lang: Some("zh-CN".into()),
            rules,
        };
        save_config_to(&path, &config).expect("save");
        let loaded = load_config_from(&path).expect("load");
        assert_eq!(loaded.default_interface.as_deref(), Some("wifi0"));
        assert_eq!(loaded.lang.as_deref(), Some("zh-CN"));
        assert_eq!(loaded.rules.get("10.0.0.0/8").map(|s| s.as_str()), Some("eth0"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn missing_file_returns_default() {
        let path = temp_path("definitely-missing.toml");
        let _ = std::fs::remove_file(&path);
        let loaded = load_config_from(&path).expect("load default");
        assert_eq!(loaded, AppConfig::default());
    }

    #[test]
    fn partial_file_uses_defaults() {
        let path = temp_path("partial.toml");
        std::fs::write(&path, "lang = \"en-US\"\n").expect("write");
        let loaded = load_config_from(&path).expect("load");
        assert_eq!(loaded.lang.as_deref(), Some("en-US"));
        assert!(loaded.rules.is_empty());
        assert!(loaded.default_interface.is_none());
        let _ = std::fs::remove_file(&path);
    }
}
