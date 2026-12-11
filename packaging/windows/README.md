# Windows 安装包

作者：DFFurina

两个安装包定义，装的东西一样，用途不同：

| 定义 | 产物 | 谁用 |
| --- | --- | --- |
| `inno/rusttsc.iss` | `RustTSC-<版本>-<架构>-setup.exe` | 交互式安装，主用 |
| `wix/rusttsc.wxs` | `RustTSC-<版本>-<架构>.msi` | 需要 MSI 的场合（组策略、批量部署） |

两者都做这些事：

- 装 `rusttsc.exe`（客户端）与 `rusttsc-server.exe`（服务端）到 `%ProgramFiles%\RustTSC`
- 服务名 `RustTSC`：Inno 走 `rusttsc-server install`，WiX 走 `ServiceInstall`，默认**手动**启动
- 防火墙：只对 `rusttsc-server.exe` 开 TCP 3389 入站
- 开始菜单（客户端、服务端前台、服务状态、卸载）+ 可选桌面快捷方式
- 卸载时停服务、注销服务、撤防火墙规则、删安装目录；`%ProgramData%\RustTSC`（配置与证书）保留

## 构建

```powershell
# 1 收集 cargo 产物到 packaging/stage/windows-<arch>
pwsh packaging/windows/stage.ps1 -Arch x64

# 2 EXE（Inno Setup 6）
choco install innosetup -y
pwsh packaging/windows/inno/build-inno.ps1 -Arch x64

# 2' MSI（WiX v3.14，备选）
choco install wixtoolset -y
pwsh packaging/windows/wix/build-msi.ps1 -Arch x64
```

产物在 `packaging/dist/`。脚本会先查 PATH 上的 `ISCC.exe` / `candle.exe`，再回退到默认安装目录；
两个都找不到时直接报错并打印安装命令，不做静默跳过。

`stage.ps1` 需要 `rusttsc.exe` 与 `rusttsc-server.exe` 两个产物（缺一个就失败），
`rusttsc-gui.exe` 与 `packaging/icons/rusttsc.ico` 是有则带上、没有就跳过。

## 实测记录（2026-12-11，本机 Windows Server 2019 10.0.17763）

已经跑过一轮完整流程，不是「应该能行」：

| 步骤 | 结果 |
| --- | --- |
| `cargo build --release -p rusttsc-cli -p rusttsc-server` | 成功，`rusttsc.exe` 8217088 字节、`rusttsc-server.exe` 8346624 字节 |
| 两个 exe 跑 `--help` | 都打印用法并以 0 退出 |
| Inno：`RustTSC-0.1.0-x64-setup.exe` | 产出，6480595 字节（Inno Setup 6.7.1，lzma2/max） |
| WiX：`RustTSC-0.1.0-x64.msi` | 产出，6881280 字节（WiX 3.14.1） |
| 静默安装 `/VERYSILENT` | 退出码 0；文件落位 `C:\Program Files\RustTSC`；安装后的 `rusttsc.exe /help` 正常 |
| 安装后的服务 | `sc qc RustTSC` 显示 `BINARY_PATH_NAME = "C:\Program Files\RustTSC\rusttsc-server.exe"`、`DEMAND_START`、`LocalSystem` |
| 安装后的防火墙规则 | `netsh ... show rule name="RustTSC RDP (TCP 3389)" verbose` 显示 Program 指向 rusttsc-server.exe、TCP 3389、Allow |
| 安装后的配置与证书 | `%ProgramData%\RustTSC` 出现 `server.json`、`server.crt`、`server.key` |
| 静默卸载 | 退出码 0；安装目录、服务、防火墙规则都没了，`%ProgramData%\RustTSC` 按设计保留 |

发现并修掉的一个真实 bug：防火墙那条 `[Run]` 原先复用了「服务未注册」这个判断，
而它前面一条刚好把服务注册掉了，于是规则被静默跳过（实测确认规则不存在）。
现在改为无条件添加，重复安装时 netsh 的报错被忽略。

## 已知问题

1. **服务装得上、起不来。** `rusttsc-server install` 注册正确，但 `sc start RustTSC` 会等 30 秒后
   返回 1053（事件日志：「等待 RustTSC RDP Server 服务的连接超时(30000 毫秒)」）。
   原因在 `crates/rusttsc-server/src/main.rs`：没有子命令时它直接跑前台 `serve()`，
   从未调用 `service::run_as_service`（那个函数在 `service.rs` 里已经写好，只是没被接上），
   所以进程不会向 SCM 回报 START_PENDING/RUNNING。修这个要动 `crates/**`，不归打包管。
   另见 `crates/rusttsc-server/GAPS.md` 第 9 条：服务跑在会话 0，采不到用户桌面，
   即便接上分发器也需要会话内采集代理才有画面。
2. 装到 3389 会与系统自带的远程桌面抢端口。两个都开时要在 `server.json` 里把 `port` 改掉，
   或关掉系统的远程桌面；防火墙规则里的端口也要同步改。
3. MSI 用 `AllowSameVersionUpgrades="yes"` 方便同版本重装，代价是 `light` 会报一条 ICE61 警告，可忽略。
4. 未做代码签名，SmartScreen 会对未签名的安装包报警。要签名就加一个 `signtool sign` 步骤，
   证书走 CI secret。
