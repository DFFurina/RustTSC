# 打包与分发

作者：DFFurina

各平台安装包的**定义**与**构建脚本**都在这里。产物一律落到 `packaging/dist/`，中间文件落到
`packaging/stage/`（两者都已在 `.gitignore` 里忽略）。

## 目录

| 目录 | 内容 | 产物 |
| --- | --- | --- |
| `windows/` | Inno Setup 定义（主用）、WiX MSI 定义（备选）、产物收集脚本 | `RustTSC-<版本>-<架构>-setup.exe`、`RustTSC-<版本>-<架构>.msi` |
| `macos/` | `.app` bundle 结构、Info.plist 模板、DMG 与 icns 脚本 | `RustTSC-<版本>-<架构>.dmg` |
| `linux/` | `.deb` 与 AppImage 构建脚本、desktop entry、AppStream 元数据 | `rusttsc_<版本>_<架构>.deb`、`RustTSC-<版本>-<架构>.AppImage` |
| `android/` | JNI 桥 crate（`rusttsc-android`）+ 最小 Gradle 工程 | `*-debug.apk` / `*-release.apk`、四个 ABI 的 `librusttsc_android.so` |
| `icons/` | 占位图标的生成脚本与产物 | `rusttsc.ico`、`rusttsc-256.png`、`rusttsc-1024.png` |
| `stage/` | 构建中间目录（不进仓库） | — |
| `dist/` | 最终安装包（不进仓库） | — |

## 一键命令

```powershell
# Windows（本机可跑）
powershell -File packaging/windows/stage.ps1 -Arch x64
powershell -File packaging/windows/inno/build-inno.ps1 -Arch x64
powershell -File packaging/windows/wix/build-msi.ps1 -Arch x64
```

```bash
# macOS / Linux / Android（各自平台或 CI 上跑）
bash packaging/macos/build-app.sh && bash packaging/macos/make-dmg.sh
bash packaging/linux/build-deb.sh && bash packaging/linux/build-appimage.sh
bash packaging/android/build-so.sh && (cd packaging/android && gradle :app:assembleDebug)
```

## 正式产物从哪来

正式产物走 [`.github/workflows/release-packaging.yml`](../.github/workflows/release-packaging.yml)：
推 `v*` tag 触发，构建 Windows x64/x86、macOS arm64/x64、Linux x64/x86、Android 四个 ABI，
再把安装包挂到对应的 GitHub Release（先建 draft）。手动触发用 `workflow_dispatch`。

## 各平台状态

| 目标 | 本机（Windows）验证 | 说明 |
| --- | --- | --- |
| Windows EXE（Inno） | 已产出并跑通安装/卸载 | 见 `windows/README.md` 的实测记录 |
| Windows MSI（WiX） | 已产出 | 需要 `choco install wixtoolset -y` |
| macOS DMG | 未验证 | 要在 macOS 上跑，Windows 上无法交叉出 `.app` |
| Linux deb / AppImage | 未验证 | 本机缺 Linux 交叉 C 工具链，见 `docs/BUILD.md` |
| Android APK | 未验证 | 本机没有 NDK 与 cargo-ndk |

平台相关的细节、依赖与已知问题写在各自目录的 `README.md` 里，不重复堆在这里。
