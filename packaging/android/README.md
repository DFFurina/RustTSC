# Android 打包

作者：DFFurina

做法：Rust 侧编成 `librusttsc_android.so`（`rusttsc-android` crate，`crate-type = ["cdylib"]`），
Kotlin 侧一个最小 Activity 通过 JNI 调它，Gradle 把四个 ABI 的 `.so` 一起打进 APK。

```
packaging/android/
  rusttsc-android/                独立 workspace 的 Rust crate（cdylib）
    Cargo.toml                    依赖 rusttsc-cli + rusttsc-core 的 path 依赖 + jni
    src/lib.rs                    JNI 入口
  app/                            Gradle 模块
    build.gradle.kts              abiFilters 四个 ABI，jniLibs 目录
    src/main/AndroidManifest.xml
    src/main/java/dev/rusttsc/android/{MainActivity,Native}.kt
    src/main/res/                 字符串与矢量图标
  settings.gradle.kts / build.gradle.kts / gradle.properties
  build-so.sh                     用 cargo-ndk 编四个 ABI 并落到 jniLibs
```

## 为什么 `rusttsc-android` 不在仓库根 workspace 里

根 `Cargo.toml` 的 `members` 清单归其它任务维护，打包不该去动它。
所以这个 crate 的 `Cargo.toml` 里带一个空的 `[workspace]` 表，让它自己当 workspace 根，
再用 path 依赖引用根仓库里的 `rusttsc-cli` 与 `rusttsc-core`。这样两边互不干扰。

## JNI 接口

| Kotlin（`dev.rusttsc.android.Native`） | Rust 符号 |
| --- | --- |
| `version(): String` | `Java_dev_rusttsc_android_Native_version` |
| `dumpPlan(host: String): String` | `Java_dev_rusttsc_android_Native_dumpPlan` |

`dumpPlan` 走的是与命令行 `rusttsc --dump-plan <host>` 同一条参数解析与计划生成路径，
安卓侧不需要重复实现一套。**画面渲染还没有接**：真实客户端要把解码后的帧回调给
`Surface`，需要在 Rust 侧加一层回调（`ANativeWindow` 或 JNI 回调），当前骨架没做。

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

## 未验证部分

本机是 Windows，没有 NDK、没有 cargo-ndk、也没装 Android SDK，四个 Android target 一个都没装，
所以这里**没有**真正的交叉编译结果。已做的验证是脚本语法（`bash -n`）与 Rust 代码本身：
`cargo check` 在 host 上跑，依赖图（含 `jni 0.21.1`）全部检查通过，最后一个报错来自
`crates/rusttsc-cli/src/args.rs`——那是另一个 agent 正在改的文件，不是本 crate 的问题。

真实构建要在 `release-packaging.yml` 的 `android-apk` job 上跑，那里会装 NDK、四个 target
与 cargo-ndk，然后 `gradle :app:assembleRelease`。
