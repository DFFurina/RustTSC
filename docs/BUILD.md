# 构建说明

作者：DFFurina

## 1 产物落盘位置：全部在 D 盘

仓库的 `.cargo/config.toml` 把 `target-dir` 指到了仓库**外面**：

```toml
[build]
target-dir = "../rusttsc-build/target"
```

即编译产物落在 `D:\rusttsc-build\target\`，而不是仓库内的 `target/`。
原因：C 盘空间紧张，而本仓库要同时保留多个目标平台（Windows x64/x86、macOS、Linux、Android）
的构建产物，体积很大。

对应影响：

- 仓库根不会出现 `target/` 目录，找产物去 `D:\rusttsc-build\target\`。
- 相对路径 `../rusttsc-build/target` 是相对**仓库根**解析的，所以要在仓库里执行 cargo 才生效；
  在别的目录跑 `cargo` 会退回默认的 `./target`。
- CI 上这个相对路径会跑到 runner 外面去，因此 `.github/workflows/ci.yml` 显式覆盖：
  `CARGO_TARGET_DIR: target`。本地不要设这个变量，否则产物会落回仓库内。

## 2 正式构建优先走 GitHub Actions

**正式产物一律从 CI 出，不要用本机 `cargo build --release` 当交付件。**
理由：release profile 开了 `lto = "fat"` + `codegen-units = 1`，本机全量构建很慢；
而 CI 已经覆盖了全部目标平台与两个架构，本机通常只装了其中一个 target。

CI 定义在 [.github/workflows/ci.yml](../.github/workflows/ci.yml)。

### 2.1 触发方式

| 触发 | 条件 | 跑什么 |
| --- | --- | --- |
| push | 推到 `main` | 全部 job，并在通过后打包 release 产物 |
| pull_request | 任意 PR | 全部 job（含构建矩阵），但不走 `release` |
| 手动 | `workflow_dispatch` | 同上，用于重跑 |

并发控制：`concurrency.group = ci-${{ github.ref }}`，`cancel-in-progress: true`
——同一个分支上后一次 push 会取消前一次未跑完的 CI。

### 2.2 job 结构

```
fmt-clippy            cargo fmt --all -- --check
                      cargo clippy --workspace --all-targets -- -D warnings
   │
   ├── test-linux     ubuntu-latest：cargo test --workspace --lib --bins
   ├── test-windows   windows-latest：同
   └── test-macos     macos-14：同
        │
        ├── build-matrix    6 个目标
        └── build-android   4 个 ABI
                │
              release         仅 main 的 push，打包 linux x64 产物
```

`test-*` 三个 job 都 `needs: fmt-clippy`——格式/静态检查不过，后面全不跑，省 runner 时间。

构建矩阵（`build-matrix`，`fail-fast: false`，一个目标挂了其他继续）：

| label | runner | target | 工具 | 覆盖 |
| --- | --- | --- | --- | --- |
| `windows-x64` | windows-latest | `x86_64-pc-windows-msvc` | cargo | 客户端 + 服务端 |
| `windows-x86` | windows-latest | `i686-pc-windows-msvc` | cargo-xwin | 32 位客户端 + 服务端（免装 VS） |
| `macos-arm64` | macos-14 | `aarch64-apple-darwin` | cargo | 客户端 |
| `macos-x64` | macos-14 | `x86_64-apple-darwin` | cargo | 客户端 |
| `linux-x64` | ubuntu-latest | `x86_64-unknown-linux-gnu` | cargo | 客户端 |
| `linux-x86` | ubuntu-latest | `i686-unknown-linux-gnu` | cargo | 客户端 |

Android（`build-android`，4 个 ABI）：

| ABI | target |
| --- | --- |
| `arm64-v8a` | `aarch64-linux-android` |
| `armeabi-v7a` | `armv7-linux-androideabi` |
| `x86` | `i686-linux-android` |
| `x86_64` | `x86_64-linux-android` |

用 `cargo ndk -t <abi> --platform 24`，产物输出到 `dist/android-<abi>/`，
再由 `actions/upload-artifact@v4` 上传（`if-no-files-found: warn`）。

构建的包清单在 ci.yml 里逐个列出（`-p rusttsc-cli -p rusttsc-gui -p rusttsc-server -p rusttsc-cfg -p rusttsc-net`），
新增需要发布的 crate 时要同步改那一行。

### 2.3 各平台额外依赖

CI 里为下列 job 装了系统库，本地同平台构建需要等价安装：

| 平台 | 依赖 |
| --- | --- |
| Linux（测试与构建） | `libxkbcommon-dev libwayland-dev libx11-dev libxi-dev libgl1-mesa-dev libasound2-dev pkg-config`（构建 x86 还要 `gcc-multilib`） |
| Windows x86 | `cargo install cargo-xwin --locked` |
| Android | `cargo install cargo-ndk --locked`，另需 NDK 与 `ANDROID_NDK_HOME` |
| macOS | 无额外系统库 |

### 2.4 打包流水线

CI 只编二进制，**安装包走另一条流水线**：
[.github/workflows/release-packaging.yml](../.github/workflows/release-packaging.yml)。
推 `v*` tag 触发，构建 Windows x64/x86、macOS arm64/x64、Linux x64/x86、Android 四个 ABI 的
安装包并挂到对应的 GitHub Release（先建 draft）；也可以 `workflow_dispatch` 手动跑。

各平台的打包定义、脚本与实测记录见 [packaging/README.md](../packaging/README.md)。

## 3 本地命令

### 3.1 只编/只测一个 crate（开发时首选）

不要动 `--workspace`：全量会编译 13 个 crate 加所有传递依赖，慢，而且容易和其他并行任务抢
`target-dir` 的文件锁。

```powershell
cd D:\RustTSC
cargo test   -p rusttsc-cfg
cargo test   -p rusttsc-security
cargo clippy -p rusttsc-cfg -p rusttsc-security --all-targets -- -D warnings
```

### 3.2 全仓库校验（提 PR 前）

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test   --workspace --lib --bins
```

这与 CI 的 `fmt-clippy` + `test-*` 是同一套命令，本地过了 CI 基本就过。

### 3.3 release 构建（仅本地验证用）

```powershell
# 本机架构
cargo build --release -p rusttsc-cli -p rusttsc-server -p rusttsc-cfg -p rusttsc-net

# 指定目标（需先 rustup target add <triple>）
cargo build --release --target x86_64-pc-windows-msvc `
  -p rusttsc-cli -p rusttsc-gui -p rusttsc-server -p rusttsc-cfg -p rusttsc-net
```

产物在 `D:\rusttsc-build\target\<triple>\release\`（不指定 `--target` 时是
`D:\rusttsc-build\target\release\`）。

### 3.4 手动触发 CI

```powershell
# 需要 gh，已登录
gh workflow run ci.yml
gh run list --workflow=ci.yml
gh run watch
```

或者推一个 PR——`pull_request` 触发也会跑完整矩阵。

## 4 profile 说明

根 `Cargo.toml` 定义了三套：

| profile | 关键设置 | 用途 |
| --- | --- | --- |
| `release` | `opt-level=3`、`lto="fat"`、`codegen-units=1`、`panic="abort"`、`strip="symbols"` | 交付件：启动快、体积小 |
| `release-min` | 在 `release` 基础上 `opt-level="z"` | Android / 分发版：体积优先 |
| `dev` | `opt-level=1`、`debug=1`、`incremental=true` | 开发：解码/渲染路径也要能调 |

`dev` 下额外给依赖开了 `opt-level=3`（`[profile.dev.package."*"]`）：
否则第三方解码库在 debug 下慢到无法调试交互。

## 5 打包与分发

安装包的定义与脚本都在 `packaging/`，产物统一落到 `packaging/dist/`（不进仓库）。
总览见 [packaging/README.md](../packaging/README.md)，下面只写本地怎么跑。

### 5.1 需要额外装的工具

| 用途 | 安装命令 |
| --- | --- |
| Windows EXE 安装包（主用） | `choco install innosetup -y` |
| Windows MSI（备选） | `choco install wixtoolset -y` |
| Linux `.deb` | `dpkg-deb`（dpkg 自带） |
| AppImage | `appimagetool`，脚本会在缺失时下到临时目录 |
| Android `.so` | `cargo install cargo-ndk --locked` + NDK（`ANDROID_NDK_HOME`） |

macOS 不需要额外工具（`sips`/`iconutil`/`hdiutil`/`codesign` 都是系统自带）。

### 5.2 本地命令

```powershell
# Windows：先收集产物，再出安装包
powershell -File packaging/windows/stage.ps1 -Arch x64
powershell -File packaging/windows/inno/build-inno.ps1 -Arch x64
powershell -File packaging/windows/wix/build-msi.ps1 -Arch x64
```

```bash
# macOS / Linux / Android
bash packaging/macos/build-app.sh && bash packaging/macos/make-dmg.sh
bash packaging/linux/build-deb.sh --arch amd64
bash packaging/linux/build-appimage.sh
bash packaging/android/build-so.sh && (cd packaging/android && gradle :app:assembleDebug)
```

打包脚本的注释是中文，PowerShell 脚本存的是 **UTF-8 带 BOM**：
Windows PowerShell 5.1 按 ANSI 读无 BOM 的 UTF-8 文件，中文注释会把脚本读坏。
用 `edit` 改这类文件后要确认 BOM 还在，否则换 `write` 整文件重写。

### 5.3 本机能验证到哪一步

- **Windows**：全流程验证过（构建 → 收集 → 出 EXE/MSI → 静默安装 → 校验 → 静默卸载）。
  实测数字见 [packaging/windows/README.md](../packaging/windows/README.md)。
- **macOS / Linux**：本机是 Windows，`cargo check --target <triple>` 会停在传递依赖的原生库上，
  不是本仓库源码的问题：

  | 目标 | 实测失败点 |
  | --- | --- |
  | `x86_64-unknown-linux-gnu` | `libz-sys` 构建脚本：`failed to find tool "x86_64-linux-gnu-gcc"` |
  | `aarch64-apple-darwin` | `libz-sys` 构建脚本：`failed to find tool "cc"` |

  要在本机继续，得给目标平台配 sysroot 与交叉 C 工具链；否则以 CI 结果为准。
- **Android**：本机没有 NDK / cargo-ndk，四个 target 也没装。Rust 侧的 JNI 代码在 host 上
  `cargo check` 通过（依赖图含 `jni 0.21.1` 全部检查通过），交叉编译以 CI 结果为准。

### 5.4 打包相关的已知问题

- **服务装得上、起不来**：`rusttsc-server install` 注册正常，但 `sc start RustTSC` 30 秒后返回
  1053。根因是 `crates/rusttsc-server/src/main.rs` 没有调用 `service::run_as_service`，
  进程从不向 SCM 回报状态。细节与另一条「会话 0 采不到桌面」的限制见
  [packaging/windows/README.md](../packaging/windows/README.md) 与
  [crates/rusttsc-server/GAPS.md](../crates/rusttsc-server/GAPS.md)。
- 安装包未做代码签名；发布前若要过 SmartScreen / Gatekeeper，需要在 CI 里接签名步骤。

