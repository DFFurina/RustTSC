//! Android JNI 入口：把 rusttsc 客户端编成 `librusttsc_android.so` 给 Kotlin 调用。
//!
//! 编译：`bash packaging/android/build-so.sh`（内部走 cargo-ndk，四个 ABI 各出一份 .so）
//! 产物：`packaging/android/app/src/main/jniLibs/<abi>/librusttsc_android.so`
//!
//! 函数名规则：`Java_<包名>_<类名>_<方法名>`，与 `dev.rusttsc.android.Native` 对齐。

use jni::objects::{JClass, JString};
use jni::sys::jstring;
use jni::JNIEnv;

/// 把 Rust 字符串交给 JVM；新建失败时返回空指针，Kotlin 侧拿到的就是 null。
fn to_jstring(env: &mut JNIEnv, s: &str) -> jstring {
    match env.new_string(s) {
        Ok(v) => v.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

/// 版本串：Kotlin 侧用它确认 .so 已装载。
#[no_mangle]
pub extern "system" fn Java_dev_rusttsc_android_Native_version(
    mut env: JNIEnv,
    _class: JClass,
) -> jstring {
    to_jstring(&mut env, concat!("RustTSC android shim ", env!("CARGO_PKG_VERSION")))
}

/// 连接计划：与命令行 `rusttsc --dump-plan <host>` 等价，结果直接回字符串而不是打印。
#[no_mangle]
pub extern "system" fn Java_dev_rusttsc_android_Native_dumpPlan(
    mut env: JNIEnv,
    _class: JClass,
    host: JString,
) -> jstring {
    let host = match env.get_string(&host) {
        Ok(s) => s.to_string_lossy().into_owned(),
        Err(_) => String::new(),
    };
    if host.is_empty() {
        return to_jstring(&mut env, "error: empty host");
    }

    // 走与 CLI 同一条参数解析路径，安卓侧不用重复实现一套。
    let argv: Vec<String> = vec!["rusttsc".to_string(), "--dump-plan".to_string(), host];
    let cli = match rusttsc_cli::args::Cli::parse(&argv) {
        Ok(c) => c,
        Err(e) => return to_jstring(&mut env, &format!("error: {e}")),
    };

    let cfg = rusttsc_cli::run::session_cfg(&cli);
    let text = match rusttsc_core::handshake::Handshake::new(cfg).plan() {
        Ok(plan) => format!("{}", plan.describe()),
        Err(e) => format!("error: {e}"),
    };
    to_jstring(&mut env, &text)
}
