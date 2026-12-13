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
      FrameView.kt                SurfaceView + 远端帧双缓冲与等比视口
      MainActivity.kt             连接表单、画面切换、本机自检、键盘分发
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
`Bitmap.Config.ARGB_8888` 的内存布局，Kotlin 不用再判格式；Kotlin 侧用双缓冲
（`FrameStore`）避免渲染线程与网络线程碰同一块 `Bitmap`，小画布复用避免每帧分配。
渲染线程按帧序号唤醒，**画面没变化时不重画**（静止时整条渲染线程都在睡）；
surface 重建（切后台回来、转屏）时由 `FrameStore.requestRepaint()` 让它重画一次当前缓冲，
不然它会一直等一帧永远不来的新帧。

## 数据流

```
session 读循环（rusttsc-net）
   └─ FrameTap::on_frame(image, rect)        ← crates/rusttsc-net/src/session.rs 的接缝
        ├─ 拷进连续 BGRA8 缓冲（逐像素拆 R/G/B，兼容 RGBA / 大端）
        └─ 经 JNI 调 Kotlin onFrame(bgra, x, y, w, h, scale)
             └─ FrameStore.blit：画进后台 Bitmap → 换页 → 唤醒渲染线程
                  └─ FrameView.renderLoop：等比居中 drawBitmap 到 Surface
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
| `setScale(scale: Float)` | `Java_dev_rusttsc_android_Native_setScale` |
| `resize(w, h, dpi): Boolean` | `Java_dev_rusttsc_android_Native_resize` |
| `pointer(x, y, action, mask, units): Boolean` | `Java_dev_rusttsc_android_Native_pointer` |
| `key(vk, scan, down, extended): Boolean` | `Java_dev_rusttsc_android_Native_key` |
| `text(ch, down): Boolean` | `Java_dev_rusttsc_android_Native_text` |

约定：返回 `String` 的入口成功时回 `null`、失败时回错误正文；返回 `Boolean` 的入口
表示「这条输入/这个操作有没有被受理」。`start` 是**非阻塞**的：连、跑会话都在后台线程上，
进度与结果全靠回调。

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

release profile 是 `panic = "abort"`：Rust 侧任何 panic 都会直接带走整个 App。
两侧都按「崩不了」的要求重写过：

- **Rust 侧**：非测试代码里没有 `unwrap()` / `expect()` / `panic!`；
  所有切片下标都先夹到缓冲内，`u32 * 4` 这类乘法一律用 `usize` 的
  `checked_mul`/`checked_add`（32 位 ABI 上 `x*4` 会回绕成能通过边界检查的值，
  写出错位花屏）；尺寸乘法超 `usize` 就拒绝建缓冲。另装了一个 panic hook，
  panic 正文会在进程死之前经回调写进状态行（`native panic: ...`）。
- **Kotlin 侧**：`RdpClient` 的每个回调、每条 native 调用都在 `guard()` 里，
  异常只写状态行。回调是 native 经 JNI 调进来的，**内联地抛出去会被 ART 记成
  「异常穿过 JNI 边界」，release 下直接 abort**。
- **Kotlin 渲染线程**：`lockCanvas` / `unlockCanvasAndPost` / `drawBitmap` 全在 try 里；
  surface 已销毁还去锁 canvas 会抛异常，那条异常在渲染线程上是未捕获 → 直接崩，
  所以锁不到就退出这一轮/整条循环。
- **Kotlin 缓冲**：`bw*bh*4` 用 Long 算并按 `bgra.size` 校验，尺寸超 4096×4096 直接拒；
  `Bitmap.createBitmap` 失败只丢这一帧。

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

- 服务端改尺寸：`onSize` → 重建 Kotlin 双缓冲（原有行为）。
- 客户端改尺寸：`FrameView.surfaceChanged` / `onConfigurationChanged` →
  `Native.resize(w, h, dpi)` → `DisplayReq` → 会话循环发
  `DISPLAYCONTROL_MONITOR_LAYOUT_PDU`；连接建立后还会把表单里请求的尺寸先报一次。
  DisplayControl 通道没协商出来时请求会被会话循环丢掉并记日志，不会报错。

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

## 本机验证到哪一步

本机是 Windows，**没有 NDK、没有 cargo-ndk、没有 Android SDK/Gradle、没有真机与模拟器**，
所以：

- 能跑：`cargo check --all-targets` / `cargo test` / `cargo clippy --all-targets -- -D warnings`
  （工作目录 `packaging/android/rusttsc-android`），以及本机的 Kotlin 编译
  `tools/check-android-kotlin.sh`（需要 `KOTLINC` 与 `ANDROID_JAR`）。**Kotlin 侧这一版是
  过了 `-Werror` 的**：`exit=0` 且零输出。
- **不能跑**：交叉编译出四个 ABI 的 `.so`、Gradle、真机安装。
- `cargo check --target aarch64-linux-android` 在本机会停在 `ring v0.17.14`：
  它的 build script 要 `aarch64-linux-android-clang`（NDK 里的），本机没有，
  所以**整包的 Android 类型检查做不完**。可验证的是与 C 无关的那一层：
  `pointer.rs` 与 `callback.rs` 已经在 aarch64-linux-android 上单独类型检查通过
  （临时壳在 `tools/scratch/android-typecheck/`，不参与构建产物）。
- **运行期行为没有结论**：能不能连上、切后台回来画面恢不恢复、帧率、内存、
  输入法在远端能不能出字，本机都没有结论。改动的正确性来自代码路径与编译检查，
  不来自任何实跑。

CI 里 `release-packaging.yml` 的 `android-apk` job 会装 NDK、四个 target 与 cargo-ndk，
再 `gradle :app:assembleRelease`，那里才是第一次真实构建。
