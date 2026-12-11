package dev.rusttsc.android

// 与 librusttsc_android.so 的 JNI 入口一一对应。
// Rust 侧函数名：Java_dev_rusttsc_android_Native_<方法名>（见 rusttsc-android/src/lib.rs）。
object Native {
    init {
        System.loadLibrary("rusttsc_android")
    }

    /// 库版本串，用来确认 .so 装载成功。
    external fun version(): String

    /// 连接计划文本，等价于命令行 `rusttsc --dump-plan <host>`。
    external fun dumpPlan(host: String): String
}
