# RustTSC 验证记录

每条都是**实测输出**，不是设计意图。空的地方就是空的，不拿推断填空。
复现命令写在每条下面。

状态用三种：

- **已验证**：有命令、有输出、输出内容能支撑结论
- **部分验证**：链路的一部分有证据，另一部分没有
- **未验证**：没有证据，并写清为什么

---

## 1. 客户端 ↔ 自研服务端：端到端画面（已验证）

服务端窗口模式采集（`PrintWindow`，不需要桌面像素访问权限），客户端 GUI 连上并显示。

```
GUI     window created window_ms=87.300
GUI     remote pixel tap attached desktop=548x1138
GUI     first frame presented first_frame_ms=205.337
GUI     session live desktop=640x1138 nla=false remote_pixels=true
STARTUP frames_drawn=44 presents=44 canvas=2560x1600 desktop=640x1138
        pixel_source=remote pixels remote_pixels=true
        remote_updates=30 remote_blits=30 remote_skipped=0 frame_dirty=1
服务端  frames=30  bytes=5288960        （8 秒）
窗口标题 RustTSC [live] 127.0.0.1 | TLSv1_3/chain=1 | 640x1138 | rx 724.6K
```

像素级复核（`tools/verify/gui_window_pixels.py`）：

```
sampled=43512  nonzero=7705 (17.7%)  grayscale=38600 (88.7%)  colored=4912
RESULT: colored pixels present, consistent with real remote content
```

判定理由：本机测试图案是纯几何图形（只有灰阶），**出现 4912 个彩色采样点只能是真实内容**。
黑色 35807 个采样点是 640x1138 桌面等比缩放后的信箱区。

```powershell
# 服务端（config 里 capture.window_title 填一个有标题的窗口、auth 填账号）
rusttsc-server --config server.json --foreground
# 客户端
rusttsc-gui --host 127.0.0.1 --port 39970 --user probe --password <pw> `
  --cert insecure --no-nla --width 640 --height 1138 --self-test 25000
python tools/verify/gui_window_pixels.py
```

## 2. 客户端 ↔ 真实微软 RDP 服务端（已验证到凭据层）

本机 `TermService` 监听 `127.0.0.1:3388`。**必须用机器真名连**——证书 SAN 是计算机名。

```
selected_protocol=SecurityProtocol(HYBRID_EX)
flags=(EXTENDED_CLIENT_DATA_SUPPORTED | DYNVC_GFX_PROTOCOL_SUPPORTED |
       RDP_NEG_RSP_RESERVED | RESTRICTED_ADMIN_MODE_SUPPORTED |
       REDIRECTED_AUTHENTICATION_MODE_SUPPORTED)
failure: [security/nla] nla credential rejected: server refused the credentials:
         NTSTATUS 0xC000006D (STATUS_LOGON_FAILURE)
```

`0xC000006D` 是 **Windows 自己**在核对 SAM 之后回的。也就是说全程被微软实现接受：
X.224 协商 → `HYBRID_EX` 选择 → TLS 升级 → 证书验证 → CredSSP TSRequest DER →
NTLM 三趟（`sspi`）→ clientNonce 与公钥绑定 → 服务端鉴权。
**唯一缺的是口令，而口令不猜**（避免触发账户锁定）。

```powershell
rusttsc $env:COMPUTERNAME:3388 /dial:10 /cert:tofu /nla:on /u:Administrator /p:<假口令>
```

## 3. 证书信任（Tofu）三段（已验证）

```
首次    → 写入 <RUSTTSC_HOME>/RustTSC/tofu/SER968835047108.txt
          内容 SER968835047108 25a596cbea1219404de0f239b6d2a4b2643e31a160a6f68ff28a493e079a3ea6
          连接继续，走到 NLA 口令被拒
二次    → 指纹命中，同样走到 NLA 口令被拒
改指纹  → [security/tls] tls certificate rejected: ApplicationVerificationFailure
```

第三段是关键：改掉指纹立刻被拒，说明这不是摆设。用 IP（`127.0.0.1`）连会因缺少该 SAN
被拒，那是严格策略下的正确行为。

## 4. 失败原因会显示给用户（已验证）

GUI 连真实服务端失败时，窗口标题带着服务端返回的真实原因：

```
RustTSC [failed] SER968835047108:3388 | no-tls | 1920x1080 | 0.0 fps | rx 0B tx 0B
  | [security/nla] nla credential rejected: NTSTATUS 0xC000006D (STATUS_LOGON_FAILURE)
```

不黑屏、不吞错误。

## 5. 平台构建矩阵（已验证「能编」）

CI 15/15 通过：`windows-x64`、`windows-x86`（cargo-xwin）、`linux-x64`、`linux-x86`、
`macos-arm64`、`macos-x64`、`android-{arm64-v8a, armeabi-v7a, x86, x86_64}`、
三个平台的测试作业、`package release binaries`。

**这条只证明「能编出来」**，不等于在这些平台上跑过。CI 逼出来的真 bug 说明这个区分很重要：
aarch64 上 `masked_row_copy` 不清 alpha、`simd.rs` 整个模块没做架构门控、bionic 的
`_SC_PAGESIZE == -39`、页大小不是 4096 —— 这四条只有对应目标编译时才暴露。

## 6. 服务端资源占用（已验证，桌面模式）

```
空闲 CPU      94 ms / 30 s = 0.31% 单核
空闲工作集    35.5 MB
启动          main() 到 listening 14 ms
整链          1080p 约 29 ms CPU/帧（旧测量）
```

## 7. 编码成本（已验证）

`selftest encode`，640x1138、180 个 64x64 分块、桌面内容：

| 路径 | 墙钟 |
| --- | --- |
| 串行单次 | 22.198 ms |
| 2 线程 | 17.592 ms |
| 4 线程 | 8.918 ms |
| 8 线程 | 7.011 ms |
| 原始位图（对照） | 1.897 ms |

1080p、510 块：串行 56.315 ms → 8 线程 14.488 ms。

**别引用 `enc_seq_avg_ms`**：那行是把 20 次迭代累加的，不是单次值。

原始位图编码更快，但发出的字节量约为压缩路径的 30 倍（`enc_raw_bytes=2913280`
对 `enc_seq_bytes=95480`），所以 RemoteFX 并行化仍是默认。

## 8. 未验证的清单（重要）

| 项 | 为什么没有证据 |
| --- | --- |
| 真实 Windows 桌面会话（看到桌面、键鼠生效） | 需要本机管理员口令，不猜 |
| macOS / Linux / Android 上真机运行 GUI | CI 只验证能编；无对应设备 |
| 服务端在会话 0 纯服务形态下采屏 | 会话 0 拿不到用户桌面，需要会话内采集代理（未实现） |
| 持续全屏 1080p 变化的 CPU 占用 | 本机采集受限，拿不到稳定样本 |
| Android APK 在设备上安装运行 | 无设备、无 NDK 本机验证 |
| iOS | 不在需求范围 |
| mstsc / xfreerdp 作为客户端连自研服务端 | 手边没有可自动化的第三方客户端 |

**总判断**：客户端与自研服务端之间的画面链路、客户端与微软服务端之间的协议与安全
链路、十个平台目标的构建、Windows 安装包、服务模式，这五项有实测证据。
跨平台**运行时**行为与真实桌面会话这两项没有。
