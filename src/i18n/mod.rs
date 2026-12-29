//! 国际化：基于 Fluent 的 CLI / GUI 共享资源。
//!
//! - 核心层与插件层不持有任何 UI 字符串，只返回结构化错误码（设计文档 §6.3 边界）。
//! - CLI 与 GUI 从同一批 `.ftl` 资源中按当前 locale 取消息。
//! - 语言选择优先级：`--lang` 参数 > `LANG` / `LC_ALL` 环境变量 > 配置文件 > 默认值。
//!
//! ## 语言来源
//!
//! 1. **内置主要语言**：编译期嵌入（[`BUILTIN_LOCALES`]），开箱即用。
//! 2. **外部语言文件**：可执行文件同级 `locales/` 目录（可用 `WISHROUTE_LOCALES_DIR`
//!    覆盖），启动时扫描：
//!    - `locales/<locale>/main.ftl`（一个目录可放多个 `.ftl`，按文件名排序合并）；
//!    - `locales/<locale>.ftl`（单文件）。
//!
//!    其中 `<locale>` 是 BCP-47 标签（如 `eo`、`pt-BR`、`zh-Hant-TW`）。外部同名
//!    语言覆盖内置翻译（未翻译的键自动用内置内容补齐），外部独有语言直接出现在
//!    语言列表里。带语法错误的文件/目录会被忽略并在 stderr 说明原因，不影响其它语言。
//!
//! 缺键时按 当前语言 → `en-US` → `zh-CN` → 键名 的顺序回退。

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::OnceLock;

use fluent_bundle::{FluentArgs, FluentBundle, FluentResource};
use unic_langid::LanguageIdentifier;

/// 默认 locale。
pub const DEFAULT_LOCALE: &str = "zh-CN";

/// 源 locale：缺键时的第一回退语言。
pub const SOURCE_LOCALE: &str = "en-US";

/// 覆盖外部语言目录位置的环境变量（默认取可执行文件同级的 `locales/`）。
pub const LOCALES_DIR_ENV: &str = "WISHROUTE_LOCALES_DIR";

/// 可执行文件同级目录下的语言文件夹名。
pub const LOCALES_DIR_NAME: &str = "locales";

/// 内置主要语言资源（编译期嵌入）。顺序即 GUI 语言选择器的展示顺序。
const BUILTIN_LOCALES: &[(&str, &str)] = &[
    ("zh-CN", include_str!("../../locales/zh-CN/main.ftl")),
    ("zh-TW", include_str!("../../locales/zh-TW/main.ftl")),
    ("en-US", include_str!("../../locales/en-US/main.ftl")),
    ("ja-JP", include_str!("../../locales/ja-JP/main.ftl")),
    ("ko-KR", include_str!("../../locales/ko-KR/main.ftl")),
    ("de-DE", include_str!("../../locales/de-DE/main.ftl")),
    ("fr-FR", include_str!("../../locales/fr-FR/main.ftl")),
    ("es-ES", include_str!("../../locales/es-ES/main.ftl")),
    ("pt-BR", include_str!("../../locales/pt-BR/main.ftl")),
    ("ru-RU", include_str!("../../locales/ru-RU/main.ftl")),
    ("it-IT", include_str!("../../locales/it-IT/main.ftl")),
    ("ar-SA", include_str!("../../locales/ar-SA/main.ftl")),
];

/// 一个可用语言及其资源内容。
#[derive(Clone, Debug)]
pub struct LocaleEntry {
    /// 规范化的 BCP-47 标签（如 `zh-CN`、`eo`）。
    pub tag: &'static str,
    /// 该语言的 `.ftl` 资源（外部文件按文件名排序；覆盖内置时会追加补齐用的内置剩余键）。
    pub resources: &'static [&'static str],
}

/// 启动时扫描得到的语言目录：内置语言 + 外部语言。
#[derive(Clone, Debug, Default)]
pub struct LocaleCatalog {
    entries: Vec<LocaleEntry>,
}

impl LocaleCatalog {
    /// 全部可用语言，内置在前（固定顺序），外部独有语言按标签排序在后。
    pub fn entries(&self) -> &[LocaleEntry] {
        &self.entries
    }

    /// 可用语言标签列表。
    pub fn tags(&self) -> Vec<&'static str> {
        self.entries.iter().map(|e| e.tag).collect()
    }

    /// 按规范化标签查找语言。
    pub fn find(&self, tag: &str) -> Option<&LocaleEntry> {
        self.entries.iter().find(|e| e.tag == tag)
    }
}

fn leak_str(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

fn leak_resources(resources: Vec<&'static str>) -> &'static [&'static str] {
    Box::leak(resources.into_boxed_slice())
}

/// 把用户输入/目录名解析成 `LanguageIdentifier`：去空白、去掉 `.UTF-8` / `@modifier`
/// 后缀，并接受 `zh_CN` 这类下划线写法。
fn parse_locale_tag(raw: &str) -> Option<LanguageIdentifier> {
    let cleaned = raw.trim();
    let cleaned = cleaned.split(|c| c == '.' || c == '@').next().unwrap_or(cleaned);
    if cleaned.is_empty() {
        return None;
    }
    let cleaned = cleaned.replace('_', "-");
    cleaned.parse::<LanguageIdentifier>().ok()
}

/// 目录名 / 文件名是否是语言标签。语言子标签限制为 2~3 个字母，
/// 避免把 `backup`、`main` 之类的普通名字误认成语言。
fn locale_tag_from_name(name: &str) -> Option<String> {
    let parsed = parse_locale_tag(name)?;
    let language_len = parsed.language.as_str().len();
    if !(2..=3).contains(&language_len) {
        return None;
    }
    Some(parsed.to_string())
}

/// 读取并校验单个 `.ftl` 文件；失败时返回可读的原因。
fn read_ftl_file(path: &Path) -> Result<&'static str, String> {
    let content = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    FluentResource::try_new(content.clone())
        .map_err(|(_, errs)| format!("Fluent parse error: {errs:?}"))?;
    Ok(leak_str(content))
}

/// 读取目录下的全部 `.ftl`（不递归，按文件名排序合并）。
fn read_ftl_dir(dir: &Path) -> Result<Vec<&'static str>, String> {
    let read = std::fs::read_dir(dir).map_err(|e| e.to_string())?;
    let mut files: Vec<PathBuf> = read
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("ftl"))
        })
        .collect();
    files.sort();

    // 先全部读入并校验，再泄漏为 'static：任一文件语法错误则整个语言被忽略。
    let mut contents = Vec::with_capacity(files.len());
    for file in &files {
        let content =
            std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
        FluentResource::try_new(content.clone())
            .map_err(|(_, errs)| format!("{}: {errs:?}", file.display()))?;
        contents.push(content);
    }
    Ok(contents.into_iter().map(leak_str).collect())
}

/// 扫描外部语言目录。
///
/// 支持两种布局：
/// - `locales/<locale>/.../*.ftl`
/// - `locales/<locale>.ftl`
///
/// 同名的目录与单文件会合并；非法名字静默跳过，语法错误会在 stderr 说明。
fn scan_external(dir: &Path) -> BTreeMap<String, Vec<&'static str>> {
    let mut found: BTreeMap<String, Vec<&'static str>> = BTreeMap::new();
    let read = match std::fs::read_dir(dir) {
        Ok(read) => read,
        Err(err) => {
            if err.kind() != std::io::ErrorKind::NotFound {
                eprintln!(
                    "wishroute: cannot read locale directory {}: {err}",
                    dir.display()
                );
            }
            return found;
        }
    };
    let mut entries: Vec<_> = read.filter_map(Result::ok).collect();
    entries.sort_by_key(|entry| entry.file_name());

    for entry in entries {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            let Some(tag) = locale_tag_from_name(&name) else {
                continue;
            };
            match read_ftl_dir(&path) {
                Ok(files) if files.is_empty() => {
                    eprintln!(
                        "wishroute: locale directory {} has no .ftl files; ignored",
                        path.display()
                    );
                }
                Ok(files) => found.entry(tag).or_default().extend(files),
                Err(err) => {
                    eprintln!(
                        "wishroute: locale directory {} ignored: {err}",
                        path.display()
                    );
                }
            }
        } else if path.is_file()
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("ftl"))
        {
            let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let Some(tag) = locale_tag_from_name(stem) else {
                continue;
            };
            match read_ftl_file(&path) {
                Ok(content) => found.entry(tag).or_default().push(content),
                Err(err) => {
                    eprintln!(
                        "wishroute: locale file {} ignored: {err}",
                        path.display()
                    );
                }
            }
        }
    }
    found
}

/// 若一行是 Fluent 消息定义（`key = ...` 或 `key=...`，顶格），返回 key。
fn message_key_of_line(line: &str) -> Option<&str> {
    let first = *line.as_bytes().first()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    let end = line
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
        .unwrap_or(line.len());
    let rest = line[end..].trim_start();
    if rest.starts_with('=') {
        Some(&line[..end])
    } else {
        None
    }
}

/// 从内置资源里剔除外部文件已经定义的键，生成补齐用的剩余资源。
///
/// Fluent 的 `add_resource` 对重复键会报 Overriding 错误（虽然仍保留首个定义），
/// 所以这里按顶层消息块过滤，确保同一语言内不会出现重复键。外部文件是完整
/// 翻译时返回 `None`，不会产生多余资源。
fn missing_builtin_resource(builtin: &str, external: &[&str]) -> Option<&'static str> {
    let mut defined: HashSet<String> = HashSet::new();
    for src in external {
        for line in src.lines() {
            if let Some(key) = message_key_of_line(line) {
                defined.insert(key.to_string());
            }
        }
    }
    let mut out = String::new();
    let mut keep = false;
    for line in builtin.lines() {
        if let Some(key) = message_key_of_line(line) {
            keep = !defined.contains(key);
            if keep {
                out.push_str(line);
                out.push('\n');
            }
        } else if keep {
            out.push_str(line);
            out.push('\n');
        }
    }
    if out.trim().is_empty() {
        None
    } else {
        Some(leak_str(out))
    }
}

/// 从指定目录加载语言目录（内置语言始终包含；外部同名语言覆盖并补齐）。
///
/// `dir` 为 `None` 或目录不存在时仅返回内置语言。
pub fn load_catalog(dir: Option<&Path>) -> LocaleCatalog {
    let mut external = dir.map(scan_external).unwrap_or_default();
    let mut entries = Vec::new();

    for (tag, builtin_src) in BUILTIN_LOCALES {
        let canonical = parse_locale_tag(tag)
            .map(|id| id.to_string())
            .unwrap_or_else(|| (*tag).to_string());
        if let Some(ext) = external.remove(&canonical) {
            let mut resources = ext;
            if let Some(rest) = missing_builtin_resource(builtin_src, &resources) {
                resources.push(rest);
            }
            entries.push(LocaleEntry {
                tag,
                resources: leak_resources(resources),
            });
        } else {
            entries.push(LocaleEntry {
                tag,
                resources: leak_resources(vec![*builtin_src]),
            });
        }
    }

    for (tag, resources) in external {
        entries.push(LocaleEntry {
            tag: leak_str(tag),
            resources: leak_resources(resources),
        });
    }

    LocaleCatalog { entries }
}

/// 外部语言目录位置：环境变量 `WISHROUTE_LOCALES_DIR` > 可执行文件同级 `locales/`。
pub fn locales_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(LOCALES_DIR_ENV) {
        if !dir.is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    let exe = std::env::current_exe().ok()?;
    exe.parent().map(|parent| parent.join(LOCALES_DIR_NAME))
}

/// 进程级语言目录（首次访问时扫描一次）。
pub fn catalog() -> &'static LocaleCatalog {
    static CATALOG: OnceLock<LocaleCatalog> = OnceLock::new();
    CATALOG.get_or_init(|| load_catalog(locales_dir().as_deref()))
}

/// 当前可用语言标签（内置 + 外部自定义）。
pub fn available_locales() -> Vec<String> {
    catalog()
        .entries()
        .iter()
        .map(|entry| entry.tag.to_string())
        .collect()
}

/// 一个 locale 对应的消息集合。
pub struct I18n {
    lang: String,
    bundles: Vec<FluentBundle<FluentResource>>,
}

fn build_bundle(lang: &LanguageIdentifier, resources: &[&'static str]) -> FluentBundle<FluentResource> {
    let mut bundle = FluentBundle::new(vec![lang.clone()]);
    bundle.set_use_isolating(false);
    for src in resources {
        match FluentResource::try_new((*src).to_string()) {
            Ok(resource) => {
                // 重复键以先定义的资源为准；忽略 Overriding 错误。
                bundle.add_resource(resource).ok();
            }
            Err((_resource, errors)) => {
                // 内置资源有语法错误属于构建期缺陷；外部资源在扫描阶段已校验。
                let mut detail = String::new();
                for err in errors {
                    let _ = write!(detail, " {err}");
                }
                eprintln!("i18n resource parse failed for {lang}:{detail}");
            }
        }
    }
    bundle
}

impl I18n {
    /// 按进程级语言目录构造指定 locale 的消息集合；未知 locale 回退到默认 locale。
    pub fn new(lang: &str) -> Self {
        Self::with_catalog(lang, catalog())
    }

    /// 按指定语言目录构造（便于测试与不依赖全局目录的场景）。
    pub fn with_catalog(lang: &str, catalog: &LocaleCatalog) -> Self {
        let lang = normalize_locale_in(catalog, lang);
        let mut bundles = Vec::new();
        let mut added: Vec<&str> = Vec::new();
        // 回退顺序：当前语言 → 源语言(en-US) → 默认语言(zh-CN)。
        for tag in [lang.as_str(), SOURCE_LOCALE, DEFAULT_LOCALE] {
            if added.iter().any(|seen| *seen == tag) {
                continue;
            }
            let Some(entry) = catalog.find(tag) else {
                continue;
            };
            let Ok(id) = tag.parse::<LanguageIdentifier>() else {
                continue;
            };
            bundles.push(build_bundle(&id, entry.resources));
            added.push(tag);
        }
        Self { lang, bundles }
    }

    pub fn lang(&self) -> &str {
        &self.lang
    }

    fn has_key(&self, key: &str) -> bool {
        self.bundles
            .iter()
            .any(|bundle| bundle.get_message(key).is_some())
    }

    /// 取一条消息；缺失时返回键本身（便于测试发现缺失）。
    pub fn tr(&self, key: &str) -> String {
        self.tr_args(key, &[])
    }

    /// 取一条带参数的消息；当前语言缺失时按回退链查找。
    pub fn tr_args(&self, key: &str, args: &[(&str, &str)]) -> String {
        for bundle in &self.bundles {
            let Some(message) = bundle.get_message(key) else {
                continue;
            };
            let Some(pattern) = message.value() else {
                continue;
            };
            let mut fluent_args = FluentArgs::new();
            for (name, value) in args {
                fluent_args.set(*name, *value);
            }
            let mut errors = Vec::new();
            let formatted = bundle.format_pattern(pattern, Some(&fluent_args), &mut errors);
            let mut text = formatted.to_string();
            if !errors.is_empty() {
                let mut detail = String::new();
                for err in errors {
                    let _ = write!(detail, " {err}");
                }
                text.push_str(&detail);
            }
            return text;
        }
        key.to_string()
    }

    /// 取一条错误码对应的消息（`$detail` 插入错误内部数据）。
    pub fn tr_error(&self, code: crate::error::ErrorCode, detail: &str) -> String {
        let key = code.key();
        if self.has_key(key) {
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

/// 归一化 locale：精确匹配 → 中文简繁 → 同语言（任意地区）→ 默认语言。
///
/// 例：`zh_CN` / `zh-Hans` → `zh-CN`，`zh-Hant` / `zh-HK` → `zh-TW`，
/// `en-GB` → `en-US`，`de` → `de-DE`，`eo`（外部自定义）→ `eo`。
pub fn normalize_locale(input: &str) -> String {
    normalize_locale_in(catalog(), input)
}

/// 在给定语言目录内归一化 locale。
pub fn normalize_locale_in(catalog: &LocaleCatalog, input: &str) -> String {
    let fallback = || DEFAULT_LOCALE.to_string();
    let Some(wanted) = parse_locale_tag(input) else {
        return fallback();
    };
    let entries = &catalog.entries;

    let parsed: Vec<(LanguageIdentifier, &LocaleEntry)> = entries
        .iter()
        .filter_map(|entry| parse_locale_tag(entry.tag).map(|id| (id, entry)))
        .collect();

    // 1) 精确匹配（忽略大小写 / 地区大小写变体）。
    if let Some((_, entry)) = parsed.iter().find(|(id, _)| *id == wanted) {
        return entry.tag.to_string();
    }

    // 2) 中文简繁：Hant 或台港澳地区优先 zh-TW，其余优先 zh-CN。
    if wanted.language.as_str() == "zh" {
        let traditional = wanted
            .script
            .as_ref()
            .is_some_and(|script| script.as_str().eq_ignore_ascii_case("Hant"))
            || wanted
                .region
                .as_ref()
                .is_some_and(|region| matches!(region.as_str(), "TW" | "HK" | "MO"));
        let preferred = if traditional { "zh-TW" } else { "zh-CN" };
        if let Some(entry) = entries.iter().find(|entry| entry.tag == preferred) {
            return entry.tag.to_string();
        }
    }

    // 3) 同语言同脚本（脚本字段一致，含都未指定）。
    if let Some((_, entry)) = parsed
        .iter()
        .find(|(id, _)| id.language == wanted.language && id.script == wanted.script)
    {
        return entry.tag.to_string();
    }

    // 4) 同语言，任意地区；仅一侧指定脚本时允许（如 zh-Hans 不会落到 zh-Hant）。
    if let Some((_, entry)) = parsed.iter().find(|(id, _)| {
        id.language == wanted.language && (id.script.is_none() || wanted.script.is_none())
    }) {
        return entry.tag.to_string();
    }

    // 5) 仅同语言兜底。
    if let Some((_, entry)) = parsed.iter().find(|(id, _)| id.language == wanted.language) {
        return entry.tag.to_string();
    }

    fallback()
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
static CURRENT: OnceLock<std::sync::RwLock<String>> = OnceLock::new();

fn current_slot() -> &'static std::sync::RwLock<String> {
    CURRENT.get_or_init(|| std::sync::RwLock::new(DEFAULT_LOCALE.to_string()))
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

// `FluentBundle` 内部用 `RefCell` 做记忆化，不是 `Sync`，缓存放线程本地。
thread_local! {
    static BUNDLE_CACHE: RefCell<HashMap<String, Rc<I18n>>> = RefCell::new(HashMap::new());
}

fn with_cached<R>(lang: &str, f: impl FnOnce(&I18n) -> R) -> R {
    let normalized = normalize_locale(lang);
    BUNDLE_CACHE.with(|cache| {
        let existing = cache.borrow().get(&normalized).cloned();
        if let Some(i18n) = existing {
            return f(&i18n);
        }
        let i18n = Rc::new(I18n::with_catalog(&normalized, catalog()));
        cache.borrow_mut().insert(normalized, Rc::clone(&i18n));
        f(&i18n)
    })
}

/// 便捷函数：按当前 locale 取消息。
pub fn tr(key: &str) -> String {
    let lang = lang();
    with_cached(&lang, |i18n| i18n.tr(key))
}

/// 便捷函数：按当前 locale 取带参数的消息。
pub fn tr_args(key: &str, args: &[(&str, &str)]) -> String {
    let lang = lang();
    with_cached(&lang, |i18n| i18n.tr_args(key, args))
}

/// 便捷函数：按当前 locale 取错误消息。
pub fn tr_error(code: crate::error::ErrorCode, detail: &str) -> String {
    let lang = lang();
    with_cached(&lang, |i18n| i18n.tr_error(code, detail))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;
    use std::path::PathBuf;

    /// 每个测试独占的临时目录（并行测试互不干扰）。
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "wishroute-i18n-{}-{name}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("create temp locales dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn write(&self, relative: &str, content: &str) {
            let path = self.0.join(relative);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("create parent dir");
            }
            std::fs::write(path, content).expect("write fixture");
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn extract_keys(src: &str) -> Vec<String> {
        src.lines()
            .filter_map(message_key_of_line)
            .map(str::to_string)
            .collect()
    }

    /// 取出某个 key 的完整消息块（从 key 行到下一个顶层消息之前）。
    fn message_block(src: &str, key: &str) -> Option<String> {
        let mut start = None;
        let mut lines: Vec<&str> = Vec::new();
        for line in src.lines() {
            match message_key_of_line(line) {
                Some(k) if k == key => {
                    start = Some(lines.len());
                    lines.push(line);
                }
                Some(_) => {
                    if start.is_some() {
                        break;
                    }
                    lines.push(line);
                }
                None => {
                    if start.is_some() {
                        lines.push(line);
                    }
                }
            }
        }
        let start = start?;
        Some(lines[start..].join("\n"))
    }

    fn variables_in(text: &str) -> HashSet<String> {
        let mut vars = HashSet::new();
        let bytes = text.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'$' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_alphabetic() {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len()
                    && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_')
                {
                    end += 1;
                }
                vars.insert(text[start..end].to_string());
                i = end;
            } else {
                i += 1;
            }
        }
        vars
    }

    #[test]
    fn builtin_catalog_contains_major_locales() {
        let catalog = load_catalog(None);
        let tags = catalog.tags();
        for expected in [
            "zh-CN", "zh-TW", "en-US", "ja-JP", "ko-KR", "de-DE", "fr-FR", "es-ES",
            "pt-BR", "ru-RU", "it-IT", "ar-SA",
        ] {
            assert!(tags.contains(&expected), "missing builtin locale {expected}: {tags:?}");
        }
        assert_eq!(tags[0], DEFAULT_LOCALE);
        assert!(compile_check_same_keys());
    }

    /// 所有内置语言必须定义 zh-CN 的全部键，且插值变量一致（防止漏译/漏写 `$detail`）。
    fn compile_check_same_keys() -> bool {
        let zh_src = BUILTIN_LOCALES
            .iter()
            .find(|(tag, _)| *tag == "zh-CN")
            .expect("zh-CN builtin")
            .1;
        let keys = extract_keys(zh_src);
        assert!(keys.len() > 150, "unexpectedly few keys: {}", keys.len());
        for (tag, src) in BUILTIN_LOCALES {
            FluentResource::try_new((*src).to_string())
                .unwrap_or_else(|(_, errs)| panic!("{tag}: Fluent parse errors: {errs:?}"));
            let locale_keys: HashSet<String> = extract_keys(src).into_iter().collect();
            for key in &keys {
                assert!(
                    locale_keys.contains(key),
                    "{tag} is missing key `{key}`"
                );
                let zh_block = message_block(zh_src, key).expect("zh key block");
                let loc_block = message_block(src, key).expect("locale key block");
                let zh_vars = variables_in(&zh_block);
                let loc_vars = variables_in(&loc_block);
                assert_eq!(
                    loc_vars, zh_vars,
                    "{tag}: placeholders differ for `{key}`"
                );
            }
        }
        true
    }

    #[test]
    fn normalize_maps_families() {
        assert_eq!(normalize_locale("zh_CN"), "zh-CN");
        assert_eq!(normalize_locale("zh-Hans"), "zh-CN");
        assert_eq!(normalize_locale("zh-Hant"), "zh-TW");
        assert_eq!(normalize_locale("zh-HK"), "zh-TW");
        assert_eq!(normalize_locale("en"), "en-US");
        assert_eq!(normalize_locale("en_GB"), "en-US");
        assert_eq!(normalize_locale("de_DE.UTF-8"), "de-DE");
        assert_eq!(normalize_locale("ja"), "ja-JP");
        assert_eq!(normalize_locale("fr-CA"), "fr-FR");
        assert_eq!(normalize_locale("xx-YY"), DEFAULT_LOCALE);
        assert_eq!(normalize_locale(""), DEFAULT_LOCALE);
    }

    #[test]
    fn messages_resolve_for_builtin_locales() {
        let zh = I18n::new("zh-CN");
        let en = I18n::new("en-US");
        assert!(zh.tr("app-title").contains("随心路由"));
        assert!(en.tr("app-title").contains("Network Interface Policy Manager"));
        assert_eq!(en.tr("missing-key"), "missing-key");

        for tag in ["zh-TW", "ja-JP", "ko-KR", "de-DE", "fr-FR", "es-ES", "pt-BR", "ru-RU", "it-IT", "ar-SA"] {
            let i18n = I18n::new(tag);
            assert_eq!(i18n.lang(), tag);
            let title = i18n.tr("app-title");
            assert!(!title.is_empty(), "{tag}: empty app-title");
            assert_ne!(title, "app-title", "{tag}: untranslated app-title");
        }
    }

    #[test]
    fn args_are_interpolated() {
        let zh = I18n::new("zh-CN");
        let msg = zh.tr_args(
            "cmd-rule-add-applied",
            &[("target", "10.0.0.0/8"), ("interface", "eth0")],
        );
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
    fn every_error_code_has_a_key_in_every_builtin_locale() {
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
        let catalog = load_catalog(None);
        for entry in catalog.entries() {
            let i18n = I18n::with_catalog(entry.tag, &catalog);
            for code in codes {
                let key = code.key();
                let msg = i18n.tr(key);
                assert_ne!(msg, key, "missing key {key} in {}", entry.tag);
            }
        }
    }

    #[test]
    fn external_directory_adds_custom_locale_with_fallback() {
        let dir = TempDir::new("custom-dir");
        dir.write(
            "eo/01-main.ftl",
            "app-title = WishRoute · Trafika Politika Administrilo\n",
        );
        dir.write(
            "eo/02-extra.ftl",
            "gui-language = Lingvo\n",
        );
        let catalog = load_catalog(Some(dir.path()));
        assert!(catalog.tags().contains(&"eo"));

        let eo = I18n::with_catalog("eo", &catalog);
        assert_eq!(eo.lang(), "eo");
        assert_eq!(eo.tr("app-title"), "WishRoute · Trafika Politika Administrilo");
        assert_eq!(eo.tr("gui-language"), "Lingvo");
        // 未翻译的键回退到 en-US。
        let en = I18n::with_catalog("en-US", &catalog);
        assert_eq!(eo.tr("gui-nav-settings"), en.tr("gui-nav-settings"));
        // 外部语言参与归一化。
        assert_eq!(normalize_locale_in(&catalog, "eo"), "eo");
    }

    #[test]
    fn external_flat_file_overrides_builtin_and_keeps_other_keys() {
        let dir = TempDir::new("override-flat");
        dir.write(
            "ja-JP.ftl",
            "app-title = テスト用タイトル\ngui-nav-settings = 設定テスト\n",
        );
        let catalog = load_catalog(Some(dir.path()));
        assert_eq!(
            catalog.tags().iter().filter(|t| **t == "ja-JP").count(),
            1,
            "override must not duplicate the locale"
        );

        let ja = I18n::with_catalog("ja-JP", &catalog);
        assert_eq!(ja.tr("app-title"), "テスト用タイトル");
        assert_eq!(ja.tr("gui-nav-settings"), "設定テスト");
        // 被覆盖的内置语言里，外部未提供的键仍用内置日语补齐。
        let builtin_ja = I18n::with_catalog("ja-JP", &load_catalog(None));
        assert_eq!(ja.tr("gui-refresh"), builtin_ja.tr("gui-refresh"));
        assert_ne!(ja.tr("gui-refresh"), "gui-refresh");
    }

    #[test]
    fn invalid_external_locale_is_ignored_but_others_load() {
        let dir = TempDir::new("invalid");
        dir.write("xx-XX/main.ftl", "= not a message id\n");
        dir.write("notes/main.ftl", "app-title = should be ignored (not a locale tag)\n");
        dir.write(
            "eo/main.ftl",
            "app-title = Esperanto title\n",
        );
        let catalog = load_catalog(Some(dir.path()));
        let tags = catalog.tags();
        assert!(!tags.contains(&"xx-XX"), "malformed locale must be skipped");
        assert!(!tags.iter().any(|t| *t == "notes"), "non-locale dir must be skipped");
        assert!(tags.contains(&"eo"));
        let eo = I18n::with_catalog("eo", &catalog);
        assert_eq!(eo.tr("app-title"), "Esperanto title");
    }
}
