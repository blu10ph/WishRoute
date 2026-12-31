use clap::Parser;
use wishroute::backend::platform_default_backend;
use wishroute::cli::{Cli, run};
use wishroute::config::{AppConfig, load_config};
use wishroute::i18n::{
    lang_from_env, normalize_locale, set_lang, tr_error, DEFAULT_LOCALE,
};
use wishroute::{CoreService, error::BackendError};

fn main() {
    let cli = Cli::parse();

    // 双击启动（无子命令）走 GUI：如果这个控制台窗口是系统为本进程单独
    // 创建的（没有父终端也在使用），就分离它，避免 GUI 后面挂着黑框。
    // 从 cmd / PowerShell 启动时控制台进程列表里还有父 shell，保持不动。
    #[cfg(windows)]
    if cli.command.is_none() {
        detach_own_console();
    }

    // 语言优先级（设计文档 5.4）：--lang > LANG / LC_ALL > 配置文件 > 默认值。
    let config: AppConfig = load_config().unwrap_or_default();
    let lang = cli
        .lang
        .clone()
        .map(|l| normalize_locale(&l))
        .or_else(lang_from_env)
        .or_else(|| config.lang.as_deref().map(normalize_locale))
        .unwrap_or_else(|| DEFAULT_LOCALE.to_string());
    set_lang(&lang);

    let service = CoreService::new(platform_default_backend());
    match run(&cli, &service) {
        Ok(code) => std::process::exit(code),
        Err(err) => {
            let detail = err.detail();
            eprintln!("{}", tr_error((&err).into(), &detail));
            std::process::exit(1);
        }
    }
}

#[cfg(windows)]
fn detach_own_console() {
    use windows_sys::Win32::System::Console::{FreeConsole, GetConsoleProcessList};
    let mut pids = [0u32; 2];
    let count = unsafe { GetConsoleProcessList(pids.as_mut_ptr(), pids.len() as u32) };
    // count == 1：只有本进程挂在该控制台（资源管理器双击）；0 = 没有控制台；
    // >1 说明还有父 shell 等进程共用控制台，不能分离。
    if count == 1 {
        unsafe { FreeConsole() };
    }
}

// BackendError 只在这里以完整形式出现；保留导入便于类型检查。
#[allow(dead_code)]
fn _assert_error_type(_: &BackendError) {}
