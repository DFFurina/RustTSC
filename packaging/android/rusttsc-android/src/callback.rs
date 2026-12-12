//! JNI 回调通道：Rust 工作线程把帧、尺寸、状态与错误交给 Kotlin。
//!
//! 回调对象由 Kotlin 实现（`dev.rusttsc.android.Native.Callbacks`），`start` 时传进来，
//! 这里存成全局引用，之后在网络工作线程上 `attach_current_thread_as_daemon` 后调用。
//! 方法按名字+签名解析：签名对不上时会返回 `Err` 并被记进日志，不是静默丢帧。
//!
//! 每次回调都开一个 local frame：工作线程是常驻的，不开 frame 的话每次 `NewByteArray`
//! 建的 local ref 都会挂在线程的局部引用表上，几十帧以后就把表撑爆了。

use jni::errors::Result as JniResult;
use jni::objects::{GlobalRef, JObject, JValue};
use jni::sys::{jint, jsize};
use jni::{JavaVM, JNIEnv};

/// 回调方法名与签名，与 Kotlin `Native.Callbacks` 的实现一一对应。
const ON_SIZE: (&str, &str) = ("onSize", "(II)V");
const ON_FRAME: (&str, &str) = ("onFrame", "([BIIIIF)V");
const ON_STATUS: (&str, &str) = ("onStatus", "(Ljava/lang/String;)V");
const ON_ERROR: (&str, &str) = ("onError", "(Ljava/lang/String;)V");

/// 一次回调用的局部引用槽位数量。
const LOCAL_FRAME: i32 = 8;

/// Kotlin 侧的帧出口。
pub struct Caller {
    vm: JavaVM,
    obj: GlobalRef,
}

impl Caller {
    /// 建全局引用；`obj` 为 null 时返回 `Err`。
    pub fn bind(env: &mut JNIEnv, obj: &JObject) -> Result<Self, String> {
        if obj.as_raw().is_null() {
            return Err("callback object is null".to_string());
        }
        let vm = env.get_java_vm().map_err(|e| format!("java vm: {e}"))?;
        let global = env
            .new_global_ref(obj)
            .map_err(|e| format!("callback global ref: {e}"))?;
        Ok(Self { vm, obj: global })
    }

    /// 当前线程挂到 JVM 上，跑一次回调。
    ///
    /// 工作线程用 daemon 挂载：线程结束不需要显式 detach，也不会拖住 JVM 退出。
    /// 已经挂过的线程只是取回 `JNIEnv`，没有额外代价。
    ///
    /// Kotlin 那侧抛出来的 Java 异常（Kotlin 侧已经包了一层兜底，正常不该有）会留成
    /// 「挂起异常」：`PopLocalFrame` 在有挂起异常时是未定义行为，而且挂起异常会跟着
    /// 这条线程的下一次 JNI 调用继续报。所以这里出错就先 `exception_clear`，再退本地帧。
    fn with_env<T>(&self, f: impl FnOnce(&mut JNIEnv) -> JniResult<T>) -> Result<T, String> {
        let mut env = self
            .vm
            .attach_current_thread_as_daemon()
            .map_err(|e| format!("attach thread: {e}"))?;
        let out = env.with_local_frame(LOCAL_FRAME, |env| match f(env) {
            Ok(v) => Ok(v),
            Err(e) => {
                let _ = env.exception_clear();
                Err(e)
            }
        });
        out.map_err(|e| format!("jni call: {e}"))
    }

    /// 桌面尺寸：首帧尺寸与动态分辨率收尾时各报一次。
    pub fn size(&self, w: u16, h: u16) -> Result<(), String> {
        self.with_env(|env| {
            env.call_method(
                &self.obj,
                ON_SIZE.0,
                ON_SIZE.1,
                &[JValue::Int(jint::from(w)), JValue::Int(jint::from(h))],
            )
            .map(|_| ())
        })
        .map_err(|e| format!("onSize: {e}"))
    }

    /// 一个脏矩形：`bgra` 是 `w×h` 的连续 BGRA 字节，`(x,y,w,h)` 是它在远端桌面里的位置。
    ///
    /// `scale` 是当前等比缩放倍率，Kotlin 侧用来挑过滤方式。
    pub fn frame(
        &self,
        bgra: &[u8],
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        scale: f32,
    ) -> Result<(), String> {
        let n = bgra.len().min(jsize::MAX as usize) as jsize;
        let src = &bgra[..n as usize];
        self.with_env(|env| {
            let arr = env.new_byte_array(n)?;
            env.set_byte_array_region(&arr, 0, cast_slice(src))?;
            env.call_method(
                &self.obj,
                ON_FRAME.0,
                ON_FRAME.1,
                &[
                    JValue::Object(arr.as_ref()),
                    JValue::Int(x),
                    JValue::Int(y),
                    JValue::Int(w),
                    JValue::Int(h),
                    JValue::Float(scale),
                ],
            )
            .map(|_| ())
        })
        .map_err(|e| format!("onFrame: {e}"))
    }

    /// 一行状态文本（TLS 事实、帧率、字节数、会话结束原因都走这里）。
    pub fn status(&self, text: &str) -> Result<(), String> {
        self.string(ON_STATUS.0, ON_STATUS.1, text)
            .map_err(|e| format!("onStatus: {e}"))
    }

    /// 一行错误文本。
    pub fn error(&self, text: &str) -> Result<(), String> {
        self.string(ON_ERROR.0, ON_ERROR.1, text)
            .map_err(|e| format!("onError: {e}"))
    }

    /// 发一个 `(String)V` 方法。
    fn string(&self, name: &str, sig: &str, text: &str) -> Result<(), String> {
        self.with_env(|env| {
            let arg = env.new_string(text)?;
            env.call_method(&self.obj, name, sig, &[JValue::Object(arg.as_ref())])
                .map(|_| ())
        })
    }
}

/// `&[u8]` → `&[i8]`：JNI 的 byte 是有符号的，这里只为对齐类型，字节本身不改。
fn cast_slice(src: &[u8]) -> &[i8] {
    // SAFETY: i8 与 u8 布局相同、对齐相同；长度不变，生命周期随入参。
    unsafe { std::slice::from_raw_parts(src.as_ptr().cast::<i8>(), src.len()) }
}
