package dev.rusttsc.android

// 与 librusttsc_android.so 的 JNI 入口一一对应。
// Rust 侧函数名：Java_dev_rusttsc_android_Native_<方法名>（见 rusttsc-android/src/lib.rs）。
//
// 返回 String 的入口成功时回 null、失败时回错误正文；返回 Boolean 的入口表示
// 「这条输入/这个操作有没有被受理」。
//
// 注意：[object] 的 `external fun` 是**实例方法**，JNI 第二个参数是 Native.INSTANCE 而不是类。
// Rust 侧统一按实例收；要拿类必须 `getObjectClass`，不能再直接把第二个参数当 jclass 用。
//
// 混淆：JNI 按「类名 + 方法名 + 签名」查符号，`Native` 的 external fun 名与
// `SessionCfg` 的 getter 名（`getHost` 这种）都必须原样保留，否则 native 侧会
// UnsatisfiedLinkError / NoSuchMethodError。这里不引 AndroidX，没有 @Keep 可用；
// 现在 `isMinifyEnabled = false`，所以不用额外规则。哪天真开 minify，必须补
// `-keep class dev.rusttsc.android.Native { *; }` 与
// `-keep class dev.rusttsc.android.Native$SessionCfg { *; }`。
object Native {
    // 装载结果：失败时整个 object 的 external 方法都会抛 UnsatisfiedLinkError，
    // 所以先记下失败原因，让自检按钮能把「.so 没装好」显示出来，而不是崩在第一次调用上。
    private var loadFailure: String? = null

    init {
        try {
            System.loadLibrary("rusttsc_android")
        } catch (e: Throwable) {
            loadFailure = e.toString()
        }
    }

    /// 库装载失败的原因；null 表示装载成功。
    val loadError: String? get() = loadFailure

    /// 库是否可用。
    val loaded: Boolean get() = loadFailure == null

    // 指针动作编号，与 lib.rs 的 Java_..._pointer 一致。
    const val ACT_MOVE = 0
    const val ACT_DOWN = 1
    const val ACT_UP = 2
    const val ACT_WHEEL_V = 3
    const val ACT_WHEEL_H = 4

    // 鼠标键掩码，与 MotionEvent.BUTTON_* 一致（左 1 / 右 2 / 中 4）。
    const val BTN_LEFT = 1
    const val BTN_RIGHT = 2
    const val BTN_MIDDLE = 4

    /// 连接参数。字段名与 Rust 侧按名字反射读取的一致。
    class SessionCfg(
        val host: String,
        val port: Int,
        val user: String,
        val password: String,
        val domain: String,
        val cert: String,
        val width: Int,
        val height: Int,
    )

    /// 会话出口。实现在 [RdpClient] 里；native 的网络线程直接调这些方法。
    interface Callbacks {
        /// 远端桌面尺寸（首帧与动态分辨率收尾时各来一次）。
        fun onSize(w: Int, h: Int)

        /// 一个脏矩形的 BGRA8 像素：`bgra` 是 `w×h` 的连续字节，(x,y) 是它在桌面里的位置。
        /// `scale` 是当前等比缩放倍率，只用于显示决策。
        fun onFrame(bgra: ByteArray, x: Int, y: Int, w: Int, h: Int, scale: Float)

        /// 一行状态文本（`state=...` 开头）。
        fun onStatus(text: String)

        /// 一行错误文本。
        fun onError(text: String)
    }

    /// 库版本串，用来确认 .so 装载成功。
    external fun version(): String

    /// 把 [SessionCfg] 的字段读回来拼成一行（口令只回长度），用来验证
    /// 「Rust 读 Kotlin 对象字段」这条路——[start] 取参走的是同一条路。
    external fun describe(cfg: SessionCfg): String

    /// 起会话：成功返回 null，失败返回错误串。立刻返回，连接在后台线程上做。
    external fun start(cfg: SessionCfg, cb: Callbacks): String?

    /// 停会话；返回是否真的停掉了。
    external fun stop(): Boolean

    /// 会话是否在跑。
    external fun alive(): Boolean

    /// 把日志文件的绝对路径交给 native：Rust 侧的 panic hook 直接往这个文件写。
    ///
    /// Rust 自己拿不到 filesDir，所以路径由 Kotlin 报过去（CrashLog.init 里调一次）。
    /// 旧 .so 没有这个符号时抛 UnsatisfiedLinkError，调用方自己兜底；返回是否受理。
    external fun setLogFile(path: String): Boolean

    /// 报当前等比缩放倍率（状态显示用）。
    external fun setScale(scale: Float)

    /// 动态分辨率请求：把手机当前可用尺寸报给服务端。
    external fun resize(width: Int, height: Int, dpi: Int): Boolean

    /// 指针事件；返回有没有被受理。
    external fun pointer(x: Int, y: Int, action: Int, mask: Int, units: Int): Boolean

    /// 键盘事件，`vk` 是 Android 虚拟键码（即 Windows VK）。
    external fun key(vk: Int, scan: Int, down: Boolean, extended: Boolean): Boolean

    /// 有字符的按键（映射不出 VK 时用）。
    external fun text(ch: Int, down: Boolean): Boolean
}
