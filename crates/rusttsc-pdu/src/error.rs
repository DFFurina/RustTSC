//! PDU 编解码错误类型。

use thiserror::Error;

/// 编解码错误。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PduError {
    /// 输入数据不足，`offset` 是出错时的读游标位置。
    #[error("truncated: need {need} byte(s), have {have}, at offset {offset}")]
    Truncated {
        /// 本次访问需要的字节数。
        need: usize,
        /// 实际剩余字节数。
        have: usize,
        /// 出错位置的偏移。
        offset: usize,
    },
    /// 长度字段与数据不一致。
    #[error("bad length field: {0}")]
    BadLength(usize),
    /// 字段取值非法。
    #[error("bad field: {0}")]
    BadField(&'static str),
    /// 类型号未知或不支持。
    #[error("unsupported type: {0}")]
    Unsupported(&'static str),
    /// 输出缓冲不足。
    #[error("output buffer too small: need {need} byte(s), have {have}")]
    OutputTooSmall {
        /// 需要的字节数。
        need: usize,
        /// 提供的字节数。
        have: usize,
    },
    /// 变长字段长度超过规范上限。
    #[error("field too long: {0}")]
    FieldTooLong(&'static str),
}

/// 读游标的简写结果类型。
pub type Result<T> = core::result::Result<T, PduError>;
