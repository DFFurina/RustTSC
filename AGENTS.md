# RustTSC 开发约定

给在本仓库里干活的 AI 与人类看的硬约束。违反这些约定的改动会被退回。

## 目标

Rust 重写的远程桌面协议（RDP）实现，替代并超越 mstsc：跨平台、启动快、流畅、省流、省占用、安全。

- 客户端：Windows / macOS / Linux / Android，x86 与 x64 都要能编。
- 服务端：仅 Windows。
- 协议：RDP（MS-RDPBCGR 协议族）。
- 作者署名：DFFurina。

## 代码风格

- **最小干预**：只做必要改动，不重构、不美化、不替别人收拾格式。
- 命名短：`totF` `tgt_w` `curr` `cnt` `stCol`，循环变量 `i/j/x/t/idx`。
- 注释用中文，只说明「这是什么 / 怎么用」，不写长段「为什么」。函数要有文档注释。
- 改动处标明来源，例如 `// PR#105 @reviewer 的改动`。
- 日志与报错的**正文用英文**，注释用中文。**不写 emoji**。
- 模块化放在**文件/包**层面，单个函数不要拆，不为两行代码造抽象层或类。
- 错误处理：打日志为主，必要时直接 `raise`/`return Err`。禁止裸 `except` / `unwrap()` 吞异常。
- 不写装饰性 banner、不写「温馨提示」式补救建议、不写自动生成注释。

## 架构约束

- 分层严格：`pdu`（协议编解码，无 IO）→ `crypto` → `graphics` → `core`（会话状态机）→ `client`/`server` → `cli`/`gui`。
- 协议层不依赖任何 IO 运行时，方便 fuzz 与单元测试。
- 平台相关代码只在 `rusttsc-platform` 与 `rusttsc-gui` 里出现，用 `#[cfg(target_os)]` 隔离。
- 性能关键路径（解码、像素拷贝、缩放）不许有堆分配与锁；用 `&mut [u8]` 的零拷贝接口。
- 任何「安全」相关的开关都必须默认开启最严：证书校验默认 `strict`，NLA 默认允许，凭据落地默认关闭。

## 测试

- 协议编解码必须有 round-trip 单测。
- 每个 `crates/*/src` 至少有一个 `#[cfg(test)] mod tests`。
- 交付前 `cargo test --workspace` 与 `cargo clippy --workspace -- -D warnings` 必须通过。

## 已知问题

记录在 `docs/KNOWN-ISSUES.md`，不要静默丢。

## 提交

- 除非明确要求，不主动 `git commit` / `git push`。
- 提交信息：`<模块>: <动词> <对象>`，例如 `pdu: add fastpath bitmap update decoder`。
