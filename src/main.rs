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

    let service = CoreService::from_boxed(platform_default_backend());
    match run(&cli, &service) {
        Ok(code) => std::process::exit(code),
        Err(err) => {
            let detail = err.detail();
            eprintln!("{}", tr_error((&err).into(), &detail));
            std::process::exit(1);
        }
    }
}

// BackendError 只在这里以完整形式出现；保留导入便于类型检查。
#[allow(dead_code)]
fn _assert_error_type(_: &BackendError) {}
