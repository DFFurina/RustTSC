//! `rusttsc-gui` 可执行入口。
//!
//! 桌面平台是普通 main；Android 走 native activity 的 `android_main`，
//! 两者共用 [`rusttsc_gui::app::App`]。

fn main() {
    rusttsc_gui::tracing_init();
    let argv: Vec<String> = std::env::args().collect();
    let mut args = rusttsc_gui::cli::Args::from_env_and_args(argv.clone());
    if let Some(err) = args.error.take() {
        // `--help` 也走这条路：原文打印出来就好，然后按「没给参数」继续跑。
        eprintln!("{err}");
    }
    if let Err(e) = rusttsc_gui::run(args) {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

/// Android 入口：native activity 起来后由系统调 `android_main`。
///
/// winit 的 Android 后端自己接生命周期与 InputQueue，这里只把 `App` 跑起来。
/// 本机没有 NDK，这条路径只保证能编过，未在真机验证。
#[cfg(feature = "android")]
mod android_entry {
    use android_activity::AndroidApp;

    #[no_mangle]
    fn android_main(_app: AndroidApp) {
        rusttsc_gui::tracing_init();
        let args = rusttsc_gui::cli::Args::from_env_and_args([String::from("rusttsc-gui")]);
        if let Err(e) = rusttsc_gui::run(args) {
            eprintln!("{e}");
        }
    }
}
