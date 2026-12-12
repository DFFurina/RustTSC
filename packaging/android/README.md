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
      Native.kt                   external 声明、常量与会话配置类
      RdpClient.kt                会话回调实现 + 输入回传
      FrameView.kt                SurfaceView + 远端帧双缓冲与等比视口
      MainActivity.kt             连接表单、画面切换、键盘分发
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
     └─ RdpClient → Native.pointer / Native.key
          └─ 标准库队列 → session 线程编成 FastPathInputEvent → SessionHandle.input
```

## JNI 接口

| Kotlin（`dev.rusttsc.android.Native`） | Rust 符号 |
| --- | --- |
| `version(): String` | `Java_dev_rusttsc_android_Native_version` |
| `sessionCfg(host, port, user, password, domain, cert, w, h): SessionCfg?` | `Java_dev_rusttsc_android_Native_sessionCfg` |
| `start(cfg: SessionCfg, cb: Callbacks): String?` | `Java_dev_rusttsc_android_Native_start` |
| `stop(): Boolean` | `Java_dev_rusttsc_android_Native_stop` |
| `alive(): Boolean` | `Java_dev_rusttsc_android_Native_alive` |
| `setScale(scale: Float)` | `Java_dev_rusttsc_android_Native_setScale` |
| `pointer(x, y, action, mask, units): Boolean` | `Java_dev_rusttsc_android_Native_pointer` |
| `key(vk, scan, down, extended): Boolean` | `Java_dev_rusttsc_android_Native_key` |
| `text(ch, down): Boolean` | `Java_dev_rusttsc_android_Native_text` |

约定：返回 `String` 的入口成功时回 `null`、失败时回错误正文；返回 `Boolean` 的入口
表示「这条输入有没有被受理」。`start` 是**非阻塞**的：连、跑会话都在后台线程上，
进度与结果全靠回调。

回调（Kotlin 实现 `Native.Callbacks`，本版是 `RdpClient`）：

| 回调 | 含义 |
| --- | --- |
| `onSize(w, h)` | 远端桌面尺寸（首帧、动态分辨率收尾） |
| `onFrame(bgra, x, y, w, h, scale)` | 一个脏矩形的 BGRA8 像素 |
| `onStatus(text)` | `state=connecting / state=connected / state=live / state=closed` 一行文本 |
| `onError(text)` | 失败原因一行文本 |

`action`：0 移动 / 1 按下 / 2 抬起 / 3 垂直滚轮 / 4 水平滚轮；`mask` 是
`MotionEvent.BUTTON_*` 的值（左 1 / 右 2 / 中 4）；滚轮 `units` 以 120 为一格。

`cert` 取 `strict` / `tofu` / `insecure`：`tofu` 是首次连接记住指纹，
`insecure` 跳过校验（表单里的 allow self-signed 勾上时用）。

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

- **软键盘（IME）没接**：现在只回传物理按键（`KeyEvent.keyCode` 就是 Windows VK），
  中文等需要输入法的字符打不出来。要走通得接 `InputConnection` / `commitText`，
  再把字符用 `Native.text` 发出去（native 侧的 Unicode 事件已经有了，缺的是 Kotlin 侧收字）。
- **动态分辨率是单向的**：服务端改尺寸会经 `onSize` 通知并重建缓冲；客户端不主动
  请求改尺寸（`SessionIo.display_chan` 已接上，但没有把手机屏幕尺寸作为 `DisplayReq` 发出去）。
- **指针离开画面不释放按键**：`SurfaceView` 收不到 pointer-exit，`Pointer::release_all`
  目前没有调用点。触摸 `ACTION_CANCEL` 时左右键都会放掉，常见情况下够用。
- **姿态变化要重连**：Activity 重建后会话仍在后台跑，但新的 `FrameStore` 是空的，
  得再点一次 Connect（会先停掉旧会话）。
- `tofu` 的指纹库落在 `/data/local/tmp/rusttsc-<host>.pin`，是开发用的位置，
  真正发布时应该改成应用私有目录。

## 本机没验证的部分

本机是 Windows，**没有 NDK、没有 cargo-ndk、没有 Android SDK/Gradle**，所以：

- 能跑：`cargo check` / `cargo test` / `cargo clippy --all-targets -- -D warnings`（host target），
  以及 `cargo check --target aarch64-linux-android`（已在 rustup 里装好这个 target）。
- **不能跑**：真正的交叉编译、Gradle、真机安装。
- `cargo check --target aarch64-linux-android` 在本机会停在 `ring v0.17.14`：
  它的 build script 要 `aarch64-linux-android-clang`（NDK 里的），本机没有，
  所以**整包的 Android 类型检查做不完**。可验证的是与 C 无关的那一层：
  `pointer.rs` 与 `callback.rs` 已经在 aarch64-linux-android 上单独类型检查通过
  （临时壳在 `tools/scratch/android-typecheck/`，不参与构建产物）。
- Kotlin / Gradle 那部分**只保证「写得对」，不保证「编得过」**：本机没有 kotlinc 与 SDK，
  编译反馈只能等 CI 的 `android-apk` job。JNI 签名、回调方法签名、
  `MotionEvent` / `KeyEvent` / `Bitmap` 的用法都按 API 24 的文档写，但没跑过编译器。
- 真机能不能连上、帧率多少、内存占用多少，**本机没有结论**。

CI 里 `release-packaging.yml` 的 `android-apk` job 会装 NDK、四个 target 与 cargo-ndk，
再 `gradle :app:assembleRelease`，那里才是第一次真实构建。
