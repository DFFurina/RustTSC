# macOS 打包

作者：DFFurina

产物是 `RustTSC.app` 与 `RustTSC-<版本>-<架构>.dmg`。

## bundle 结构

```
RustTSC.app/
  Contents/
    Info.plist            由 Info.plist 模板替换 __VERSION__ / __EXECUTABLE__ 生成
    PkgInfo               APPL????
    MacOS/
      rusttsc             客户端（必装）
      rusttsc-gui         图形客户端；存在时它才是主可执行文件
    Resources/
      RustTSC.icns        可选，见下
```

`CFBundleExecutable` 指向 `rusttsc-gui`（有的话），否则指向 `rusttsc`。
bundle 里同时保留两份二进制，图形客户端起不来时还能在终端里直接调 CLI。

## 构建

```bash
# 生成 .app（默认按本机架构，可用 --triple 指定）
bash packaging/macos/build-app.sh --triple aarch64-apple-darwin --out packaging/dist

# 生成 DMG（内含指向 /Applications 的软链接）
bash packaging/macos/make-dmg.sh packaging/dist/RustTSC.app packaging/dist
```

脚本里 `--target-dir` 不传时用仓库根的 `target/`，跟 CI 的 `CARGO_TARGET_DIR=target` 一致；
本地如果按 `.cargo/config.toml` 落在 `D:\rusttsc-build\target`，用 `--target-dir` 或环境变量指过去。

## 图标

`packaging/icons/rusttsc-1024.png` 是唯一的源图，转 icns 需要 macOS 自带工具：

```bash
bash packaging/macos/make-icns.sh packaging/icons/rusttsc-1024.png
```

产出 `packaging/icons/RustTSC.icns`，之后 `build-app.sh` 会自动捡走。没有就跳过，包照出。

## 签名与公证

本地构建做的是 ad-hoc 签名（`codesign --force --deep --sign -`），只够自己机器打开。
分发给别人需要 Developer ID 证书与公证：

```bash
codesign --force --deep --options runtime --sign "Developer ID Application: <名字> (TEAMID)" RustTSC.app
xcrun notarytool submit RustTSC-<版本>-arm64.dmg --apple-id <id> --team-id <TEAMID> --wait
xcrun stapler staple RustTSC-<版本>-arm64.dmg
```

CI 上做这件事需要把证书与 `notarytool` 凭据放进 secrets，当前 workflow 里**没有**这一步。

## 未验证部分

本机是 Windows，`.app` 与 DMG 都必须在 macOS 上构建（`sips`/`iconutil`/`hdiutil`/`codesign`
都是系统自带工具），所以这里只做了脚本层面的 `bash -n` 语法检查。
`cargo check --target aarch64-apple-darwin` 在本机跑到 `libz-sys` 的构建脚本就失败了：
缺少目标平台的 C 编译器（`cc`），失败的不是本仓库的源码。
真实构建结果要在 `release-packaging.yml` 的 `macos-dmg` job 里出。
