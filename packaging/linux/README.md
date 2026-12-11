# Linux 打包

作者：DFFurina

产物是 `.deb` 与 AppImage。服务端只在 Windows 上跑，这里只打客户端。

## 目录布局

`.deb` 里的落位（AppImage 的 AppDir 结构与之对应）：

```
usr/bin/rusttsc                                   客户端
usr/bin/rusttsc-gui                               图形客户端（--gui 时才有）
usr/share/applications/rusttsc.desktop            桌面入口
usr/share/metainfo/dev.rusttsc.RustTSC.appdata.xml 软件中心元数据
usr/share/icons/hicolor/256x256/apps/rusttsc.png  图标（有 packaging/icons/rusttsc-256.png 时）
usr/share/doc/rusttsc/LICENSE
```

## 构建

```bash
# .deb
bash packaging/linux/build-deb.sh --arch amd64 --triple x86_64-unknown-linux-gnu

# AppImage（需要一个图标；本机没有 appimagetool 时脚本会下到临时目录）
bash packaging/linux/build-appimage.sh --triple x86_64-unknown-linux-gnu
```

`--gui` 会把 `rusttsc-gui` 一起打进包，并把桌面入口的 `Exec` 换成它、`Terminal` 改成 `false`。
不加 `--gui` 时桌面入口指向 CLI，`Terminal=true`。

`.deb` 的依赖项按是否带 GUI 分两档：

| 情况 | Depends |
| --- | --- |
| 只 CLI | `libc6, libgcc-s1` |
| `--gui` | 再加 `libx11-6, libwayland-client0, libxkbcommon0, libgl1, libasound2` |

## 未验证部分

本机是 Windows，`dpkg-deb` 与 `appimagetool` 都跑不了，所以这里只做了 `bash -n` 语法检查。
`cargo check --target x86_64-unknown-linux-gnu -p rusttsc-cli` 在本机失败在 `libz-sys` 的
构建脚本上：缺 Linux 交叉 C 工具链（`x86_64-linux-gnu-gcc`），失败点不在本仓库源码。
真实构建结果要在 `release-packaging.yml` 的 `linux-packages` job 里出。

`AppRun` 里把 `usr/lib`、`usr/lib/<arch>` 都塞进了 `LD_LIBRARY_PATH`；
如果以后往 AppDir 里放自带的 `.so`，记得同步 `LD_LIBRARY_PATH` 与 `RPATH`。
