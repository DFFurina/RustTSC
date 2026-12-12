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

pub mod callback;
pub mod pointer;
mod session;

use jni::objects::{JObject, JString, JValue};
use jni::sys::{jboolean, jfloat, jint, jstring};
use jni::JNIEnv;

/// 像 `JavaVM` 一样，`JNIEnv` 只在调用线程上用；这里不做任何跨线程保存。
const NATIVE_CLASS: &str = "dev/rusttsc/android/Native";

/// 建一次 panic hook。release profile 是 `panic = "abort"`，
/// panic 之后进程必死，但 hook 能在死之前把 panic 正文经回调送到状态行，
/// 用户至少知道崩在哪一行，而不是屏幕直接黑掉。
fn install_panic_hook() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            // 回调本身也可能再 panic（那就只剩 prev 了），所以包一层 catch_unwind。
            let text = format!("native panic: {info}");
            let _ = std::panic::catch_unwind(|| session::report_panic(&text));
            prev(info);
        }));
    });
}

/// 把 Rust 字符串交给 JVM；新建失败时返回空指针，Kotlin 侧拿到的就是 null。
fn to_jstring(env: &mut JNIEnv, s: &str) -> jstring {
    match env.new_string(s) {
        Ok(v) => v.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

/// 把 Kotlin 的字符串取成 Rust 字符串（UTF-8；取不到就是空串）。
fn from_jstring(env: &mut JNIEnv, s: &JString) -> String {
    match env.get_string(s) {
        Ok(v) => jni_bytes(&v),
        Err(_) => String::new(),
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
    to_jstring(&mut env, concat!("RustTSC android ", env!("CARGO_PKG_VERSION")))
}

/// 建会话配置。字段顺序与 Kotlin 侧 `Native.SessionCfg` 的构造参数一致。
///
/// **第二个参数是「单例实例」，不是类。** Kotlin 的 `Native` 是 `object`，它的
/// `external fun` 都是**实例方法**，所以 JNI 传进来的是 `Native.INSTANCE`（`jobject`），
/// 不是 `jclass`。这里必须先 `get_object_class` 换成真正的类再用：
/// 直接把实例当类传给 `GetMethodID`/`NewObject`，ART 会按 Class 去解引用它，
/// 结果是 **SIGSEGV 进程崩溃**（实测：点 Connect 就闪退）。
///
/// 失败时返回 **null**（不是错误串）：Kotlin 侧的返回类型是 `SessionCfg?`，
/// 回一个 String 会被当成 `SessionCfg` 使用。错误原因由调用方按 null 处理。
#[no_mangle]
pub extern "system" fn Java_dev_rusttsc_android_Native_sessionCfg(
    mut _env: JNIEnv,
    this: JObject,
    host: JString,
    port: jint,
    user: JString,
    password: JString,
    domain: JString,
    cert: JString,
    width: jint,
    height: jint,
) -> jstring {
    let env = &mut _env;
    let host_s = from_jstring(env, &host);
    if host_s.trim().is_empty() {
        return std::ptr::null_mut();
    }
    let domain_s = from_jstring(env, &domain);
    let cfg = session::SessionCfg {
        host: host_s.trim().to_string(),
        port: if port <= 0 || port > i32::from(u16::MAX) {
            3389
        } else {
            port as u16
        },
        user: from_jstring(env, &user),
        password: from_jstring(env, &password),
        domain: if domain_s.trim().is_empty() {
            None
        } else {
            Some(domain_s.trim().to_string())
        },
        cert: from_jstring(env, &cert),
        width: clamp_side(width),
        height: clamp_side(height),
    };

    let host = match env.new_string(&cfg.host) {
        Ok(v) => v,
        Err(_) => return std::ptr::null_mut(),
    };
    let user = match env.new_string(&cfg.user) {
        Ok(v) => v,
        Err(_) => return std::ptr::null_mut(),
    };
    let pass = match env.new_string(&cfg.password) {
        Ok(v) => v,
        Err(_) => return std::ptr::null_mut(),
    };
    let dom = match env.new_string(cfg.domain.as_deref().unwrap_or("")) {
        Ok(v) => v,
        Err(_) => return std::ptr::null_mut(),
    };
    let cert = match env.new_string(&cfg.cert) {
        Ok(v) => v,
        Err(_) => return std::ptr::null_mut(),
    };
    let args = [
        JValue::Object(host.as_ref()),
        JValue::Int(jint::from(cfg.port)),
        JValue::Object(user.as_ref()),
        JValue::Object(pass.as_ref()),
        JValue::Object(dom.as_ref()),
        JValue::Object(cert.as_ref()),
        JValue::Int(jint::from(cfg.width)),
        JValue::Int(jint::from(cfg.height)),
    ];
    // 实例 -> 类；这一步是上面那段注释说的关键，别改回直接用 `this`。
    let cls = match env.get_object_class(&this) {
        Ok(c) => c,
        Err(_) => return std::ptr::null_mut(),
    };
    let sig = "(Ljava/lang/String;ILjava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;II)V";
    match env.new_object(&cls, sig, &args) {
        Ok(obj) => obj.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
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
    // 字段从 Java 侧的对象读回来：配置只有一份来源，Rust 不长期持有 Kotlin 对象。
    let cfg_ref = &cfg;
    let string_field = |env: &mut JNIEnv, name: &str| -> Option<String> {
        let v = env.call_method(cfg_ref, name, "()Ljava/lang/String;", &[]).ok()?;
        let obj = v.l().ok()?;
        if obj.as_raw().is_null() {
            return None;
        }
        let s = JString::from(obj);
        env.get_string(&s).ok().map(|js| jni_bytes(&js))
    };
    let int_field = |env: &mut JNIEnv, name: &str| -> Option<i32> {
        env.call_method(cfg_ref, name, "()I", &[])
            .ok()
            .and_then(|v| v.i().ok())
    };

    let parsed = (|| -> Result<(), String> {
        let host = string_field(&mut env, "host").unwrap_or_default();
        if host.trim().is_empty() {
            return Err("host is empty".to_string());
        }
        let port = int_field(&mut env, "port").unwrap_or(3389);
        let width = int_field(&mut env, "width").unwrap_or(0);
        let height = int_field(&mut env, "height").unwrap_or(0);
        let config = session::SessionCfg {
            host: host.trim().to_string(),
            port: if port <= 0 || port > i32::from(u16::MAX) {
                3389
            } else {
                port as u16
            },
            user: string_field(&mut env, "user").unwrap_or_default(),
            password: string_field(&mut env, "password").unwrap_or_default(),
            domain: string_field(&mut env, "domain").filter(|d| !d.is_empty()),
            cert: string_field(&mut env, "cert").unwrap_or_else(|| "strict".to_string()),
            width: clamp_side(width),
            height: clamp_side(height),
        };
        let caller = callback::Caller::bind(&mut env, &cb)?;
        session::open(config, caller)
    })();
    reply(&mut env, parsed)
}

/// 停当前会话；返回是否真的停掉了。
#[no_mangle]
pub extern "system" fn Java_dev_rusttsc_android_Native_stop(
    _env: JNIEnv,
    _this: JObject,
) -> jboolean {
    if session::stop() {
        jni::sys::JNI_TRUE
    } else {
        jni::sys::JNI_FALSE
    }
}

/// 会话是否在跑。
#[no_mangle]
pub extern "system" fn Java_dev_rusttsc_android_Native_alive(
    _env: JNIEnv,
    _this: JObject,
) -> jboolean {
    if session::live() {
        jni::sys::JNI_TRUE
    } else {
        jni::sys::JNI_FALSE
    }
}

/// 视口等比缩放倍率（Kotlin 侧尺寸变化时报一次，只用于状态显示）。
#[no_mangle]
pub extern "system" fn Java_dev_rusttsc_android_Native_setScale(
    _env: JNIEnv,
    _this: JObject,
    scale: jfloat,
) {
    if scale.is_finite() && scale > 0.0 {
        session::set_scale(scale);
    }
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
    if session::send_display(width, height, dpi) {
        jni::sys::JNI_TRUE
    } else {
        jni::sys::JNI_FALSE
    }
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
}

/// 一个有字符的按键（映射不出 VK 时用）。
#[no_mangle]
pub extern "system" fn Java_dev_rusttsc_android_Native_text(
    _env: JNIEnv,
    _this: JObject,
    ch: jint,
    down: jboolean,
) -> jboolean {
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
}
