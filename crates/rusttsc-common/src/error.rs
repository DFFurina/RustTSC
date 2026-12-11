//! 公共错误类型。

use core::fmt;

/// 公共错误。
#[derive(Debug, thiserror::Error)]
pub enum CommonError {
    /// 数据不足，需要 need 字节但只有 have。
    #[error("truncated buffer: need {need} bytes, have {have} at offset {offset}")]
    Truncated {
        need: usize,
        have: usize,
        offset: usize,
    },

    /// 字段取值越界。
    #[error("invalid {field}: {value} (allowed {allowed})")]
    InvalidField {
        field: &'static str,
        value: i64,
        allowed: &'static str,
    },

    /// 尺寸为零。
    #[error("zero-sized {what}")]
    ZeroSize { what: &'static str },

    /// 尺寸超出上限。
    #[error("{what} too large: {value} > {max}")]
    TooLarge {
        what: &'static str,
        value: usize,
        max: usize,
    },

    /// 帧池已满且无可复用帧。
    #[error("frame pool exhausted: cap {cap}")]
    PoolExhausted { cap: usize },

    /// 不支持的像素格式。
    #[error("unsupported pixel format {fmt}")]
    UnsupportedFormat { fmt: &'static str },
}

impl CommonError {
    /// 构造截断错误。
    pub fn trunc(need: usize, have: usize, offset: usize) -> Self {
        Self::Truncated { need, have, offset }
    }

    /// 构造字段越界错误。
    pub fn field(field: &'static str, value: i64, allowed: &'static str) -> Self {
        Self::InvalidField {
            field,
            value,
            allowed,
        }
    }
}

/// 公共结果类型。
pub type Result<T> = core::result::Result<T, CommonError>;

/// 让 `Size`/`Rect` 也能参与 `?` 链。
impl From<CommonError> for std::io::Error {
    fn from(e: CommonError) -> Self {
        std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string())
    }
}

/// 用于把错误类型在日志里打成一行。
pub struct OneLine<'a, E: fmt::Display>(pub &'a E);

impl<E: fmt::Display> fmt::Display for OneLine<'_, E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trunc_message_has_offsets() {
        let e = CommonError::trunc(16, 4, 32);
        assert!(e.to_string().contains("offset 32"));
    }

    #[test]
    fn field_error_reports_allowed() {
        let e = CommonError::field("colorDepth", 64, "8/15/16/24/32");
        assert!(e.to_string().contains("8/15/16/24/32"));
    }
}
