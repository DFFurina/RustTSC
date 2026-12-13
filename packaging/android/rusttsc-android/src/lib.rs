//! Android JNI 入口：把 rusttsc 客户端编成 `librusttsc_android.so` 给 Kotlin 调用。
//!
//! 编译：`bash packaging/android/build-so.sh`（内部走 cargo-ndk，四个 ABI 各出一份 .so）
//! 产物：`packaging/android/app/src/main/jniLibs/<abi>/librusttsc_android.so`
//!
//! 函数名规则：`Java_<包名>_<类名>_<方法名>`，与 `dev.rusttsc.android.Native` 对齐。
//! 会话本身在 [`session`] 里；本文件只做参数搬运与错误串转换，不阻塞调用线程。
//!
//! 约定：返回 `String` 的入口成功时回 `null`、失败时回错误正文；返回 `boolean`
//! 的入口表示「这条输入/这个操作有没有被受理」。
//!
//! **每个入口都包了 [`guarded`]**：release profile 是 `panic = "unwind"`，panic 会展开，
//! 而展开到 `extern "system"` 边界上是未定义行为，所以 panic 必须在这里被接住。

pub mod callback;
pub mod pointer;
mod session;

use std::panic::AssertUnwindSafe;

use jni::objects::{JObject, JString};
use jni::sys::{jboolean, jfloat, jint, jstring};
use jni::JNIEnv;

/// 像 `JavaVM` 一样，`JNIEnv` 只在调用线程上用；这里不做任何跨线程保存。
const NATIVE_CLASS: &str = "dev/rusttsc/android/Native";

/// panic hook：把 panic 的 `file:line` 与 message 写进日志文件并送到状态行。
///
/// 顺序是「先落盘再回调」：回调要经 JNI 进 Kotlin，那一步本身可能失败。hook 里只做字符串
/// 拼接与文件追加，且整体包在 `catch_unwind` 里——hook 自己再 panic 就没救了。
/// 原 hook 也照调一遍，保留系统原有行为（Android 上会写 logcat）。
fn install_panic_hook() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let loc = info
                .location()
                .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
                .unwrap_or_else(|| "unknown location".to_string());
            // payload 通常是 &str 或 String，都不是就只记类型未知。
            let msg = info
                .payload()
                .downcast_ref::<&str>()
                .map(|s| (*s).to_string())
                .or_else(|| info.payload().downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "non-string panic payload".to_string());
            let text = format!("native panic at {loc}: {msg}");
            let _ = std::panic::catch_unwind(|| session::report_panic(&text));
            prev(info);
        }));
    });
}

/// 在 JNI 入口外面包一层：Rust panic 不许穿过 FFI 边界。
///
/// `panic = "unwind"` 之后 panic 会展开，展开穿过 `extern "system"` 是未定义行为
/// （新版编译器直接 abort），所以每个入口都自己接住，把 panic 变成返回值：返回 `String`
/// 的入口回错误正文，返回 `boolean` 的入口回 false，`void` 入口什么都不回（只记日志）。
///
/// **为什么可以 `AssertUnwindSafe`**：闭包会捕获 `&mut JNIEnv` 一类的值，它们没有实现
/// `UnwindSafe`。这里这样是安全的，因为 panic 之后这一次调用整体作废（把失败返回给
/// Kotlin），`JNIEnv` 本身只是线程局部句柄，jni 0.21 的局部帧在析构里退出，
/// 不会把 JVM 留在半途状态；闭包捕获的 Rust 值也都在展开时正常 drop。
fn guarded<T>(what: &str, fallback: T, body: impl FnOnce() -> T) -> T {
    match std::panic::catch_unwind(AssertUnwindSafe(body)) {
        Ok(v) => v,
        Err(_) => {
            // hook 已经写过 file:line 与 message 了；这里补一条「这次调用作废」。
            session::report_panic(&format!(
                "jni entry {what} panicked, this call returned a failure"
            ));
            fallback
        }
    }
}

/// 把 Rust 字符串交给 JVM；新建失败时返回空指针，Kotlin 侧拿到的就是 null。
fn to_jstring(env: &mut JNIEnv, s: &str) -> jstring {
    match env.new_string(s) {
        Ok(v) => v.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

/// JNI 的字符串是 NUL 结尾的修改版 UTF-8：这里按字节取出再宽容解码。
fn jni_bytes(raw: &jni::strings::JNIStr) -> String {
    String::from_utf8_lossy(raw.to_bytes()).into_owned()
}

/// 成功返回 null，失败返回错误串。
fn reply(env: &mut JNIEnv, r: Result<(), String>) -> jstring {
    match r {
        Ok(()) => std::ptr::null_mut(),
        Err(e) => to_jstring(env, &e),
    }
}

/// 从 Kotlin 的配置对象上读一个 `String` 字段，取不到返回 `None`。
///
/// **`getter` 要传 JVM 上的方法名**：Kotlin 的 `val host: String` 编译出来的 getter 叫
/// `getHost`，JNI 里没有叫 `host` 的方法，传 `"host"` 会拿到 `NoSuchMethodError`。
/// 字段只有 Kotlin 一份来源，Rust 侧不长期持有这个对象，读完就扔。
fn cfg_string(env: &mut JNIEnv, obj: &JObject, getter: &str) -> Option<String> {
    let v = env.call_method(obj, getter, "()Ljava/lang/String;", &[]).ok()?;
    let o = v.l().ok()?;
    if o.as_raw().is_null() {
        return None;
    }
    let s = JString::from(o);
    env.get_string(&s).ok().map(|js| jni_bytes(&js))
}

/// 从 Kotlin 的配置对象上读一个 `Int` 字段（JVM 上的 getter 名同理）。
fn cfg_int(env: &mut JNIEnv, obj: &JObject, getter: &str) -> Option<i32> {
    env.call_method(obj, getter, "()I", &[])
        .ok()
        .and_then(|v| v.i().ok())
}

/// 版本串：Kotlin 侧用它确认 .so 已装载。
///
/// **第二个参数是「单例实例」，不是类。** Kotlin 的 `Native` 是 `object`，它的
/// `external fun` 全是实例方法，JNI 传进来的一律是 `Native.INSTANCE`（`jobject`）。
/// `JClass` / `JObject` 在 jni 0.21 里都是同一根指针的透明包装，不主动解引用就没区别；
/// 但这里统一写成 `JObject`，免得后面有人以为拿到的是类。
#[no_mangle]
pub extern "system" fn Java_dev_rusttsc_android_Native_version(
    mut env: JNIEnv,
    _this: JObject,
) -> jstring {
    install_panic_hook();
    let _ = NATIVE_CLASS;
    guarded("version", std::ptr::null_mut(), || {
        to_jstring(&mut env, concat!("RustTSC android ", env!("CARGO_PKG_VERSION")))
    })
}

/// 把 Kotlin 传进来的 `SessionCfg` 字段读回来，拼成一行文本。
///
/// 配置对象由 Kotlin 自己 `new`（`SessionCfg` 是普通类），Rust 侧只读它的字段：
/// 这条「Rust 读 Kotlin 对象字段」的路就是 [`Java_dev_rusttsc_android_Native_start`]
/// 依赖的那一条，所以它能回出一行字段，就说明 `start` 的取参路径是通的。
/// 从前那种「Rust 侧 `new_object` 造 Kotlin 对象」的写法已经删掉：`Native` 是
/// `object`，`get_object_class` 拿到的是 `Native` 的类，拿它去找 `SessionCfg` 的构造
/// 必然 `NoSuchMethodError`（实测就是点 Connect 报这个）。
///
/// **口令不回原文**，只回长度；其余字段原样回。
///
/// **第二个参数是「单例实例」，不是类。** Kotlin 的 `Native` 是 `object`，它的
/// `external fun` 全是实例方法，JNI 传进来的一律是 `Native.INSTANCE`（`jobject`）。
#[no_mangle]
pub extern "system" fn Java_dev_rusttsc_android_Native_describe(
    mut env: JNIEnv,
    _this: JObject,
    cfg: JObject,
) -> jstring {
    install_panic_hook();
    guarded("describe", std::ptr::null_mut(), || {
        let host = cfg_string(&mut env, &cfg, "getHost").unwrap_or_default();
        let port = cfg_int(&mut env, &cfg, "getPort").unwrap_or(0);
        let user = cfg_string(&mut env, &cfg, "getUser").unwrap_or_default();
        let password = cfg_string(&mut env, &cfg, "getPassword").unwrap_or_default();
        let domain = cfg_string(&mut env, &cfg, "getDomain").unwrap_or_default();
        let cert = cfg_string(&mut env, &cfg, "getCert").unwrap_or_default();
        let width = cfg_int(&mut env, &cfg, "getWidth").unwrap_or(0);
        let height = cfg_int(&mut env, &cfg, "getHeight").unwrap_or(0);
        let line = format!(
            "host={host} port={port} user={user} domain={domain} pass={}chars cert={cert} size={width}x{height}",
            password.chars().count(),
        );
        to_jstring(&mut env, &line)
    })
}

/// 起一次会话。`cb` 是实现了 `Native.Callbacks` 的对象（Activity 自己实现）。
///
/// 立刻返回：真正连、跑会话循环都在后台线程上。成功返回 null，失败返回错误串。
#[no_mangle]
pub extern "system" fn Java_dev_rusttsc_android_Native_start(
    mut env: JNIEnv,
    _this: JObject,
    cfg: JObject,
    cb: JObject,
) -> jstring {
    install_panic_hook();
    guarded("start", std::ptr::null_mut(), || {
        // 字段从 Kotlin 侧的对象读回来：配置只有一份来源，Rust 不长期持有 Kotlin 对象。
        // 读法见 `cfg_string`：getter 名要传 JVM 上的 `getHost` 这种名字。
        let parsed = (|| -> Result<(), String> {
            let host = cfg_string(&mut env, &cfg, "getHost").unwrap_or_default();
            if host.trim().is_empty() {
                return Err("host is empty".to_string());
            }
            let port = cfg_int(&mut env, &cfg, "getPort").unwrap_or(3389);
            let width = cfg_int(&mut env, &cfg, "getWidth").unwrap_or(0);
            let height = cfg_int(&mut env, &cfg, "getHeight").unwrap_or(0);
            let config = session::SessionCfg {
                host: host.trim().to_string(),
                port: if port <= 0 || port > i32::from(u16::MAX) {
                    3389
                } else {
                    port as u16
                },
                user: cfg_string(&mut env, &cfg, "getUser").unwrap_or_default(),
                password: cfg_string(&mut env, &cfg, "getPassword").unwrap_or_default(),
                domain: cfg_string(&mut env, &cfg, "getDomain").filter(|d| !d.is_empty()),
                cert: cfg_string(&mut env, &cfg, "getCert")
                    .unwrap_or_else(|| "strict".to_string()),
                width: clamp_side(width),
                height: clamp_side(height),
            };
            let caller = callback::Caller::bind(&mut env, &cb)?;
            session::open(config, caller)
        })();
        reply(&mut env, parsed)
    })
}

/// 日志文件路径（应用私有目录里那个）。Rust 拿不到 `filesDir`，只能由 Kotlin 报进来。
///
/// panic hook 往这个文件写 `file:line` 与 message；返回是否受理。
#[no_mangle]
pub extern "system" fn Java_dev_rusttsc_android_Native_setLogFile(
    mut env: JNIEnv,
    _this: JObject,
    path: JString,
) -> jboolean {
    install_panic_hook();
    guarded("setLogFile", jni::sys::JNI_FALSE, || {
        let got = match env.get_string(&path) {
            Ok(v) => jni_bytes(&v),
            Err(_) => String::new(),
        };
        if session::set_log_file(&got) {
            jni::sys::JNI_TRUE
        } else {
            jni::sys::JNI_FALSE
        }
    })
}

/// 停当前会话；返回是否真的停掉了。
#[no_mangle]
pub extern "system" fn Java_dev_rusttsc_android_Native_stop(
    _env: JNIEnv,
    _this: JObject,
) -> jboolean {
    install_panic_hook();
    guarded("stop", jni::sys::JNI_FALSE, || {
        if session::stop() {
            jni::sys::JNI_TRUE
        } else {
            jni::sys::JNI_FALSE
        }
    })
}

/// 会话是否在跑。
#[no_mangle]
pub extern "system" fn Java_dev_rusttsc_android_Native_alive(
    _env: JNIEnv,
    _this: JObject,
) -> jboolean {
    install_panic_hook();
    guarded("alive", jni::sys::JNI_FALSE, || {
        if session::live() {
            jni::sys::JNI_TRUE
        } else {
            jni::sys::JNI_FALSE
        }
    })
}

/// 视口等比缩放倍率（Kotlin 侧尺寸变化时报一次，只用于状态显示）。
#[no_mangle]
pub extern "system" fn Java_dev_rusttsc_android_Native_setScale(
    _env: JNIEnv,
    _this: JObject,
    scale: jfloat,
) {
    install_panic_hook();
    guarded("setScale", (), || {
        if scale.is_finite() && scale > 0.0 {
            session::set_scale(scale);
        }
    })
}

/// 动态分辨率：把手机当前可用尺寸作为 `DisplayReq` 投给会话线程。
///
/// 会话循环自己会查 DisplayControl 通道协商出来没有，所以这里只负责投递，
/// 通道没开或队列满时静默丢弃（尺寸变化会再来一次）。返回有没有被受理。
#[no_mangle]
pub extern "system" fn Java_dev_rusttsc_android_Native_resize(
    _env: JNIEnv,
    _this: JObject,
    width: jint,
    height: jint,
    dpi: jint,
) -> jboolean {
    install_panic_hook();
    guarded("resize", jni::sys::JNI_FALSE, || {
        if session::send_display(width, height, dpi) {
            jni::sys::JNI_TRUE
        } else {
            jni::sys::JNI_FALSE
        }
    })
}

/// 指针操作。`action`：0 移动 / 1 按下 / 2 抬起 / 3 垂直滚轮 / 4 水平滚轮。
#[no_mangle]
pub extern "system" fn Java_dev_rusttsc_android_Native_pointer(
    _env: JNIEnv,
    _this: JObject,
    x: jint,
    y: jint,
    action: jint,
    mask: jint,
    units: jint,
) -> jboolean {
    install_panic_hook();
    guarded("pointer", jni::sys::JNI_FALSE, || {
        use pointer::PointerOp;
        let op = match action {
            0 => PointerOp::Move,
            1 => PointerOp::Button {
                mask,
                down: true,
            },
            2 => PointerOp::Button {
                mask,
                down: false,
            },
            3 => PointerOp::Wheel {
                units,
                vertical: true,
            },
            4 => PointerOp::Wheel {
                units,
                vertical: false,
            },
            _ => return jni::sys::JNI_FALSE,
        };
        if session::send(vec![session::Op::Pointer { op, x, y }]) {
            jni::sys::JNI_TRUE
        } else {
            jni::sys::JNI_FALSE
        }
    })
}

/// 键盘事件。`vk` 是 Android 虚拟键码（即 Windows VK）。
#[no_mangle]
pub extern "system" fn Java_dev_rusttsc_android_Native_key(
    _env: JNIEnv,
    _this: JObject,
    vk: jint,
    scan: jint,
    down: jboolean,
    extended: jboolean,
) -> jboolean {
    install_panic_hook();
    guarded("key", jni::sys::JNI_FALSE, || {
        let op = session::Op::Key {
            vk,
            scan,
            down: down == jni::sys::JNI_TRUE,
            extended: extended == jni::sys::JNI_TRUE,
        };
        if session::send(vec![op]) {
            jni::sys::JNI_TRUE
        } else {
            jni::sys::JNI_FALSE
        }
    })
}

/// 一个有字符的按键（映射不出 VK 时用）。
#[no_mangle]
pub extern "system" fn Java_dev_rusttsc_android_Native_text(
    _env: JNIEnv,
    _this: JObject,
    ch: jint,
    down: jboolean,
) -> jboolean {
    install_panic_hook();
    guarded("text", jni::sys::JNI_FALSE, || {
        let Some(c) = char::from_u32(ch as u32) else {
            return jni::sys::JNI_FALSE;
        };
        let op = session::Op::Char {
            ch: c,
            down: down == jni::sys::JNI_TRUE,
        };
        if session::send(vec![op]) {
            jni::sys::JNI_TRUE
        } else {
            jni::sys::JNI_FALSE
        }
    })
}

/// 桌面边长：夹到 16..=4096，挡住表单里的离谱数字。
fn clamp_side(v: i32) -> u16 {
    if v <= 0 {
        return 0;
    }
    v.clamp(16, 4096) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sides_are_clamped_into_a_usable_range() {
        assert_eq!(clamp_side(0), 0);
        assert_eq!(clamp_side(-1), 0);
        assert_eq!(clamp_side(8), 16);
        assert_eq!(clamp_side(1920), 1920);
        assert_eq!(clamp_side(99999), 4096);
    }

    #[test]
    fn the_class_name_matches_the_kotlin_package() {
        assert_eq!(NATIVE_CLASS, "dev/rusttsc/android/Native");
        assert!(NATIVE_CLASS.starts_with("dev/rusttsc/android/"));
    }

    /// `guarded` 必须把 panic 变成返回值，而不是让它穿出去。
    #[test]
    fn guarded_turns_a_panic_into_the_fallback_value() {
        let kept = guarded("test", 7_i32, || 7_i32);
        assert_eq!(kept, 7);
        let rescued = guarded("test", -1_i32, || panic!("boom"));
        assert_eq!(rescued, -1);
    }
}
