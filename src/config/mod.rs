//! 配置模块：优先级 CLI 参数 > 环境变量 > 配置文件 > 默认值（设计文档 5.3）。
//!
//! CLI 与 GUI 共用同一份配置文件，保证两个入口行为一致。
//! 配置文件路径：优先 `WISHROUTE_CONFIG` 环境变量，其次当前目录 `config.toml`。
//!
//! `rules` 是持久化规则层（用户意图）：`enabled = true` 表示该规则
//! 应存在于系统路由表，`enabled = false` 表示已停用（路由已从系统
//! 移除但保留定义，可随时重新启用）。

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// 一条持久化规则（用户意图）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedRule {
    /// 目标的规范化字符串（如 `198.51.100.0/24`）。
    pub target: String,
    /// 出口接口名。
    pub interface: String,
    /// 路由 metric。
    #[serde(default)]
    pub metric: Option<u32>,
    /// 是否启用（启用 = 应存在于系统路由表）。
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

fn default_enabled() -> bool {
    true
}

/// 用户偏好配置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AppConfig {
    /// 默认接口偏好。
    pub default_interface: Option<String>,
    /// 界面语言（CLI `--lang` 与 GUI 语言选择器共享）。
    pub lang: Option<String>,
    /// GUI 是否周期性自动刷新接口与规则（缺省开启）。
    ///
    /// 网络插拔 / Wi‑Fi 重连后路由与接口状态会变，手动刷新很容易读到
    /// 过期数据；老配置没有这个字段时按开启处理。
    #[serde(default)]
    pub auto_refresh: Option<bool>,
    /// 持久化规则（启用/禁用状态随配置保存）。
    #[serde(default)]
    pub rules: Vec<PersistedRule>,
}

impl AppConfig {
    /// 自动刷新是否启用（缺省 = 启用）。
    pub fn auto_refresh_enabled(&self) -> bool {
        self.auto_refresh.unwrap_or(true)
    }

    /// 按 (target, interface) 查找持久化规则。
    pub fn find_rule(&self, target: &str, interface: &str) -> Option<&PersistedRule> {
        self.rules
            .iter()
            .find(|r| r.target == target && r.interface == interface)
    }

    /// 插入或更新一条持久化规则（同 target+interface 去重）。
    pub fn upsert_rule(&mut self, rule: PersistedRule) {
        if let Some(existing) = self
            .rules
            .iter_mut()
            .find(|r| r.target == rule.target && r.interface == rule.interface)
        {
            *existing = rule;
        } else {
            self.rules.push(rule);
        }
    }

    /// 按 target 修改启用状态，返回是否找到。
    pub fn set_rule_enabled(&mut self, target: &str, enabled: bool) -> bool {
        let mut found = false;
        for rule in self.rules.iter_mut().filter(|r| r.target == target) {
            rule.enabled = enabled;
            found = true;
        }
        found
    }

    /// 删除指定 target 的全部持久化规则，返回是否删除了至少一条。
    pub fn remove_rule(&mut self, target: &str) -> bool {
        let before = self.rules.len();
        self.rules.retain(|r| r.target != target);
        before != self.rules.len()
    }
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

    fn temp_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join("wishroute-config-tests");
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir.join(name)
    }

    #[test]
    fn roundtrip_preserves_fields() {
        let path = temp_path("roundtrip.toml");
        let config = AppConfig {
            default_interface: Some("wifi0".into()),
            lang: Some("zh-CN".into()),
            auto_refresh: Some(false),
            rules: vec![PersistedRule {
                target: "198.51.100.0/24".into(),
                interface: "WLAN".into(),
                metric: Some(50),
                enabled: true,
            }],
        };
        save_config_to(&path, &config).expect("save");
        let loaded = load_config_from(&path).expect("load");
        assert_eq!(loaded.default_interface.as_deref(), Some("wifi0"));
        assert_eq!(loaded.lang.as_deref(), Some("zh-CN"));
        assert_eq!(loaded.rules.len(), 1);
        assert_eq!(loaded.rules[0].target, "198.51.100.0/24");
        assert_eq!(loaded.rules[0].interface, "WLAN");
        assert_eq!(loaded.rules[0].metric, Some(50));
        assert!(loaded.rules[0].enabled);
        assert_eq!(loaded.auto_refresh, Some(false));
        assert!(!loaded.auto_refresh_enabled(), "显式关闭后不应再自动刷新");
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
        // 旧配置文件没有 auto_refresh 字段时按“开启”处理。
        assert!(loaded.auto_refresh_enabled());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn rule_helpers_upsert_and_toggle() {
        let mut config = AppConfig::default();
        config.upsert_rule(PersistedRule {
            target: "10.0.0.0/8".into(),
            interface: "eth0".into(),
            metric: None,
            enabled: true,
        });
        config.upsert_rule(PersistedRule {
            target: "10.0.0.0/8".into(),
            interface: "eth0".into(),
            metric: Some(42),
            enabled: true,
        });
        // upsert 覆盖而不重复。
        assert_eq!(config.rules.len(), 1);
        assert_eq!(config.rules[0].metric, Some(42));

        assert!(config.set_rule_enabled("10.0.0.0/8", false));
        assert!(!config.find_rule("10.0.0.0/8", "eth0").unwrap().enabled);
        assert!(!config.set_rule_enabled("9.9.9.9/32", true));

        assert!(config.remove_rule("10.0.0.0/8"));
        assert!(!config.remove_rule("10.0.0.0/8"));
        assert!(config.rules.is_empty());
    }
}
