//! 国际化：基于 Fluent 的 CLI / GUI 共享资源。
//!
//! - 核心层与插件层不持有任何 UI 字符串，只返回结构化错误码（设计文档 §6.3 边界）。
//! - CLI 与 GUI 从同一批 `.ftl` 资源中按当前 locale 取消息。
//! - 语言选择优先级：`--lang` 参数 > `LANG` / `LC_ALL` 环境变量 > 配置文件 > 默认值。

use std::fmt::Write as _;
use std::sync::{OnceLock, RwLock};

use fluent_bundle::{FluentArgs, FluentBundle, FluentResource};
use unic_langid::LanguageIdentifier;

/// 支持的 locale。
pub const SUPPORTED_LOCALES: &[&str] = &["en-US", "zh-CN"];

/// 默认 locale。
pub const DEFAULT_LOCALE: &str = "zh-CN";

/// Fluent 资源（编译期嵌入）。资源同时位于仓库根 `locales/`，
/// 供 teksilo 的 `tr!` 宏做编译期键校验（见设计文档 §6.3）。
const EN_US: &str = include_str!("../../locales/en-US/main.ftl");
const ZH_CN: &str = include_str!("../../locales/zh-CN/main.ftl");

fn resources(lang: &str) -> &'static str {
    match lang {
        "en-US" => EN_US,
        _ => ZH_CN,
    }
}

/// 一个 locale 对应的消息集合。
pub struct I18n {
    lang: String,
    bundle: FluentBundle<FluentResource>,
}

impl I18n {
    /// 构造指定 locale 的消息集合；未知 locale 回退到默认 locale。
    pub fn new(lang: &str) -> Self {
        let lang = normalize_locale(lang);
        let id: LanguageIdentifier =
            lang.parse().unwrap_or_else(|_| DEFAULT_LOCALE.parse().unwrap());
        let mut bundle = FluentBundle::new(vec![id]);
        bundle.set_use_isolating(false);
        match FluentResource::try_new(resources(&lang).to_string()) {
            Ok(resource) => {
                bundle.add_resource(resource).ok();
            }
            Err((_resource, errors)) => {
                // 资源随源码分发，语法错误属于构建期缺陷，这里显式暴露。
                let mut detail = String::new();
                for err in errors {
                    let _ = write!(detail, " {err}");
                }
                eprintln!("i18n resource parse failed for {lang}:{detail}");
            }
        }
        Self { lang, bundle }
    }

    pub fn lang(&self) -> &str {
        &self.lang
    }

    /// 取一条消息；缺失时返回键本身（便于测试发现缺失）。
    pub fn tr(&self, key: &str) -> String {
        self.tr_args(key, &[])
    }

    /// 取一条带参数的消息。
    pub fn tr_args(&self, key: &str, args: &[(&str, &str)]) -> String {
        let Some(message) = self.bundle.get_message(key) else {
            return key.to_string();
        };
        let Some(pattern) = message.value() else {
            return key.to_string();
        };
        let mut fluent_args = FluentArgs::new();
        for (name, value) in args {
            fluent_args.set(*name, *value);
        }
        let mut errors = Vec::new();
        let formatted = self
            .bundle
            .format_pattern(pattern, Some(&fluent_args), &mut errors);
        let mut text = formatted.to_string();
        if !errors.is_empty() {
            let mut detail = String::new();
            for err in errors {
                let _ = write!(detail, " {err}");
            }
            text.push_str(&detail);
        }
        text
    }

    /// 取一条错误码对应的消息（`$detail` 插入错误内部数据）。
    pub fn tr_error(&self, code: crate::error::ErrorCode, detail: &str) -> String {
        let key = code.key();
        if self.bundle.get_message(key).is_some() {
            self.tr_args(key, &[("detail", detail)])
        } else {
            let mut text = key.to_string();
            if !detail.is_empty() {
                let _ = write!(text, ": {detail}");
            }
            text
        }
    }
}

/// 归一化 locale：`zh_CN`、`en` 等写法映射到受支持的 locale。
pub fn normalize_locale(input: &str) -> String {
    let normalized = input.replace('_', "-");
    if SUPPORTED_LOCALES.contains(&normalized.as_str()) {
        return normalized;
    }
    let lower = normalized.to_ascii_lowercase();
    if lower.starts_with("zh") {
        "zh-CN".to_string()
    } else if lower.starts_with("en") {
        "en-US".to_string()
    } else {
        DEFAULT_LOCALE.to_string()
    }
}

/// 从环境变量探测语言（`LC_ALL` > `LANG`）；未设置时返回 None。
pub fn lang_from_env() -> Option<String> {
    for key in ["LC_ALL", "LANG"] {
        if let Ok(value) = std::env::var(key) {
            let value = value.trim().to_string();
            // "C" / "C.UTF-8" 等 POSIX locale 不参与语言选择。
            if !value.is_empty() && !value.starts_with('C') {
                return Some(normalize_locale(&value));
            }
        }
    }
    None
}

/// 进程级当前 locale。
static CURRENT: OnceLock<RwLock<String>> = OnceLock::new();

fn current_slot() -> &'static RwLock<String> {
    CURRENT.get_or_init(|| RwLock::new(DEFAULT_LOCALE.to_string()))
}

/// 设置进程级 locale。
pub fn set_lang(lang: &str) {
    if let Ok(mut slot) = current_slot().write() {
        *slot = normalize_locale(lang);
    }
}

/// 当前进程 locale。
pub fn lang() -> String {
    current_slot()
        .read()
        .map(|s| s.clone())
        .unwrap_or_else(|_| DEFAULT_LOCALE.to_string())
}

/// 便捷函数：按当前 locale 取消息。
pub fn tr(key: &str) -> String {
    tr_args(key, &[])
}

/// 便捷函数：按当前 locale 取带参数的消息。
pub fn tr_args(key: &str, args: &[(&str, &str)]) -> String {
    I18n::new(&lang()).tr_args(key, args)
}

/// 便捷函数：按当前 locale 取错误消息。
pub fn tr_error(code: crate::error::ErrorCode, detail: &str) -> String {
    I18n::new(&lang()).tr_error(code, detail)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;

    #[test]
    fn normalize_maps_families() {
        assert_eq!(normalize_locale("zh_CN"), "zh-CN");
        assert_eq!(normalize_locale("en"), "en-US");
        assert_eq!(normalize_locale("en_GB"), "en-US");
        assert_eq!(normalize_locale("fr-FR"), "zh-CN");
    }

    #[test]
    fn messages_resolve_for_both_locales() {
        let zh = I18n::new("zh-CN");
        let en = I18n::new("en-US");
        assert!(zh.tr("app-title").contains("随心路由"));
        assert!(en.tr("app-title").contains("Network Interface Policy Manager"));
        assert_eq!(en.tr("missing-key"), "missing-key");
    }

    #[test]
    fn args_are_interpolated() {
        let zh = I18n::new("zh-CN");
        let msg = zh.tr_args("cmd-rule-add-applied", &[("target", "10.0.0.0/8"), ("interface", "eth0")]);
        assert!(msg.contains("10.0.0.0/8"), "got: {msg}");
        assert!(msg.contains("eth0"), "got: {msg}");
    }

    #[test]
    fn error_messages_include_detail() {
        let zh = I18n::new("zh-CN");
        let msg = zh.tr_error(ErrorCode::InterfaceNotFound, "eth9");
        assert!(msg.contains("eth9"), "got: {msg}");
        assert!(msg.contains("接口不存在"), "got: {msg}");
    }

    #[test]
    fn every_error_code_has_a_key() {
        let codes = [
            ErrorCode::PermissionDenied,
            ErrorCode::UnsupportedOperation,
            ErrorCode::InterfaceNotFound,
            ErrorCode::InvalidTarget,
            ErrorCode::RuleNotFound,
            ErrorCode::ExecutionFailed,
            ErrorCode::NonConvergent,
            ErrorCode::PluginLoadFailed,
            ErrorCode::AbiMismatch,
            ErrorCode::ConfigError,
            ErrorCode::ElevationCancelled,
            ErrorCode::ElevationFailed,
            ErrorCode::Unknown,
        ];
        for locale in SUPPORTED_LOCALES {
            let i18n = I18n::new(locale);
            for code in codes {
                let key = code.key();
                let msg = i18n.tr(key);
                assert_ne!(msg, key, "missing key {key} in {locale}");
            }
        }
    }
}
