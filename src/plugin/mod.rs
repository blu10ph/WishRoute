//! 平台插件动态加载（设计文档 §4.1）。
//!
//! 契约：每个平台的插件编译为原生动态库（`wishroute-plugin-<os>.dll/.so/.dylib`），
//! 放在插件目录（环境变量 `WISHROUTE_PLUGIN_DIR`，默认可执行文件同级的
//! `plugins/`）。加载器按 `std::env::consts::OS` 定位文件，并校验：
//! 1. **ABI 版本**：导出符号 `wishroute_plugin_abi_version` 必须与
//!    [`PLUGIN_ABI_VERSION`] 一致；
//! 2. **接口哈希**：导出符号 `wishroute_plugin_surface` 返回的接口面描述
//!    字符串必须与 [`PLUGIN_SURFACE`] 一致（即“接口哈希”的字符串化形态，
//!    后端契约任何破坏性变更都会改变该字符串）。
//!
//! 任何一项不匹配即**拒绝加载该插件**并回退内置平台后端，拒绝原因如实
//! 上报，不静默降级（设计文档 §3.1 “Query, don't assume”）。

use libloading::{Library, Symbol};

use crate::backend::contract::NetworkBackend;
use crate::error::BackendError;

/// 插件 ABI 版本。后端契约的破坏性变更必须递增。
pub const PLUGIN_ABI_VERSION: u32 = 1;

/// 插件必须声明的接口面（“接口哈希”的字符串化形态）。
pub const PLUGIN_SURFACE: &str = "wishroute.backend.v1.ipv4-routes";

/// 当前平台插件的文件名。
pub fn plugin_file_name() -> String {
    let (prefix, ext) = match std::env::consts::DLL_EXTENSION {
        "dll" => ("", ".dll"),
        "so" => ("lib", ".so"),
        "dylib" => ("lib", ".dylib"),
        other => ("", other),
    };
    format!("{prefix}wishroute-plugin-{}{ext}", std::env::consts::OS)
}

/// 插件目录：`WISHROUTE_PLUGIN_DIR` 优先，否则可执行文件同级 `plugins/`。
pub fn plugin_dir() -> Option<std::path::PathBuf> {
    if let Ok(dir) = std::env::var("WISHROUTE_PLUGIN_DIR") {
        if !dir.trim().is_empty() {
            return Some(std::path::PathBuf::from(dir));
        }
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|p| p.join("plugins")))
}

/// 已加载的插件后端：持有动态库与后端对象。
///
/// 字段顺序即 drop 顺序（Rust 逆序 drop）：先销毁 `backend`
/// （调用插件内的析构代码），再卸载动态库。
pub struct LoadedPlugin {
    _library: Library,
    backend: Option<Box<dyn NetworkBackend>>,
    name: String,
}

impl LoadedPlugin {
    pub fn name(&self) -> &str {
        &self.name
    }
}

impl NetworkBackend for LoadedPlugin {
    fn capabilities(&self) -> crate::model::Capabilities {
        self.backend.as_ref().expect("backend alive").capabilities()
    }

    fn inspect(&self) -> Result<crate::model::NetworkSnapshot, BackendError> {
        self.backend.as_ref().expect("backend alive").inspect()
    }

    fn execute(
        &self,
        plan: &crate::model::MutationPlan,
    ) -> Result<crate::model::ExecutionReport, BackendError> {
        self.backend
            .as_ref()
            .expect("backend alive")
            .execute(plan)
    }
}

/// 尝试加载当前 OS 插件。
///
/// - `Ok(None)`：插件目录或文件不存在（正常，调用方回退内置后端）。
/// - `Ok(Some(..))`：插件加载并通过校验。
/// - `Err(reason)`：插件存在但加载或校验失败（拒绝加载，原因如实返回）。
pub fn try_load() -> Result<Option<LoadedPlugin>, String> {
    let Some(dir) = plugin_dir() else {
        return Ok(None);
    };
    let path = dir.join(plugin_file_name());
    load_from(&path)
}

/// 从指定文件加载并校验插件（测试注入用）。
pub fn load_from(path: &std::path::Path) -> Result<Option<LoadedPlugin>, String> {
    if !path.exists() {
        // 文件不存在不是错误：调用方回退内置后端。
        return Ok(None);
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let library = unsafe { Library::new(path) }
        .map_err(|e| format!("cannot load `{name}`: {e}"))?;

    // ABI 版本校验。
    let version: Symbol<unsafe extern "C" fn() -> u32> = unsafe {
        library
            .get(b"wishroute_plugin_abi_version\0")
            .map_err(|e| format!("`{name}` is missing symbol wishroute_plugin_abi_version: {e}"))?
    };
    let found_version = unsafe { version() };
    if found_version != PLUGIN_ABI_VERSION {
        return Err(format!(
            "`{name}` declares ABI version {found_version}, expected {PLUGIN_ABI_VERSION}"
        ));
    }

    // 接口哈希（接口面字符串）校验。
    let surface: Symbol<unsafe extern "C" fn() -> *const std::ffi::c_char> = unsafe {
        library
            .get(b"wishroute_plugin_surface\0")
            .map_err(|e| format!("`{name}` is missing symbol wishroute_plugin_surface: {e}"))?
    };
    let surface_ptr = unsafe { surface() };
    if surface_ptr.is_null() {
        return Err(format!("`{name}` returned a null surface string"));
    }
    let surface = unsafe { std::ffi::CStr::from_ptr(surface_ptr) }
        .to_string_lossy()
        .to_string();
    if surface != PLUGIN_SURFACE {
        return Err(format!(
            "`{name}` declares surface `{surface}`, expected `{PLUGIN_SURFACE}`"
        ));
    }

    // 创建后端对象：插件把 Box<dyn NetworkBackend> 转成裸指针交付，
    // 这里取回所有权并解包外层 Box。
    let create: Symbol<unsafe extern "C" fn() -> *mut std::ffi::c_void> = unsafe {
        library
            .get(b"wishroute_plugin_backend_create\0")
            .map_err(|e| format!("`{name}` is missing symbol wishroute_plugin_backend_create: {e}"))?
    };
    let raw = unsafe { create() };
    if raw.is_null() {
        return Err(format!("`{name}` failed to create a backend instance"));
    }
    let boxed: Box<Box<dyn NetworkBackend>> =
        unsafe { Box::from_raw(raw as *mut Box<dyn NetworkBackend>) };
    let backend: Box<dyn NetworkBackend> = *boxed;

    Ok(Some(LoadedPlugin {
        _library: library,
        backend: Some(backend),
        name,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_file_name_matches_current_os() {
        let name = plugin_file_name();
        match std::env::consts::OS {
            "windows" => assert_eq!(name, "wishroute-plugin-windows.dll"),
            "linux" => assert_eq!(name, "libwishroute-plugin-linux.so"),
            "macos" => assert_eq!(name, "libwishroute-plugin-macos.dylib"),
            _ => assert!(name.contains("wishroute-plugin")),
        }
    }

    #[test]
    fn missing_plugin_file_falls_back_to_builtin() {
        // 指向一个必然不存在的目录：应回退内置后端而不是报错。
        let dir = std::env::temp_dir().join("wishroute-no-such-plugin-dir");
        let path = dir.join(plugin_file_name());
        let _ = std::fs::remove_file(&path);
        assert!(matches!(load_from(&path), Ok(None)));
    }

    #[cfg(windows)]
    #[test]
    fn foreign_library_without_symbols_is_rejected() {
        // 复制一个不含 wishroute 符号的系统 DLL 冒充插件：
        // 加载成功但符号缺失，必须被拒绝（而不是静默使用）。
        let dir = std::env::temp_dir().join("wishroute-plugin-reject-test");
        std::fs::create_dir_all(&dir).expect("create dir");
        let fake = dir.join("wishroute-plugin-windows.dll");
        std::fs::copy("C:\\Windows\\System32\\version.dll", &fake).expect("copy system dll");
        let result = load_from(&fake);
        let _ = std::fs::remove_file(&fake);
        let reason = result.err().expect("must be rejected");
        assert!(
            reason.contains("missing symbol wishroute_plugin_abi_version"),
            "unexpected reason: {reason}"
        );
    }
}
