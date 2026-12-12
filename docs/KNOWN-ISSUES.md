# 已知问题

作者：DFFurina

按 [AGENTS.md](../AGENTS.md) 的约定，已知问题一律登记在这里，不静默丢弃。
每条给出：现象 / 影响 / 现状处理 / 待办。修掉后从本文件删除，改动落在对应 crate。

---

## 1 协议层

### 1.1 `connect_initial_len` 的长度公式与实写不一致

- **现象**：`crates/rusttsc-pdu/src/mcs.rs` 的 `connect_initial_len()` 是**纯长度预估**函数，
  但按它算出的长度比 `write_connect_initial()` 实际写入的字节数**少 3 字节**。
  差异出在 `UPWARD_FLAG` 与域参数的 BER 长度记账方式上：公式按「域参数的 BER 长度字段」
  记 1 字节，实写在特定长度区间内会写 2 字节。
- **影响**：调用方若直接用公式开缓冲，会少 3 字节；目前测试里用
  `connect_initial_len(bn) + 16` 留了余量才没暴露。
- **现状处理**：`mcs.rs` 的 round-trip 测试改为**锁住实写长度**（`w.finish()` 的返回值），
  保证长度字段与内容自洽；公式暂时只当上界用，并留了醒目注释。
- **待办**：把公式改成与 `write_connect_initial` 同一套 BER 记账（或直接从实写结果回填长度字段），
  然后删掉测试里的 `+ 16` 余量与那条注释。**这是协议正确性问题，应优先修。**

### 1.2 FIPS 密钥扩展与规范示例不自洽

- **现象**：MS-RDPBCGR 5.3.5.2 描述 FIPS 140-1 的 3DES 密钥扩展（内容位取 key 字节高 7 bit、
  校验位在 bit 0），但**同一节的 5 字节示例与文字推导互相矛盾**：示例某字节给 `0x51`，
  按文字推导应是 `0xA2`。
- **影响**：FIPS 模式下与服务端协商出的 3DES 密钥可能与 Windows 实现不一致，
  导致 FIPS 会话无法解密。
- **现状处理**：`crates/rusttsc-crypto/src/derive.rs` 的 `expand_odd_parity()` **按规范文字**实现
  （而非按示例），并保证 192 位密钥每字节奇校验；已用三个单测锁住文字语义
  （保留内容位、第 21 字节镜像首字节、奇校验成立）。
- **待办**：找一台开启 FIPS 策略的 Windows Server 实测握手，确认按文字实现的密钥能被服务端接受。
  在实测前，**FIPS 路径不视为已验证**。

---

## 2 配置与兼容层

### 2.1 `.rdp` 签名：6 项「未证实」键

`crates/rusttsc-cfg/src/sign.rs` 的 `PROTECTED_KEYS` 是按公开实现与样本显示名表重建的
保护设置白名单。其中 6 项**已保留解析，但签名/校验行为未证实**：

| 键 | 未证实的点 |
| --- | --- |
| `disableremoteappcapscheck` | 键本身是否存在；若存在，是否进保护表 |
| `autoreconnect max retries` | 键名大小写与空格形式；是否进保护表 |
| `remoteprogramflags` | 键是否存在；语义与取值 |
| `pinconnectionbar` | 键是否存在；是否进保护表 |
| RD Gateway 的两条策略（server address / auth method） | ADMX 表中留空，独立注册表值名未知 |
| `use multimon` / `selectedmonitors` 在 Win7/Win8 的支持粒度 | 老客户端是否认这些键 |

处理原则：**解析器全部接受这些键**（读进 `RdpKey` 或落进未识别键表，不报错、不丢行），
但**不把它们当作签名保护范围**——即不进 `PROTECTED_KEYS`。
风险是：若真实 mstsc 把它们纳入签名，则本实现对含这些键的已签名 `.rdp` 会算出不同的
signscope 从而验签失败。风险方向是「拒签」而非「误放行」，可接受。
这 6 项在逆向侧同样未证实，见 [docs/re/INDEX.md](re/INDEX.md) 的未证实清单。

`crates/rusttsc-cfg/COMPAT.md` 的「已知问题」段有同样的标注。

### 2.2 `TrustedCertThumbprints` 判定结果的语义映射未逐条证实

7 个枚举名（`ALLOW` / `BLOCK` / `PROMPT` / `UNSIGNED` / `BLOCKED` / `USER` / `THIRD_PARTY`）
已从样本确认，但「哪种策略组合落到哪个值」未逐条实测。
现状：`sign.rs` 的 `decide()` / `decide_unsigned()` 按最合理的推断实现，
三个策略值 × 指纹命中的组合有单测覆盖，但**没有与真机 mstsc 对拍**。
待办：搭一个可信指纹环境逐条比对。

---

## 3 实现完整度

### 3.0 动态分辨率：重激活链路已验证，但「跟着窗口变」的语义仍未复核

- **现象**：动态分辨率改尺寸走的是 RDP 的 Deactivation-Reactivation。这条链路本身
  已经跑通（见 [docs/VERIFICATION.md](VERIFICATION.md) 第 19 节，30 s 会话里完成了一次
  800x600 → 640x861），但**「拖动窗口 → 远端分辨率跟着每一步变」没有单独复核**：
  实测里窗口请求 2560x1600、服务端因为「不放大」给了 640x861，两边并不相等，
  无法从一次重激活推断出「跟着变」。
- **影响**：用户拖窗口时远端是否真的按预期一路跟随，目前只能说「链路通」，
  不能说「效果对」。
- **现状处理**：链路侧的两处 bug（客户端把重激活的 PDU 丢给 `ActiveStage`；
  服务端 `updates()` 只能订阅一次）已修，并各有一条单测锁住状态机契约。
- **待办**：让采集窗口在一个区间内逐步变大，每一步读服务端日志的
  `desktop size negotiated`，确认远端尺寸逐级跟随；以及多显示器与重激活期间的
  剪贴板/音频通道连通性。

### 3.1 仍是空壳或只到骨架的 crate

`docs/ARCHITECTURE.md` 的分层里，以下部分尚未达到可用状态。
「行数」按 `src` 下全部 `.rs` 统计（含注释与单测），仅供参考。

| crate | 状态 | 说明 |
| --- | --- | --- |
| `rusttsc-gui` | **空壳** | `lib.rs` 仅 12 行、`main.rs` 仅 3 行。`dirty.rs`/`pixfmt.rs`/`simd.rs`/`geom.rs` 是渲染工具函数，尚无窗口、无事件循环、无纹理上传。整个 GUI 客户端尚未开始。 |
| `rusttsc-client` | **骨架** | 传输（`tcp.rs`/`transport.rs`）与事件（`events.rs`）有实现；会话驱动主循环未接入 `rusttsc-core` 的状态机。 |
| `rusttsc-platform` | **骨架** | 剪贴板（Windows/Unix）与 Windows 凭据库有实现；音频、显示枚举、电源多半是 `stub.rs` 的占位实现。Android 分支只有一个 `mod.rs`。 |
| `rusttsc-server` | **部分** | 有实际代码（捕获、编码、剪贴板、TLS、NLA、服务化），但只覆盖 Windows，且未经真实客户端对拍；`selftest.rs` 是自测框架。 |

已实现的 crate：`rusttsc-common`、`rusttsc-pdu`、`rusttsc-crypto`、`rusttsc-cfg`、
`rusttsc-security`、`rusttsc-net`。`rusttsc-graphics` 与 `rusttsc-core`、
`rusttsc-platform` 属部分实现（各自有可用模块，也有缺口）。

### 3.2 `rusttsc-crypto` 的 TLS 适配 feature 未实现

`Cargo.toml` 里有 `tls-rustls` / `tls-native` 两个 feature，默认关闭，**代码里没有对应实现**。
证书校验的传输层绑定目前落在 `rusttsc-net`（它直接用 rustls）。
缺口：需要在 crypto 侧统一接管 TLS 时可补。
详见 [docs/stack/INDEX.md](stack/INDEX.md) 的「crypto TLS feature 的现状」。

### 3.3 `rusttsc-security` 的平台凭据库后端只有 trait + 桩

Windows Credential Manager / macOS Keychain / Linux Secret Service 三个适配**接口已定死**
（`PlatformCredentialStore`），但实现一律是 `PlatformStub`，所有操作返回
`PlatformUnavailable`。当前唯一的可用实现是纯内存 `MemoryVault` 与加密落盘的
`EncryptedFileVault`。待办：按平台接 `CredWriteW`/`SecItemAdd`/D-Bus Secret Service。
`security-framework` 与 `secret-service` 已写进 `[target.'cfg(...)'.dependencies]`，
接入时不需要改依赖清单。

### 3.4 `rusttsc-security` 的内存锁在 Windows 上只能锁住已提交页

`VirtualLock` 受进程工作集配额限制，配额不足时返回 `ERROR_WORKING_SET_QUOTA`。
按设计这是**可降级**情况：`lock_region` 返回 `Ok(false)` 并记 warn，不中断。
非 Linux 目标没有等价的「查询是否已锁定」公开接口，`is_locked()` 在 Windows/macOS 上
是保守值（`len > 0`），**不能当作安全断言**，只用于诊断。

---

## 4 构建与 CI

### 4.1 本地全量 `--workspace` 构建慢

release profile 是 `lto = "fat"` + `codegen-units = 1`，全仓库 release 构建耗时很长。
开发时请只 `-p <单个 crate>`；正式产物走 CI（见 [docs/BUILD.md](BUILD.md)）。
另外多个 agent 并行时会抢 `target-dir` 的文件锁，症状是 `Blocking waiting for file lock`。

### 4.2 `docs/proto/_raw/` 不入库

官方规范原件约 200 个文件、70 MB，已从版本库移除（保留在工作目录）。
重新获取步骤见 [docs/proto/README.md](proto/README.md)。
注意：`.gitignore` 对**已跟踪**文件无效，所以除了加规则还必须执行过一次
`git rm -r --cached docs/proto/_raw`。

### 4.3 【已修】`dxgi_probe` 里凭空造 `IDXGIAdapter` 引用导致访问违例

- **现象**：`cargo test -p rusttsc-server --lib` 在这台机器上退出码
  `0xc0000005 STATUS_ACCESS_VIOLATION`。**看起来偶发**（release 下有时全过），
  **实际是确定性的**：debug 下 3/3 必崩。
- **为什么一开始误判成"环境问题"**：`rusttsc-server` 的原生测试共用 `test_support::lock()`，
  **第一个崩掉后面的就都不跑**，所以崩溃的那个测试名字压根不出现在输出里，
  只能看到"跑到第 1025 个测试时挂掉"。逐个单跑才发现是
  `win::capture_win::tests::dxgi_probe_error_names_the_adapter` 一个测试。
- **根因**：`dxgi_probe` 里写了
  `let ad_ref: &IDXGIAdapter = &*(ad.as_raw() as *const IDXGIAdapter);`——
  **凭空造引用、不增引用计数、不查 IID**。`IDXGIAdapter1` 与 `IDXGIAdapter` 只共享
  IUnknown 的三个方法，vtable 索引对不上就是 UB。
- **修法**：改用 `Interface::cast`（真正的 `QueryInterface`）。同一个文件下面两行
  本来就用这个正确写法拿 `IDXGIOutput1`。
- **验证**：改后那个测试通过，整个 crate 88/88 连跑 3 次绿，**全工作区 1121 个测试
  连跑 3 次绿**——改之前每次 debug 跑都必崩。
- **教训记在这里**：这条最初被写成"不是本次改动引入的环境问题"，是**错的**。
  `git stash` 后不复现，是因为那次 stash 后跑的是**另一个** target，并没有真正跑到
  这个测试。**用"stash 后不崩"来证明既有问题，必须先确认 stash 后的运行真的覆盖了那个测试。**

---

## 5 已修（保留记录，供回溯）

| 问题 | 修法 | 位置 |
| --- | --- | --- |
| `crates/rusttsc-cfg/src/sign.rs` 从未被编译（`lib.rs` 未声明） | 挂上 `pub mod sign;` 并导出公开项；补 `SignError` 的 `Clone`、`rsa::pkcs1` trait 导入、`rand` dev-dependency、`test_support` 子模块 | `crates/rusttsc-cfg/src/{lib.rs,sign.rs,sign/test_support.rs}` |
| `signscope` 被全量去空白，显示名里的空格被删导致验签恒失败 | 只 `trim()`，不再 `strip_whitespace`；`strip_whitespace` 仅用于 base64 值 | `crates/rusttsc-cfg/src/sign.rs` |
| 测试证书的 X.509 版本字段缺 `[0] EXPLICIT` 包裹，后续字段整体错位 | 写成 `A0 03 02 01 02` | `crates/rusttsc-cfg/src/sign/test_support.rs` |
| `x509_issuer_and_serial` / `x509_spki` / `x509_subject` 在真实证书上字段推进错位 | 改用显式偏移遍历（`der_tlv` + `tbs_body`） | `crates/rusttsc-cfg/src/sign.rs` |
| `decide_allows_trusted_thumbprint` 漏 `#[test]` 属性，从未运行 | 补属性 | `crates/rusttsc-cfg/src/sign.rs` |
| `RdpFile` 有固有 `to_string` 却无 `Display`（Clippy `inherent_to_string`） | 实现 `Display`，固有方法改名 `to_text` | `crates/rusttsc-cfg/src/rdpfile.rs` |
| 动态分辨率触发重激活时，客户端把 `ServerDemandActive` 丢给 `ActiveStage`，`decode error` 直接把会话判死（约 250 ms 静默终止） | 读循环加 `RxState::Live / Reactivating`，重激活期间用 `ConnectionActivationFactory` 的序列把能力协商跑完，再把新尺寸交给 `DecodedImage` | `crates/rusttsc-net/src/session.rs` |
| 重激活重跑 `client_loop` 时 `SessionDisplay::updates()` 第二次调用报 `capture subscription already taken` | 去掉 `sub.take()`，每次 `hub.subscribe()` | `crates/rusttsc-server/src/session.rs` |
