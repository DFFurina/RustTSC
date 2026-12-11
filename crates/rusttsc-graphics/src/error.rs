//! graphics 层错误类型。
//!
//! 所有解码器返回本类型，调用方按变体决定是丢帧还是断连。
//! 正文用英文，便于日志检索。

use core::fmt;

/// graphics 层错误。
#[derive(Debug, thiserror::Error)]
pub enum GfxError {
    /// 输入不足。
    #[error("truncated input: need {need} bytes, have {have}")]
    Truncated { need: usize, have: usize },

    /// 字段取值非法。
    #[error("invalid {field}: {reason}")]
    InvalidField {
        field: &'static str,
        reason: &'static str,
    },

    /// 不支持的格式/编码。
    #[error("unsupported {what}: 0x{code:04X}")]
    Unsupported { what: &'static str, code: u32 },

    /// 调用方给的输出缓冲装不下。
    #[error("output buffer too small: need {need} bytes, have {have}")]
    OutputTooSmall { need: usize, have: usize },

    /// RLE 压缩指令非法。
    #[error("bad RLE order code 0x{code:02X}")]
    BadOrderCode { code: u8 },

    /// 位图尺寸为零或越界。
    #[error("bad bitmap size {w}x{h} (max {max})")]
    BadSize { w: u32, h: u32, max: u32 },

    /// 目标矩形越界。
    #[error("rect {x},{y} {w}x{h} out of bounds {bw}x{bh}")]
    OutOfBounds {
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        bw: u32,
        bh: u32,
    },

    /// 缩放参数非法（零尺寸）。
    #[error("bad scale geometry: src {sw}x{sh} -> dst {dw}x{dh}")]
    BadScale { sw: u32, sh: u32, dw: u32, dh: u32 },

    /// Surface Command 缺前置状态（没收到 Create Surface）。
    #[error("surface {sid} not created")]
    NoSurface { sid: u16 },

    /// 渐进式编解码缺 context 或 tile 状态。
    #[error("progressive {what} missing for context {cid}")]
    NoContext { what: &'static str, cid: u32 },

    /// codecId 已识别但本实现未接。
    #[error("codec {name} implemented only up to {stage}")]
    CodecStub {
        name: &'static str,
        stage: &'static str,
    },

    /// RFX/ZGFX 原语失败。
    #[error("rfx decode failed: {reason}")]
    Rfx { reason: &'static str },

    /// NSCodec 原语失败。
    #[error("nscodec decode failed: {reason}")]
    Nsc { reason: &'static str },

    /// JPEG 解压失败。
    #[error("jpeg decode failed: {reason}")]
    Jpeg { reason: &'static str },

    /// 依赖 crate 报的错，保留原文。
    #[error("{ctx}: {msg}")]
    Outer { ctx: &'static str, msg: String },
}

impl GfxError {
    /// 构造 Truncated。
    pub fn trunc(need: usize, have: usize) -> Self {
        Self::Truncated { need, have }
    }

    /// 构造 InvalidField。
    pub fn field(field: &'static str, reason: &'static str) -> Self {
        Self::InvalidField { field, reason }
    }

    /// 构造 Unsupported。
    pub fn unsup(what: &'static str, code: u32) -> Self {
        Self::Unsupported { what, code }
    }

    /// 构造 Outer，msg 只在出错路径上分配。
    pub fn outer<E: fmt::Display>(ctx: &'static str, e: E) -> Self {
        Self::Outer {
            ctx,
            msg: e.to_string(),
        }
    }
}

/// graphics 层结果类型。
pub type GfxResult<T> = core::result::Result<T, GfxError>;

/// 让 `rusttsc-common` 的错误能直接 `?` 上来。
impl From<rusttsc_common::error::CommonError> for GfxError {
    fn from(e: rusttsc_common::error::CommonError) -> Self {
        Self::Outer {
            ctx: "common",
            msg: e.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trunc_message_has_counts() {
        let e = GfxError::trunc(64, 8);
        let s = e.to_string();
        assert!(s.contains("64") && s.contains("8"));
    }

    #[test]
    fn field_message_keeps_name() {
        assert!(GfxError::field("blockType", "unknown")
            .to_string()
            .contains("blockType"));
    }

    #[test]
    fn out_of_bounds_reports_both_rects() {
        let e = GfxError::OutOfBounds {
            x: 10,
            y: 0,
            w: 8,
            h: 8,
            bw: 16,
            bh: 16,
        };
        let s = e.to_string();
        assert!(s.contains("16x16"));
    }
}
