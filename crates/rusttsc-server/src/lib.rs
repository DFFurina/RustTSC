//! Windows 端 RDP 服务端。
//!
//! 分层：`config`/`error` 打底 → `capture` 采屏 → `codec` 编码策略 → `input` 注入
//! → `tls`/`logon`/`auth`/`nla` 安全 → `handshake` 连接序列 → `session`/`listener` 会话管理
//! → `audio`/`clip` 重定向 → `service` 服务模式。
//!
//! 无 GPU 约束：采集只走 GDI（Desktop Duplication 仅作可选加速，探测失败自动回退），
//! 编码只走 CPU；无人操作时不采帧、不编码。

// 配置与测试里逐字段赋值比一次性构造更清楚，关掉这条风格 lint。
#![allow(clippy::field_reassign_with_default)]

pub mod audio;
pub mod auth;
pub mod caps;
pub mod capture;
pub mod clip;
pub mod codec;
pub mod config;
pub mod error;
pub mod handshake;
pub mod input;
pub mod listener;
pub mod logon;
pub mod nla;
pub mod selftest;
pub mod service;
pub mod session;
#[cfg(test)]
mod test_support;

/// 计数分配器只在测试期编译（见该文件头的说明与下面的 `COUNTING_ALLOC`）。
#[cfg(test)]
mod test_alloc;
pub mod tls;

pub use config::Config;
pub use error::{Result, ServerError};

/// 日志与审计里用的名字。
pub const NAME: &str = "rusttsc-server";

/// 测试期挂上计数分配器，让「热路径零分配」这条断言有真数字（判据见 `capture::RectScratch` 的单测）。
#[cfg(test)]
#[global_allocator]
pub static COUNTING_ALLOC: test_alloc::CountingAlloc = test_alloc::CountingAlloc;

/// Windows API 封装。unsafe 只出现在 `win/` 下的文件里，每个文件头写明原因。
#[cfg(windows)]
pub mod win;

#[cfg(test)]
mod tests {
    #[test]
    fn crate_compiles() {
        assert_eq!(super::NAME, "rusttsc-server");
    }
}
