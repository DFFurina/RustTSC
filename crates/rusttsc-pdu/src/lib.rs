//! RDP 协议数据单元编解码（无 IO）。
//!
//! 作者：DFFurina
//!
//! 约定：
//! - `parse` 只吃 `&[u8]` 或读写游标，变长字段以借用切片返回，不分配。
//! - `write` 写进调用方给的 `&mut [u8]`，配 `wire_len()` 先算长度。
//! - 所有长度字段在访问前校验，越界一律 `PduError::Truncated`。

pub mod channel;
pub mod cursor;
pub mod disp;
pub mod error;
pub mod gcc;
pub mod mcs;
pub mod tpkt;
pub mod x224;

pub use cursor::{Reader, Writer};
pub use error::{PduError, Result};

#[cfg(test)]
mod tests {
    /// 冒烟：crate 可链接。
    #[test]
    fn smoke() {
        assert_eq!(crate::tpkt::TPKT_VERSION, 3);
    }
}
