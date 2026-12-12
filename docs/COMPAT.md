# 兼容性结论

本文件放**跨实现**的兼容性结论（我们的东西 × 别人的东西）。
协议字段级、按版本细分的矩阵在 `docs/compat/`（见 `docs/compat/compatibility-matrix.md`），
本次第三方客户端验证的完整原始输出与根因在 `docs/COMPAT-VERIFY.md`。

> 说明：本次任务要求「给 `docs/COMPAT.md` 补一节」，但仓库里原本没有这个文件（只有 `docs/compat/` 目录），
> 所以这里新建。`docs/VERIFICATION.md` §8 曾把「mstsc / xfreerdp 作为客户端连自研服务端」列为**未验证**，
> 本节就是补这个缺口。

## 1. 第三方客户端 ↔ 自研服务端（Windows 服务端，mstsc 10.0.17763.1）

状态标记沿用 `docs/VERIFICATION.md`：**已验证**／**部分验证**／**未验证**。

| 能力 | 状态 | 结论 |
| --- | --- | --- |
| X.224 协商 | 已验证 | mstsc 只 offer `SSL | HYBRID | HYBRID_EX`；服务端 `tls.enabled=false` 时回 `0x0`（未 offer 的值），mstsc 255 ms 内断开。**关 TLS 的服务端第三方客户端永远连不上** |
| TLS 建连 + 证书 | 已验证 | 自签证书导入 `LocalMachine\Root` 后全程无告警；协商到 TLS 1.2 + `ECDHE-ECDSA-AES256-GCM-SHA384` |
| 连接序列（X.224 → MCS → 安全交换 → 能力协商 → Finalization） | 已验证 | 15 个阶段全部走完，`Starting client loop`，mstsc 进入会话 |
| 会话可持续 | **不可用** | 服务端在 `handshake_timeout_sec`（默认 15 s）到期时把健康会话当「握手超时」掐断；开剪贴板时是 31 s。mstsc 侧报「你的远程桌面服务会话已结束。」根因见 `docs/COMPAT-VERIFY.md` §8 F1/F2 |
| NLA（HYBRID_EX） | **不可用** | 服务端 `[no credentials while doing credssp]`：配置账号从没交给 acceptor（`docs/COMPAT-VERIFY.md` §8 F3）。mstsc 侧报「此计算机无法连接到远程计算机。」 |
| 画面显示 | **未验证** | 服务端确认在编码下发位图，但本机抓不到 mstsc 绘制窗口的像素（全 0），没有直接证据 |
| 剪贴板、音频、多显示器、RemoteApp、动态分辨率、EGFX | 未验证 | 会话活不到能验证的时候 |

一句话：**第三方客户端目前没有任何一条路径能完成一次可用会话，三个失败点都在服务端一侧**，可定位、可修。

## 2. 复现入口

```powershell
# 证书：导入本机受信任根（关 TLS 那条路已判定不可用）
certutil -addstore -f Root <tls.dir>\server.crt
# 服务端（窗口模式采集：capture.window_title 指向一个存在的有标题窗口）
rusttsc-server.exe --config <cfg>.json --foreground --log-level debug --log-file <log>
# 客户端
mstsc /v:127.0.0.1:39990
```

服务端日志里认两件事：`session accepted` 之后的阶段链，以及 `handshake deadline exceeded before ready`。
注意 `frames=` / `bytes=` 是**进程累计值**（`crates/rusttsc-server/src/codec.rs:87-110`），
要判定某次会话发了多少帧，取相邻两条 `session closed` 的差。
