# Android 打包

作者：DFFurina

做法：Rust 侧编成 `librusttsc_android.so`（`rusttsc-android` crate，`crate-type = ["cdylib"]`），
Kotlin 侧一个 Activity 通过 JNI 调它，Gradle 把四个 ABI 的 `.so` 一起打进 APK。
**这一版接了真实的客户端会话**：连 Windows 服务端、收解码后的远端画面、把触摸与按键回传。

```
packaging/android/
  rusttsc-android/                独立 workspace 的 Rust crate（cdylib）
    Cargo.toml                    依赖 rusttsc-net + rusttsc-common + rusttsc-core + jni
    src/lib.rs                    JNI 入口（Java_..._ 函数）
    src/session.rs                会话：连接、FrameTap、输入编码、指标
    src/probe.rs                  连接前的纯 TCP 可达性探测（分开「网络不通」与「RDP 失败」）
    src/callback.rs               JNI 回调通道（帧/尺寸/状态/错误）
    src/pointer.rs                指针与键盘事件编码
  app/                            Gradle 模块
    build.gradle.kts              abiFilters 四个 ABI，jniLibs 目录
    src/main/AndroidManifest.xml
    src/main/java/dev/rusttsc/android/
      Native.kt                   external 声明、常量、会话配置类、装载状态
      RdpClient.kt                会话回调实现 + 输入回传（全部包兜底捕获）
      KeyMap.kt                   Android 键码 → Windows VK 的映射表
      ImeSink.kt                  收输入法字符的隐式输入框
      FrameView.kt                SurfaceView + 远端帧缓冲、等比视口、黑屏分型计数（FrameStats）
      CrashLog.kt                 崩溃与运行日志落盘、上次运行的日志回显、Log 面板的文本快照
      Prefs.kt                    连接表单持久化（不存口令）
      MainActivity.kt             连接表单、画面切换、连接占位、底栏计数与 Log 面板、本机自检、键盘分发
    src/main/res/                 字符串与矢量图标
  settings.gradle.kts / build.gradle.kts / gradle.properties
  build-so.sh                     用 cargo-ndk 编四个 ABI 并落到 jniLibs
```

## 为什么 `rusttsc-android` 不在仓库根 workspace 里

根 `Cargo.toml` 的 `members` 清单归其它任务维护，打包不该去动它。
所以这个 crate 的 `Cargo.toml` 里带一个空的 `[workspace]` 表，让它自己当 workspace 根，
再用 path 依赖引用根仓库里的 `rusttsc-net` / `rusttsc-common` / `rusttsc-core`。两边互不干扰。

## 渲染方案：(b) JNI 回传 + Kotlin 侧 `Bitmap`

两条路都评估过：

- **(a) `ANativeWindow`**：`Surface` 经 JNI 交给 NDK，`ANativeWindow_lock/post` 直接推像素。
  省掉一次跨 JNI 拷贝，理论上更快。**没选它的原因**：
  1. 要引 `ndk` / `ndk-sys`。它们的版本号没有与仓库现有 ironrdp 那一代锁在一起，
     而这个 crate 是独立 workspace、`Cargo.lock` 也需要重解一次；本机没有 NDK，
     **改完没法验证能不能编过**，风险太大。
  2. `Surface` 的生命周期、`ANativeWindow_fromSurface` 的引用计数、`lock` 失败要
     `ANativeWindow_unlockAndPost` 兜底，这些都得在设备上真机调，而本机连 `.so` 都出不来。
  3. 作者明确要求「不要为了 (a) 引入一大堆依赖」。
- **(b) JNI 回传 + `Bitmap`**（本版采用）：Rust 把每个脏矩形整理成连续 BGRA8 字节，
  经 JNI 交给 Kotlin，Kotlin 用 `Bitmap` + `Canvas` 画。每帧多一次跨 JNI 拷贝，
  但**安全、可读、且细节都能在本机验证**（事件编码、脏矩形切片、缓冲换页都有单测）。

代价与优化：跨 JNI 只传**脏矩形**，不是整屏；像素在 Rust 侧先整理成
`Bitmap.Config.ARGB_8888` 的内存布局，Kotlin 不用再判格式；小画布（`ensureTile`）按
「尺寸与当前矩形完全相同」复用，避免每帧分配。渲染线程按帧序号唤醒，**画面没变化时不重画**
（静止时整条渲染线程都在睡）；surface 重建（切后台回来、转屏）时由
`FrameStore.requestRepaint()` 让它重画一次，不然它会一直等一帧永远不来的新帧。

**`FrameStore` 是单缓冲，不是双缓冲**。原来是「每个脏矩形画完就换页」，而服务端一屏会拆成
多个脏矩形分别回调 —— 按矩形翻页会让同一屏的矩形交替落进两块 `Bitmap`，两块都不完整，
渲染线程画哪块都是大面积黑，这正是「连上后黑屏」。要按帧翻页得先有帧边界信号，而 tap
只按矩形回调（帧边界在 `rusttsc-net` 里，不属于本目录），所以改成单缓冲：`blit` 写、
`drawTo(canvas, rect, paint)` 读，两者都在同一把锁下操作这一块 `Bitmap`。锁只在
「拷贝像素」与「drawBitmap」这两小步里持有，`lockCanvas` 在锁外先拿（它会阻塞）。
代价是渲染线程绘制时网络线程要等一小步，换来的是「画出来的永远是同一块、且是已经写进去的
全部内容」。`serial` 的语义不变：递增 = 「有新内容了」，`awaitNextFrame` /
`requestRepaint` 仍按它工作；`front()` 已删除，需要判空用 `hasFrame`。

## 数据流

```
session 读循环（rusttsc-net）
   └─ FrameTap::on_frame(image, rect)        ← crates/rusttsc-net/src/session.rs 的接缝
        ├─ 拷进连续 BGRA8 缓冲（逐像素拆 R/G/B，兼容 RGBA / 大端）
        └─ 经 JNI 调 Kotlin onFrame(bgra, x, y, w, h, scale)
             └─ FrameStore.blit：画进那一块 Bitmap → 递增帧序号 → 唤醒渲染线程
                  └─ FrameView.renderLoop：lockCanvas → 等比居中 drawTo 到 Surface
输入：
   MotionEvent / KeyEvent
     └─ RdpClient → Native.pointer / Native.key / Native.text
          └─ 标准库队列 → session 线程编成 FastPathInputEvent → SessionHandle.input
尺寸：
   FrameView.surfaceChanged / MainActivity.onConfigurationChanged
     └─ Native.resize(w, h, dpi) → 标准库队列 → DisplayReq → DisplayControl 通道
```

## JNI 接口

| Kotlin（`dev.rusttsc.android.Native`） | Rust 符号 |
| --- | --- |
| `version(): String` | `Java_dev_rusttsc_android_Native_version` |
| `describe(cfg: SessionCfg): String` | `Java_dev_rusttsc_android_Native_describe` |
| `start(cfg: SessionCfg, cb: Callbacks): String?` | `Java_dev_rusttsc_android_Native_start` |
| `stop(): Boolean` | `Java_dev_rusttsc_android_Native_stop` |
| `alive(): Boolean` | `Java_dev_rusttsc_android_Native_alive` |
| `setLogFile(path: String): Boolean` | `Java_dev_rusttsc_android_Native_setLogFile` |
| `setScale(scale: Float)` | `Java_dev_rusttsc_android_Native_setScale` |
| `resize(w, h, dpi): Boolean` | `Java_dev_rusttsc_android_Native_resize` |
| `pointer(x, y, action, mask, units): Boolean` | `Java_dev_rusttsc_android_Native_pointer` |
| `key(vk, scan, down, extended): Boolean` | `Java_dev_rusttsc_android_Native_key` |
| `text(ch, down): Boolean` | `Java_dev_rusttsc_android_Native_text` |

约定：返回 `String` 的入口成功时回 `null`、失败时回错误正文；返回 `Boolean` 的入口
表示「这条输入/这个操作有没有被受理」。`start` 是**非阻塞**的：连、跑会话都在后台线程上，
进度与结果全靠回调。

### 每个入口的返回值语义（panic 回退值单列）

`guarded()` 在 panic 时回 `fallback`，而 `fallback` 就是这次调用的结论，所以它必须按「失败」
选。**回 `null` 会把「什么都没发生」报成成功**：`start` 曾经就是这样，Kotlin 以为会话起来了，
用户那边表现是「点 Connect 后没反应／一直黑」。

| 入口 | 成功返回值 | 失败返回值 | panic 回退值 | 安全 |
| --- | --- | --- | --- | --- |
| `version` | 版本串 | 错误串 | `native panic in version` | 是（不回 null） |
| `describe` | 一行字段 | 错误串 | `native panic in describe` | 是（不回 null） |
| `start` | `null` | 错误串 | `native panic in start, the session was not started` | 是（不回 null） |
| `stop` | `true` | `false` | `false` | 是 |
| `alive` | `true` | `false` | `false` | 是（panic 时报「没有会话」，只会少报不会多报） |
| `setLogFile` | `true` | `false` | `false` | 是 |
| `resize` | `true` | `false` | `false` | 是 |
| `pointer` | `true` | `false` | `false` | 是 |
| `key` | `true` | `false` | `false` | 是 |
| `text` | `true` | `false` | `false` | 是 |
| `setScale` | —（void） | — | —（只记日志） | 是（只影响状态显示） |

建字符串本身失败时（`new_string` 出错）：`start` / `describe` / `version` 先退回入口开头
预建好的那条错误串，连它都建不出来就 `throw_new(RuntimeException)` —— 三条路都是失败，
绝不回 null。Kotlin 侧对 `start` 的调用包在 try 里，异常显示成 `start failed: start threw: ...`。

**`Native` 是 Kotlin `object`，它的 `external fun` 全是实例方法**：JNI 第二个参数是
`Native.INSTANCE`（`jobject`），不是类。Rust 侧统一收 `JObject`；要拿类必须
`getObjectClass`。曾经因为把实例当类传给 `new_object` 而 SIGSEGV（点 Connect 就闪退），
**改这类代码时别把这个前提弄丢**。

**配置对象由 Kotlin 自己 `new`**：`SessionCfg` 是普通 Kotlin 类，`MainActivity` 直接
`Native.SessionCfg(host, port, ...)` 建出来，Rust 只在 `start`/`describe` 里把字段**读回来**。
不再有「Rust 侧 `new_object` 造 Kotlin 对象」这一段：`getObjectClass` 拿到的是 `Native`
自己的类，拿它去找 `SessionCfg` 的构造必然 `NoSuchMethodError`（实测报错就是
`Ldev/rusttsc/android/Native;.<init>(...)` —— 它去 Native 上找 SessionCfg 的构造函数）。

读字段用的是 JVM 上的 getter 名（`getHost` / `getPort` / ...），**不是** Kotlin 属性名：
`val host` 编出来的方法是 `getHost()`，JNI 里没有叫 `host` 的方法。
`describe` 就是这条读法的自检出口（口令只回长度，不回原文）。

回调（Kotlin 实现 `Native.Callbacks`，本版是 `RdpClient`）：

| 回调 | 含义 |
| --- | --- |
| `onSize(w, h)` | 远端桌面尺寸（首帧、动态分辨率收尾） |
| `onFrame(bgra, x, y, w, h, scale)` | 一个脏矩形的 BGRA8 像素 |
| `onStatus(text)` | `state=connecting / state=connected / state=live / state=closed / state=failed` 一行文本 |
| `onError(text)` | 失败原因一行文本 |

`action`：0 移动 / 1 按下 / 2 抬起 / 3 垂直滚轮 / 4 水平滚轮；`mask` 是
`MotionEvent.BUTTON_*` 的值（左 1 / 右 2 / 中 4）；滚轮 `units` 以 120 为一格。

`cert` 取 `strict` / `tofu` / `insecure`：`tofu` 是首次连接记住指纹，
`insecure` 跳过校验（表单里的 allow self-signed 勾上时用）。

## 崩溃防护

release profile 现在是 `panic = "unwind"`（原来是 `abort`）：abort 让 Rust 的任何 panic
直接带走整个 App，没有 Java 异常、没有堆栈，用户看到的就是「闪退到初始界面」。
两侧都按「崩不了」的要求重写过：

- **Rust 侧**：非测试代码里没有 `unwrap()` / `expect()` / `panic!`；
  所有切片下标都先夹到缓冲内，`u32 * 4` 这类乘法一律用 `usize` 的
  `checked_mul`/`checked_add`（32 位 ABI 上 `x*4` 会回绕成能通过边界检查的值，
  写出错位花屏）；尺寸乘法超 `usize` 就拒绝建缓冲。
- **Rust panic 不穿 FFI**：每个 JNI 入口都包在 `guarded()` 里（`catch_unwind`），
  panic 变成返回值 —— 回 `String` 的入口回错误正文、回 `boolean` 的入口回 false、
  `void` 入口只记日志；会话线程顶层也包了一层，panic 时状态行写
  `state=failed reason=native panic in session thread (see the run log)` 并优雅结束。
  `&mut JNIEnv` 之类不满足 `UnwindSafe`，用 `AssertUnwindSafe` 包住（理由写在 `guarded`
  的文档注释里：这次调用整体作废、`JNIEnv` 只是线程局部句柄、捕获的值都会正常 drop）。
- **Rust panic hook**：`std::panic::set_hook` 把 `file:line:column` 与 message 先写进
  `CrashLog` 那个日志文件，再经回调送到状态行，最后照调原 hook（保留 logcat 行为）。
- **Rust 体积代价**：`panic = "unwind"` 要带展开表，包会大几百 KB。正确性优先；如果哪天
  必须缩小体积，先看 `docs/KNOWN-ISSUES.md` 有没有记这条取舍。
- **Kotlin 侧**：`RdpClient` 的每个回调、每条 native 调用都在 `guard()` 里，
  异常只写状态行（并落盘）。回调是 native 经 JNI 调进来的，**内联地抛出去会被 ART 记成
  「异常穿过 JNI 边界」，release 下直接 abort**。
- **Kotlin 渲染线程**：`lockCanvas` / `unlockCanvasAndPost` / `drawBitmap` 全在 try 里；
  surface 已销毁还去锁 canvas 会抛异常，那条异常在渲染线程上是未捕获 → 直接崩，
  所以锁不到就退出这一轮/整条循环。
- **Kotlin 缓冲**：`bw*bh*4` 用 Long 算并按 `bgra.size` 校验，尺寸超 4096×4096 直接拒；
  `Bitmap.createBitmap` 失败只丢这一帧。
- **未捕获异常**：`CrashLog` 装了 `Thread.setDefaultUncaughtExceptionHandler`，
  写异常类型、message 与**完整堆栈**，然后把原 handler 也调一遍（不吞系统原有行为）。

## 看得见的诊断：Log 按钮 / TCP 探测 / 连接占位 / 计数行

用户只有一台手机：没有 adb、没有电脑。「黑屏」两个字说明不了任何事，所以现场必须**在屏幕上**
能看见、能手选复制、能直接截屏发回来。

### 1. 底部 `Log` 按钮（展开/收起）

底栏（屏幕**左下角**）从上到下是：计数行、最新状态行、`Log` 按钮。点一下把整块日志摊满屏幕，
再点一下收起。面板文本是 `ScrollView` + `setTextIsSelectable(true)`：可滚动、可长按选中复制。

面板内容（`MainActivity.logPanelText()`）：

```
=== RustTSC log ===
stats: frames=... sizes=... blits=... draw=... skip=... fail=... lockFail=... surface=+N/-M
this run log: /data/user/0/dev.rusttsc.android/files/crash-log.txt
prev run log: /data/user/0/dev.rusttsc.android/files/crash-log.prev.txt (empty 或空着)
memory ring: N lines (fallback when the file cannot be read)
=== this run (oldest first) ===
<本次运行的日志，最多 20000 字符，读落盘的那份>
=== previous run ===
<上一次运行的日志，仅当它是异常结束时才有>
```

- **路径写在最上面**：用户要 `adb pull` 或口述给我时，直接照抄这一行。
- 本次运行优先读**落盘的那份**（最全，含 Rust panic hook 写的 `[native]` 行）；文件还没建起来
  或写不进去时才用内存环形缓冲（它只留最后 200 行，正常情况下内容都在文件里，重复贴一遍会把
  截图挤没）。`memory ring` 那一行就是告诉读的人「面板上的东西是不是从这里来的」。
- 上一次运行的日志**不会**因为红块显示过一次就丢：红块只显示一次，`snapshot()` 一直拿得到它。

### 2. 连接前的一次纯 TCP 探测（把「网络不通」和「RDP 失败」分开）

`session::worker` 在真正连之前先调 `probe::tcp(host, port, 5000ms)`：标准库 `connect_timeout`，
连上就立刻关掉，不发一个字节。结论写成两行，进日志文件（`[native]`）、状态行与底栏：

| 情况 | 日志/状态行原文 |
| --- | --- |
| 通 | `probe tcp 206.187.202.3:3390 -> reachable in 12ms` |
| 超时 | `probe tcp 206.187.202.3:3390 -> unreachable: timeout after 5000ms` |
| 拒连 | `probe tcp HOST:PORT -> unreachable: connection refused after 3ms` |
| 域名 | `probe tcp HOST:PORT -> unreachable: dns: <resolve error> after 5ms` |

探测失败就**不再进 RDP**，直接返回错误串，状态行与错误行同时拿到：

```
FAILED at tcp 206.187.202.3:3390 after 5003ms: connect timed out
```

探测通过、RDP 层才失败时，阶段换成 `rdp`（TCP 已经通了，所以断在协议层）：

```
FAILED at rdp 206.187.202.3:3390 after 812ms: [credential/nla] credentials rejected
```

两类串都带 **host:port、阶段、耗时**，判据就是这句话本身：`FAILED at tcp` = 网络没通，
`FAILED at rdp` = 网络通了但 RDP 没谈成。失败同时落盘一行（`native_log`）、走 `onError`
与 `state=failed`（Kotlin 侧也各记一行），不只弹 toast。

代价与边界：探测会在服务端多留下一次「连上就关」的连接（服务端日志里会看到一条立刻断开的
记录），换来的是「网络不通」与「RDP 失败」分得开；超时 5 秒是**总预算**，主机名解析出多个
地址时不会每个地址各等满一次。探测只做 `connect`，不发任何字节，也不碰证书/NLA。

### 3. 连接期间画面区显示占位，收到第一帧才切真实画面

`connect()` 里已不再直接露出 SurfaceView：切画面之前先给占位层（一个盖在 `FrameView` 上的
`TextView`）写入

```
connecting 206.187.202.3:3390 ...
waiting for the first frame
```

第一帧真的到过（`RdpClient.onFrame` 的第一次，延 250ms 让渲染线程把这一帧画上 surface）才把
占位收起来，露出真实像素。收不到时不会一直黑：

- 30 秒内没有第一帧 → 占位换成
  `no frame within 30s: HOST:PORT accepted but nothing painted - open Log`；
- `state=failed` / `onError` → 占位换成 `FAILED: <失败原文>`；
- 会话结束且一帧都没来过 → 占位换成 `closed: <原因>`（用户看到的就是这句 `client closed`）。

收到过帧以后占位不再遮画面（失败信息改为只出现在底栏状态行里）。`SurfaceView` 的 surface 在
窗口层**下面**，所以叠在它上面的普通 View 一直可见。

### 4. 底栏计数行（截图就能分类黑屏）

底栏第一行是 `FrameStats.brief()`，每秒刷新一次，连截屏都能带着数字一起拍进去：

```
frames=120 sizes=1 blits=118 draw=118 skip=0 fail=0 lockFail=0 surface=+2/-1
```

`skip` = 矩形被跳过（`blitSkip`），`fail` = `blitFail + drawFail + sizeFail`（任何一步抛异常），
`surface=+a/-b` = created / destroyed。与下面那张分型表配合：`frames=0`、`blits=0`、
`draw=0`、`lockFail>0` 各自指向一类故障。

## 崩溃与黑屏诊断（本机复现不了时的唯一办法）

用户真机上出现过「连上 → 黑屏 → 闪退 → 表单数据变回默认值」：表单重置说明进程死了、
Activity 被重建。本机没有真机与模拟器，复现不了，所以让 App 自己留下现场。

**落盘位置**：`context.filesDir`（应用私有目录，不是 `/data/local/tmp`）：

| 文件 | 内容 |
| --- | --- |
| `crash-log.txt` | 本次运行的日志（每次启动新开一份；超过 256 KB 就用最近 200 行重写自己） |
| `crash-log.prev.txt` | 上一次运行的日志（启动时归档过来） |
| `run.marker` | 本次运行的 pid 与开始时间；正常退出时删除 |

**判断上次是不是异常结束**：启动时 `run.marker` 还在 = 上次没走到 `onDestroy(isFinishing)`
（native abort、Java 崩溃、被系统低内存杀掉都算）。这时把上一次的日志读出来（留最后 6000 字符）
显示在表单顶部的红色状态块里，并在状态行写 `send <日志路径>`；显示过一次就清状态，
不重复显示（本次运行的标记留着，本次崩了下次照样能发现）。

**flush 策略**：每写一行就 `write()` + `flush()`。进程被 native abort 时没有收尾机会，
只靠内存缓冲会丢掉最后几行 —— 那几行正好是崩溃原因。`flush` 把数据推进内核页缓存，
进程随后死掉数据仍在（`fsync` 只在断电场景有区别，不做）。

**记什么**：`onCreate` / `onStart` / `onPause` / `onDestroy` / `onConfigurationChanged`；
每次 `onStatus`（同一状态只记一次，心跳不刷盘）与 `onError`；`connect` 的 host/port/user/
domain/证书策略/请求尺寸（**口令不进日志**）；`surfaceCreated` / `surfaceChanged(w,h)` /
`surfaceDestroyed`；渲染线程起停；native 侧的连上、会话结束与 `onSize`。

**黑屏分型计数**（`FrameStats`，每 3 秒落一行，关键生命周期各落一行）：

| 计数特征 | 对应的故障 |
| --- | --- |
| `frames=0 sizes=0` | 一帧都没收到：会话或协议层 |
| `frames>0` 且 `blitSkip>0 sizeFail=0` | 帧到了但矩形被跳过：坐标越界、长度对不上 |
| `frames>0 sizeFail>0` | 桌面尺寸没建出来（太大或分配失败），矩形全进不去 |
| `blits>0 draws=0 threads=0` | 渲染线程没起来 |
| `blits>0 draws=0 lockFail>0` | surface 锁不到（生命周期问题） |
| `draws>0 emptyFit>0` | `fit()` 算出空矩形：视口或 surface 尺寸 |
| `draws>0 noFrame>0` | 画的时候手上没内容（surface 重建后没重画） |

同一行还带一句 `hint=`，按上面的顺序给出最可能的原因。`blitFail` 单列一个计数：
`copyPixelsFromBuffer` / `drawBitmap` 抛异常不再静默丢块（曾经因为那个宽 catch 吃掉
「缓冲不够」而大面积黑屏，只能靠读代码发现）。

**下次真机出问题，用户只需要点两下、截一张屏**（不需要电脑、不需要 adb）：

1. 点屏幕**左下角**那个 `Log` 按钮（底栏最下面那个，蓝底白字的长条按键），日志就摊满屏幕；
2. 再把这张屏**截图**发我 —— 面板顶部就是日志文件的绝对路径，正文里有本次运行与上一次运行
   的完整日志（含 `[native]` 的 `probe tcp ...` / `FAILED at tcp|rdp ...`）。

如果还能操作，另外两处也在同一张截图里：屏幕左下角底栏的第二行是最新状态行（失败时就是那句
`FAILED at ...`），第一行是计数行 `frames=... blits=... draw=... skip=... fail=...`。
非要用 adb 的话：`adb shell run-as dev.rusttsc.android cat files/crash-log.txt`
（路径同 `Log` 面板第一行）。日志里 `[status]`、`[stats]`、`[native]`、`[surface]`、
`[render]`、`[guard]`、`[ui]` 这几类标签就是定位用的：先看最后一行是谁写的，再看 `hint=`。

## 功能

### 本机自检（不连服务端）

表单里「Self check (no server)」按钮调 `version()` → Kotlin 自己建一个假 `SessionCfg`
（host `127.0.0.1`、口令 `secret`）→ `describe(cfg)` 把字段读回来 → `alive()` → `stop()`
→ `resize()`，结果全部写进状态行：

```
=== self check ===
model=... api=34 abi=arm64-v8a
library=loaded (librusttsc_android.so)
version=RustTSC android 0.1.0
describe=host=127.0.0.1 port=3389 user=u domain=DOM pass=6chars cert=tofu size=1080x1920
describe.empty=host= port=1 user= domain= pass=0chars cert=strict size=0x0
alive=false
stop=false
resize=ok 1080x1920 accepted=false
result=ok: library, JNI signatures and object plumbing all answer
```

`describe=` 这一行就是 `start()` 取参路径的自检：它能把字段读回来，说明「Rust 读 Kotlin
对象字段」是通的（getter 名、签名、字段类型都对）。读出空字段或 0 就是这条路断了。

任何一步抛异常都会写 `THREW ...`，`.so` 没装好会写 `library=FAILED` 与 `loadError=`。
用户点一下就能判断「是 .so 的问题、JNI 签名的问题，还是网络的问题」。

### 键盘与输入法（IME）

`KeyEvent.keyCode` 不是 Windows VK（字母在 Android 是小写 0x61..0x7a，
符号键编号完全不同），所以加了 `KeyMap`：字母/数字/符号/控制键/F1-F12/小键盘/方向键
一张表换成 Windows VK，扩展键（E0）单独标出。表里没有的键退回 `getUnicodeChar`
→ `Native.text`（Unicode 键盘事件）。

中文等输入法字符走隐式输入框 `ImeSink`：它 1×1、透明、只当 IME 的落点，
文本变化时把差异转给远端（新增的字符发 Unicode 事件，删掉的字符数发 `VK_BACK`
的按下+抬起），然后清空自己，屏幕上不留打字痕迹。连上后底部 `Keys` 按钮开关软键盘。

### 旋转 / 尺寸变化

`AndroidManifest.xml` 的 `configChanges` 里补了 `screenLayout|smallestScreenSize`，
并显式 `resizeableActivity="true"`：转屏与分屏都**不重建 Activity**，
会话、帧缓冲、渲染线程都留在原地；`FrameView.surfaceCreated` 会重建渲染线程，
旧的缓冲仍在，所以转屏后画面自己回来，不用重新 Connect。

### 切后台再回来 / 重画

`onStart` **不停会话**：会话还连着就保持连着，要求一次重画
（`FrameStore.requestRepaint()`）并重新报一次可用尺寸，状态行写 `resumed: ...`；
会话已经断了才回到表单。`onPause` 仍然 `releaseAll()` 放掉按键。

重画机制：`FrameStore.requestRepaint()` 把帧序号 `serial` 递增并唤醒渲染线程，
`renderLoop` 即便没有新帧也会重画一次当前 `front()`；`surfaceCreated` / `surfaceChanged`
都调它。**帧缓冲不动**：`Bitmap` 跟 `Surface` 无关，切后台清了就没东西可重画，
只有真断开时才 `clear()`。

背景：surface 重建后上面是空的，而服务端在桌面静止时**不发新帧**（省流优化的正常行为），
渲染线程只等帧序号变化就永远等不到 —— 表现就是「切回来一直黑」。另一条同源的路是
`surfaceDestroyed` 与 `surfaceCreated` 挨着发生时，旧线程刚退出、新线程又因为旧线程
`isAlive` 直接返回；所以 `renderLoop` 的退出只看 `thread === self`（不看 `running`），
`surfaceCreated` 在提前返回前也会把 `running` 置回 true。

### 动态分辨率（双向）

- 服务端改尺寸：`onSize` → 重建帧缓冲（原有行为）；客户端改尺寸：`FrameView.surfaceChanged` / `onConfigurationChanged` →
  `Native.resize(w, h, dpi)` → `DisplayReq` → 会话循环发
  `DISPLAYCONTROL_MONITOR_LAYOUT_PDU`；连接建立后还会把表单里请求的尺寸先报一次。
  DisplayControl 通道没协商出来时请求会被会话循环丢掉并记日志，不会报错。

### 表单持久化

`Prefs` 用 `SharedPreferences`（`rusttsc-form`）存 `host` / `port` / `user` / `domain` /
`insecure`（证书策略就是这一个勾），`onCreate` 回填，`connect()` 与 `onPause` 各存一次。
**不存口令**：`SharedPreferences` 是应用私有目录里的明文 XML，root 过的设备与 `adb backup`
都读得到，仓库约定也是「凭据落地默认关闭」，口令每次手输。
host 为空时不覆盖已存的值（用户只是切了个后台、表单还没填，不该把上次的冲掉）。

## 构建

```bash
cargo install cargo-ndk --locked
rustup target add aarch64-linux-android armv7-linux-androideabi i686-linux-android x86_64-linux-android
export ANDROID_NDK_HOME=$HOME/Android/Sdk/ndk/26.1.10909125

bash packaging/android/build-so.sh                 # 四个 ABI，可直接传 --abis arm64-v8a
cd packaging/android && gradle :app:assembleDebug  # 出 APK（需要 JDK 17 与 Gradle 8.9）
```

ABI 与 target 的对应：

| ABI | rust target |
| --- | --- |
| `arm64-v8a` | `aarch64-linux-android` |
| `armeabi-v7a` | `armv7-linux-androideabi` |
| `x86` | `i686-linux-android` |
| `x86_64` | `x86_64-linux-android` |

`--platform 24`（Android 7.0）与 `minSdk = 24` 对齐。发布签名从环境变量读
（`RUSTTSC_KEYSTORE` / `RUSTTSC_KEYSTORE_PASSWORD` / `RUSTTSC_KEY_ALIAS` / `RUSTTSC_KEY_PASSWORD`），
四个都没配时退回 debug 签名，CI 不会因为缺密钥而红。

## 已知不足

- **RDP 的 Unicode 键盘事件发不出增补平面字符**：协议里是 16 位码元，emoji 这类
  代理对字符打不出来（普通中文、日文、韩文都在 BMP 里，不受影响）。
- **Unicode 键盘事件能不能落到远端输入法，得真机确认**：客户端没有发键盘布局
  （`TS_KEYBOARD_LAYOUT`）与 CapsLock 状态同步，服务端收到的只有 VK_UNICODE 事件。
  如果远端收到的是乱码或什么都不出，问题在服务端侧的键盘布局处理，不在这一层。
- **指针离开画面不释放按键**：`SurfaceView` 收不到 pointer-exit。现在
  `ACTION_CANCEL` 与 `onPause` 都会把键全放掉（`RdpClient.releaseAll`），
  常见情况下够用。
- **`tofu` 指纹库还是 `/data/local/tmp/`**：那是开发用的位置。主机名里的分隔符已经
  换成下划线（不会写出目录之外），但发布版仍应改成应用私有目录；改法是给
  `Native.SessionCfg` 加一个目录字段（Kotlin 建对象时填，Rust 侧按 `getDir` 读回），
  本版没加（怕再动一次 JNI 签名）。
- **同一个 Activity 实例只能有一条会话**：重复 Connect 会停掉旧会话。切后台不再断会话，
  所以「切出去再切回来」不用重连了。
- **`panic = "unwind"` 的包体积代价**：展开表让 `.so` 大几百 KB（精确数字要等 CI 真编一次
  才知道，本机没有 NDK）。正确性优先，先记在这里。
- **`FrameStore.blit` 的 `payload shorter than the rect` 是不可达分支**：长度检查在
  `ensureTile` 之前，而 `tileBuf` 就是按 `need` 分配的，`clear()` 之后
  `remaining() == capacity() == need`，不存在「过了长度检查但缓冲不够」的组合。
  这条 `blitSkip` 日志在真机上永远看不到（详见下面「JVM 测试脚手架」一节）。
- **崩溃标记会有一次误报来源**：进程被系统低内存杀掉（LMK）也没走 `onDestroy`，
  下次启动同样会显示「上次异常结束」。那本来也不是正常退出，日志照样有用。
- **`CrashLog` 的 rotation 没在真机上跑过**：超过 256 KB 时用最近 200 行重写文件的逻辑
  只有编译检查，没有实跑（`android.jar` 的方法在桌面 JVM 上抛 `Stub!`，本机跑不了）。

## 本机验证到哪一步 —— JVM 测试脚手架：真的执行 `FrameStore`

黑屏问题连续几轮都只能靠读代码推理（本机没有真机与模拟器：这台机器本身是 VM，
嵌套虚拟化没开、WHPX/Hyper-V 全 Disabled），所以 `FrameView.kt` 里的帧存储逻辑
（`FrameStore` / `FrameStats`）加了这套**在普通 JVM 上真跑**的脚手架。
它不在 APK 里：代码放在 `tools/android-jvmtest/`，不参与 Gradle 构建。

### 它怎么做到「真执行」

`FrameView.kt` 依赖的 Android 面很窄：`Bitmap.createBitmap` / `copyPixelsFromBuffer` /
`Canvas(Bitmap).drawBitmap` / `ByteBuffer` / `Rect` / `Paint`，加 `SurfaceView` +
`SurfaceHolder` 的生命周期。这些用**最小桩**替掉就能在 JVM 上跑：

- **不是复制源码**：`packaging/android/app/src/main/java/dev/rusttsc/android/` 下的
  `FrameView.kt` / `Native.kt` / `CrashLog.kt` 是**原样**加进 `kotlinc` 的输入文件列表的。
  复制会漂移，测试就失去意义。
- **桩声明在 `android.*` 包里**（`package android.graphics` 这样），所以 `FrameView.kt` 里的
  `import android.graphics.*` 由桩满足，不需要 android.jar。
- **不放 android.jar**：一旦它进 classpath，真 android 类会盖过桩，桩就不生效了。
- `Bitmap` 的桩维护一块**真像素缓冲**（ARGB_8888 的 int 像素），所以
  `copyPixelsFromBuffer` / `drawBitmap` 之后能逐像素读回来断言。
- `copyPixelsFromBuffer` 的桩**实现了「缓冲装不下就抛」这条约束**（不足 `w*h*4` 字节抛
  `BufferOverflowException`），否则 `ensureTile` 那个 bug 根本测不出来。
- 断言不用 JUnit：`tests/Main.kt` 自己跑用例、自己打 `ok` / `FAIL`，退出码表达结果。

```
tools/android-jvmtest/
  stubs/android/graphics/   Bitmap.kt Canvas.kt Paint.kt Rect.kt Color.kt Rec.kt（调用记录）
  stubs/android/view/       SurfaceView.kt SurfaceHolder.kt（含 FakeSurfaceHolder）View.kt MotionEvent.kt
  stubs/android/content/    Context.kt
  stubs/android/os/         Core.kt（Process.myPid / SystemClock.elapsedRealtime）
  tests/                    Main.kt T.kt Fixtures.kt + 各用例
  run.ps1                   编译桩+源码+测试 → 运行 → 打印结果与退出码
```

### 怎么跑

```powershell
# 本机只有 Windows PowerShell 5.1（没有 pwsh 7）
powershell -NoProfile -File tools/android-jvmtest/run.ps1
powershell -NoProfile -File tools/android-jvmtest/run.ps1 -ShowWarnings -Keep
```

退出码：`0` = 全部用例通过，`1` = 有用例失败（失败断言原样打在输出里），`2` = 编译失败/环境不对。
脚本自己把 `JAVA_HOME` 钉到 JDK 17：本机 PATH 上第一个是 JDK 25，而 kotlinc 2.0.21 在
JDK 25 上直接崩（`com.intellij.util.lang.JavaVersion.parse("25.0.3")`）。要用别的 JDK 设 `JVMTEST_JDK`。

`run.ps1` 故意只用 ASCII：Windows PowerShell 5.1 把**不带 BOM** 的 `.ps1` 按本地 ANSI 码页读，
中文注释会被拆坏、然后报出假的出错行号和空变量。中文说明留在本 README 与 Kotlin 源码里。

工具链：`KOTLINC`（默认 `tools/scratch/toolchain/kotlinc-x/kotlinc/bin/kotlinc.bat`）、
`tools/scratch/toolchain/` 下找 `kotlin-stdlib.jar`。中间产物在
`tools/android-jvmtest/build/`（该目录自带 `.gitignore`），不写进源码树。

### 它能验证什么（当前全部通过，161 条断言）

| 用例 | 断言的是 | 关键计数 |
| --- | --- | --- |
| 桩自检 | BGRA→ARGB 映射、缓冲不足抛异常、`drawBitmap` 的矩形拷贝 | — |
| 跳过原因落日志 | 前 3 次 `blitSkip` 各写一行 `why=...`，第 4 次起节流不写、计数照加 | `blitSkip` |
| 多矩形同屏 | 两个相隔很远的脏矩形**都在同一块 Bitmap 上**（旧双缓冲会各拿一半） | `blits` |
| `ensureTile` 复用 | 大矩形之后的小矩形画得上；同尺寸复用 tile 不再新建 | `blits` / `blitFail` |
| serial 语义 | `blit` / `requestRepaint` 都递增；`serial != seen` 立刻返回；`ms=0` 不挂死 | — |
| 唤醒等待线程 | 起线程 `awaitNextFrame(seen, 10s)`，主线程 `requestRepaint` → 及时返回 | — |
| `clear()` | `hasFrame=false`、宽高归零、再 `blit` 安全跳过不抛 | `blitSkip` |
| 越界与长度 | 11 种坏矩形逐条各记一次 `blitSkip`、`blitFail=0`、不抛；贴边矩形画得上 | `blitSkip` |
| `FrameStats` | 每种跳过各自计数；`brief()` / `hint()` 可读；surface 生命周期计数 | 全部 |
| 渲染线程端到端 | 真起线程、真 `lockCanvas`、`fit()` 目标矩形正确、像素落到 surface、销毁后线程退出 | `threads` / `threadExits` |
| 视口与生命周期 | 等比居中的 `fit()`、`toDesktop` 夹取、`emptyFit` / `noFrame` / `lockFail` 各自计数 | 全部 |

**回归能力实测过**：把产品代码临时改回「按脏矩形翻转缓冲 + `ensureTile` 复用更大那块」的旧形态，
套件立刻变红（16 条断言失败：`copyPixelsFromBuffer` 抛异常被记成 `blitFail`、像素整块丢失、
surface 上是 0），改回来即全绿。

### 它验证不了什么（别把它当实跑证明）

- **真实 `Bitmap` / `Canvas` 行为**：像素布局与 `copyPixelsFromBuffer` 的约束是桩自己实现的，
  所以「缓冲不足」那条断言验证的是**调用的尺寸与长度是否自洽**，不是真机行为。真机上这里还
  牵着内存分配、`ALPHA_8` / 硬件位图、`copyPixelsFromBuffer` 的对齐要求。
- **硬件加速**：真机上 `Canvas.drawBitmap` 走 GPU 路径，桩是纯 CPU 拷像素。
- **`SurfaceView` 的 surface 生命周期**：桩的 surface 就是一块 Bitmap，「锁不到 canvas」
  「surface 重建」都是手工打标志位；真机的时序（销毁/重建与渲染线程的竞争）测不到。
- **线程调度**：桩下都是普通 JVM 线程。真机上渲染线程优先级、主线程被 `join` 卡住的观感、
  切后台被系统冻结这些都不在内。
- **`CrashLog` 的落盘细节**：只跑了 `init` 与 `log`（用来读 skip 原因），轮转与未捕获异常
  处理器没跑。
- **画面本身**：没有任何像素来自真实 RDP 会话 —— `bgra` 是测试造的常量块。

### 顺手发现（不在断言里，交后续判断）

- `FrameStore.blit` 里 `FrameStats.blitSkip("payload shorter than the rect")` 这条**当前不可达**：
  长度检查在 `ensureTile` 之前（`need > bgra.size`），而 `tileBuf` 是按 `need.toInt()` 分配的，
  `copyPixelsFromBuffer` 之前 `clear()` 过，`remaining() == capacity() == need`。不存在
  「过了长度检查但缓冲不够」的组合；要触发它得把 `ensureTile` 改成接收 `bgra`。这条日志现在
  不会出现在真机日志里。
- 渲染线程在**完全静止**时不是真的睡满：`awaitNextFrame(drawn, 200)` 到点返回一次，循环于是再
  重画一遍同一块缓冲（`lockCanvas` + `drawColor` + `drawBitmap` + `unlock`），实测空闲约每秒
  4-5 次整屏合成。上面「静止时整条渲染线程都在睡」的说法比实际乐观；这是省电问题、不是正确性
  问题，改成「只在 serial 变化时重画」需要真机确认收益与转屏/切后台的时序。
- Rust 侧与 Kotlin 侧的矩形约定是**自洽**的：`session.rs` 的 `push` 按包含式算
  `rw = x1 - x0 + 1`，Kotlin 侧 `blit` 用排除式 `endX = x + bw`（贴边 `x + bw == w` 算画上）。
  没有 off-by-one，最右列/最下行不会丢（脚手架里有贴边用例钉住）。

## 本机验证到哪一步 —— Rust 侧与编译检查

本机是 Windows，**没有 NDK、没有 cargo-ndk、没有 Android SDK/Gradle、没有真机与模拟器**，
所以：

- 能跑：`cargo check --all-targets` / `cargo check --release --all-targets` / `cargo test` /
  `cargo clippy --all-targets -- -D warnings`（工作目录 `packaging/android/rusttsc-android`），
  以及本机的 Kotlin 编译 `tools/check-android-kotlin.sh`（需要 `KOTLINC` 与 `ANDROID_JAR`）。
  **`--release` 那一条是必须的**：`panic = "unwind"` 只写在 `[profile.release]` 里，dev
  profile 的 `cargo check` 看不到它。**Kotlin 侧这一版是过了 `-Werror` 的**：`exit=0` 且零输出。

**本轮（Log 面板 / TCP 探测 / 连接占位 / 计数行 / panic 回退语义）的实测结论**：

| 命令 | 退出码 | 备注 |
| --- | --- | --- |
| `cargo check --all-targets` | 0 | Finished，无警告 |
| `cargo test` | 0 | 37 passed，含 `probe::tests::*` 4 条与新加的 `every_string_entry_has_its_own_panic_message` |
| `cargo clippy --all-targets -- -D warnings` | 0 | 零 `warning` / `error` 行 |
| `cargo check --release --all-targets` | 0 | `release` profile（带 `panic = "unwind"`） |
| `kotlinc -Werror -cp android-35/android.jar ...` | 0 | 零输出，产出 19 个 `.class` |

- **这一轮明确没验证的**：叠在 `SurfaceView` 上的占位 `TextView` 在真机上是否确实可见
  （几何上成立 —— surface 在窗口层下面，但只有真机能确认）；`Log` 按钮的点按与长按选择；
  真实网络（丢包、防火墙静默丢弃）下探测是不是 5 秒到点；第一帧 30 秒超时的实际观感；
  探测那条「连上就关」的连接在服务端日志里长什么样。
- **不能跑**：交叉编译出四个 ABI 的 `.so`、Gradle、真机安装。
- `cargo check --target aarch64-linux-android` 在本机会停在 `ring v0.17.14`：
  它的 build script 要 `aarch64-linux-android-clang`（NDK 里的），本机没有，
  所以**整包的 Android 类型检查做不完**。可验证的是与 C 无关的那一层：
  `pointer.rs` 与 `callback.rs` 已经在 aarch64-linux-android 上单独类型检查通过
  （临时壳在 `tools/scratch/android-typecheck/`，不参与构建产物）。
- **运行期行为没有结论**：能不能连上、切后台回来画面恢不恢复、帧率、内存、
  输入法在远端能不能出字，本机都没有结论。改动的正确性来自代码路径与编译检查，
  不来自任何实跑。
- **例外（本轮新增）**：`FrameStore` / `FrameStats` / `FrameView` 的视口与渲染线程循环
  **已经在 JVM 上真跑过**（`tools/android-jvmtest/run.ps1`，161 条断言全通过），
  上面那些「靠读代码推理」的黑屏结论现在有回归测试兜着。但**真机渲染、surface 生命周期、
  真实 `Bitmap`/`Canvas` 仍然没验证过** —— 能做与不能做的边界写在下面那一节。
- **`catch_unwind` 也没有实跑过**：`guarded_turns_a_panic_into_the_fallback_value`
  单测证明 `guarded` 会把 panic 变成返回值，但「JNI 入口里 panic 之后 JVM 还干净」
  这条只有在真机上才能确认。`panic = "unwind"` 之后 Android 侧的
  `Real unwinding` 行为也建议真机验证一次（构造一个可控 panic 的入口，
  看日志里有没有 `native panic at file:line:col`）。

CI 里 `release-packaging.yml` 的 `android-apk` job 会装 NDK、四个 target 与 cargo-ndk，
再 `gradle :app:assembleRelease`，那里才是第一次真实构建。

