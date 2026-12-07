fn main() {
    // Windows 给主线程默认 1 MiB 栈；Teksilo 首窗口构建在调试模式下
    // 可能超出，按官方指南请求 8 MiB。
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let stack = match std::env::var("CARGO_CFG_TARGET_ENV").as_deref() {
            Ok("msvc") => "/STACK:8388608",
            _ => "-Wl,--stack,8388608",
        };
        println!("cargo:rustc-link-arg-bins={stack}");
    }
}
