//! X.224 连接请求/确认与 RDP 协商数据。

use crate::cursor::{Reader, Writer};
use crate::error::{PduError, Result};

/// X.224 TPDU 类型：连接请求。
pub const X224_TPDU_CR: u8 = 0xE0;
/// X.224 TPDU 类型：连接确认。
pub const X224_TPDU_CC: u8 = 0xD0;
/// X.224 TPDU 类型：断开请求。
pub const X224_TPDU_DR: u8 = 0x80;
/// X.224 TPDU 类型：数据。
pub const X224_TPDU_DT: u8 = 0xF0;

/// 协商数据里的类型号。
pub const RDP_NEG_TYPE_REQ: u8 = 0x01;
/// RDP 协商响应。
pub const RDP_NEG_TYPE_RSP: u8 = 0x02;
/// RDP 协商失败。
pub const RDP_NEG_TYPE_FAILURE: u8 = 0x03;
/// RDP 关联信息。
pub const RDP_NEG_TYPE_CORRELATION_INFO: u8 = 0x06;

/// RDP 协商请求/响应数据块长度。
pub const RDP_NEG_DATA_LEN: u16 = 0x0008;

bitflags::bitflags! {
    /// RDP 协商的协议标志。
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct ProtocolFlags: u32 {
        /// 标准 RDP 安全。
        const RDP = 0x0000_0000;
        /// TLS。
        const SSL = 0x0000_0001;
        /// CredSSP / NLA。
        const HYBRID = 0x0000_0002;
        /// RDSTLS。
        const RDSTLS = 0x0000_0004;
        /// CredSSP 带 Early User Authorization。
        const HYBRID_EX = 0x0000_0008;
        /// Remote Desktop Services 会话。
        const RDSAAD = 0x0000_0010;
    }
}

impl ProtocolFlags {
    /// 规范名，用于日志。
    pub const fn name(self) -> &'static str {
        match self.bits() {
            0x0000_0000 => "PROTOCOL_RDP",
            0x0000_0001 => "PROTOCOL_SSL",
            0x0000_0002 => "PROTOCOL_HYBRID",
            0x0000_0004 => "PROTOCOL_RDSTLS",
            0x0000_0008 => "PROTOCOL_HYBRID_EX",
            _ => "PROTOCOL_UNKNOWN",
        }
    }
}

/// X.224 连接请求 / 连接确认固定头。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct X224Cf {
    /// 长度指示符，不含本字节。
    pub li: u8,
    /// TPDU 类型，0xE0 为 CR，0xD0 为 CC。
    pub code: u8,
    /// 目标引用。
    pub dst_ref: u16,
    /// 源引用。
    pub src_ref: u16,
    /// 协议类选项，固定 0x00。
    pub class: u8,
}

impl X224Cf {
    /// 构造一个连接请求头，`neg_len` 是尾部协商数据长度。
    pub const fn new(code: u8, neg_len: usize) -> Self {
        Self {
            li: (6 + neg_len) as u8,
            code,
            dst_ref: 0,
            src_ref: 0,
            class: 0,
        }
    }

    /// 编码长度。
    pub const fn wire_len(&self) -> usize {
        7
    }

    /// 从读游标解析。
    pub fn parse(r: &mut Reader<'_>) -> Result<Self> {
        let li = r.u8()?;
        let code = r.u8()?;
        if code != X224_TPDU_CR && code != X224_TPDU_CC && code != X224_TPDU_DR {
            return Err(PduError::Unsupported("x224.tpdu_type"));
        }
        let dst_ref = r.u16le()?;
        let src_ref = r.u16le()?;
        let class = r.u8()?;
        Ok(Self {
            li,
            code,
            dst_ref,
            src_ref,
            class,
        })
    }

    /// 写入。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        w.u8(self.li)?;
        w.u8(self.code)?;
        w.u16le(self.dst_ref)?;
        w.u16le(self.src_ref)?;
        w.u8(self.class)
    }
}

/// X.224 数据 TPDU 头（MCS 数据走这里）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct X224Dt {
    /// 长度指示符，固定 2。
    pub li: u8,
    /// TPDU 类型，固定 0xF0。
    pub code: u8,
    /// 末尾标志，固定 0x80。
    pub eot: u8,
}

impl X224Dt {
    /// 默认头。
    pub const fn new() -> Self {
        Self {
            li: 2,
            code: X224_TPDU_DT,
            eot: 0x80,
        }
    }

    /// 编码长度。
    pub const fn wire_len(&self) -> usize {
        3
    }

    /// 解析。
    pub fn parse(r: &mut Reader<'_>) -> Result<Self> {
        let li = r.u8()?;
        let code = r.u8()?;
        if code != X224_TPDU_DT {
            return Err(PduError::Unsupported("x224.dt_type"));
        }
        let eot = r.u8()?;
        Ok(Self { li, code, eot })
    }

    /// 写入。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        w.u8(self.li)?;
        w.u8(self.code)?;
        w.u8(self.eot)
    }
}

impl Default for X224Dt {
    fn default() -> Self {
        Self::new()
    }
}

/// RDP 协商请求（RDP_NEG_REQ）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RdpNegReq {
    /// 标志，固定 0x00。
    pub flags: u8,
    /// 请求的协议位。
    pub requested_protocols: ProtocolFlags,
}

impl RdpNegReq {
    /// 构造。
    pub const fn new(requested_protocols: ProtocolFlags) -> Self {
        Self {
            flags: 0,
            requested_protocols,
        }
    }

    /// 编码长度。
    pub const fn wire_len(&self) -> usize {
        8
    }

    /// 解析。`r` 应位于协商数据起始。
    pub fn parse(r: &mut Reader<'_>) -> Result<Self> {
        let t = r.u8()?;
        if t != RDP_NEG_TYPE_REQ {
            return Err(PduError::Unsupported("rdp_neg_req.type"));
        }
        let flags = r.u8()?;
        let len = r.u16le()?;
        if len != RDP_NEG_DATA_LEN {
            return Err(PduError::BadLength(len as usize));
        }
        let requested_protocols = ProtocolFlags::from_bits_truncate(r.u32le()?);
        Ok(Self {
            flags,
            requested_protocols,
        })
    }

    /// 写入。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        w.u8(RDP_NEG_TYPE_REQ)?;
        w.u8(self.flags)?;
        w.u16le(RDP_NEG_DATA_LEN)?;
        w.u32le(self.requested_protocols.bits())
    }
}

/// RDP 协商响应（RDP_NEG_RSP）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RdpNegRsp {
    /// 标志，0x00 或 EXTENDED_CLIENT_DATA_SUPPORTED 等。
    pub flags: u8,
    /// 服务端选定的协议。
    pub selected_protocol: ProtocolFlags,
}

impl RdpNegRsp {
    /// 编码长度。
    pub const fn wire_len(&self) -> usize {
        8
    }

    /// 解析。
    pub fn parse(r: &mut Reader<'_>) -> Result<Self> {
        let t = r.u8()?;
        if t != RDP_NEG_TYPE_RSP {
            return Err(PduError::Unsupported("rdp_neg_rsp.type"));
        }
        let flags = r.u8()?;
        let len = r.u16le()?;
        if len != RDP_NEG_DATA_LEN {
            return Err(PduError::BadLength(len as usize));
        }
        let selected_protocol = ProtocolFlags::from_bits_truncate(r.u32le()?);
        Ok(Self {
            flags,
            selected_protocol,
        })
    }

    /// 写入。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        w.u8(RDP_NEG_TYPE_RSP)?;
        w.u8(self.flags)?;
        w.u16le(RDP_NEG_DATA_LEN)?;
        w.u32le(self.selected_protocol.bits())
    }
}

/// RDP 协商失败（RDP_NEG_FAILURE）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RdpNegFailure {
    /// 标志。
    pub flags: u8,
    /// 失败码。
    pub failure_code: u32,
}

/// 失败码常量。
pub mod neg_failure {
    /// 服务端要求标准 RDP 安全。
    pub const SSL_REQUIRED_BY_SERVER: u32 = 0x0000_0001;
    /// 服务端不允许标准 RDP 安全。
    pub const SSL_NOT_ALLOWED_BY_SERVER: u32 = 0x0000_0002;
    /// 服务端要求 NLA。
    pub const SSL_CERT_NOT_ON_SERVER: u32 = 0x0000_0003;
    /// 不一致的标志。
    pub const INCONSISTENT_FLAGS: u32 = 0x0000_0004;
    /// 服务端要求 NLA 且不允许降级。
    pub const HYBRID_REQUIRED_BY_SERVER: u32 = 0x0000_0005;
    /// 服务端要求 SSL 且不允许降级。
    pub const SSL_WITH_USER_AUTH_REQUIRED_BY_SERVER: u32 = 0x0000_0006;
}

impl RdpNegFailure {
    /// 编码长度。
    pub const fn wire_len(&self) -> usize {
        8
    }

    /// 解析。
    pub fn parse(r: &mut Reader<'_>) -> Result<Self> {
        let t = r.u8()?;
        if t != RDP_NEG_TYPE_FAILURE {
            return Err(PduError::Unsupported("rdp_neg_failure.type"));
        }
        let flags = r.u8()?;
        let len = r.u16le()?;
        if len != RDP_NEG_DATA_LEN {
            return Err(PduError::BadLength(len as usize));
        }
        let failure_code = r.u32le()?;
        Ok(Self {
            flags,
            failure_code,
        })
    }

    /// 写入。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        w.u8(RDP_NEG_TYPE_FAILURE)?;
        w.u8(self.flags)?;
        w.u16le(RDP_NEG_DATA_LEN)?;
        w.u32le(self.failure_code)
    }
}

/// 连接请求/确认里可选的协商数据。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NegData {
    /// 请求。
    Req(RdpNegReq),
    /// 响应。
    Rsp(RdpNegRsp),
    /// 失败。
    Failure(RdpNegFailure),
}

impl NegData {
    /// 编码长度。
    pub const fn wire_len(&self) -> usize {
        8
    }

    /// 写入。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        match self {
            Self::Req(v) => v.write(w),
            Self::Rsp(v) => v.write(w),
            Self::Failure(v) => v.write(w),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cr_header_roundtrip() {
        let h = X224Cf::new(X224_TPDU_CR, 8);
        assert_eq!(h.li, 14);
        let mut buf = [0u8; 7];
        let mut w = Writer::new(&mut buf);
        h.write(&mut w).unwrap();
        assert_eq!(w.finish(), 7);
        assert_eq!(buf, [0x0E, 0xE0, 0x00, 0x00, 0x00, 0x00, 0x00]);
        let mut r = Reader::new(&buf);
        assert_eq!(X224Cf::parse(&mut r).unwrap(), h);
    }

    #[test]
    fn neg_req_roundtrip() {
        let n = RdpNegReq::new(ProtocolFlags::SSL | ProtocolFlags::HYBRID);
        let mut buf = [0u8; 8];
        let mut w = Writer::new(&mut buf);
        n.write(&mut w).unwrap();
        assert_eq!(buf, [0x01, 0x00, 0x08, 0x00, 0x03, 0x00, 0x00, 0x00]);
        let mut r = Reader::new(&buf);
        assert_eq!(RdpNegReq::parse(&mut r).unwrap(), n);
    }

    #[test]
    fn neg_rsp_roundtrip() {
        let n = RdpNegRsp {
            flags: 0,
            selected_protocol: ProtocolFlags::HYBRID,
        };
        let mut buf = [0u8; 8];
        let mut w = Writer::new(&mut buf);
        n.write(&mut w).unwrap();
        assert_eq!(buf, [0x02, 0x00, 0x08, 0x00, 0x02, 0x00, 0x00, 0x00]);
        let mut r = Reader::new(&buf);
        assert_eq!(RdpNegRsp::parse(&mut r).unwrap(), n);
    }

    #[test]
    fn dt_header() {
        let h = X224Dt::new();
        let mut buf = [0u8; 3];
        let mut w = Writer::new(&mut buf);
        h.write(&mut w).unwrap();
        assert_eq!(buf, [0x02, 0xF0, 0x80]);
        let mut r = Reader::new(&buf);
        assert_eq!(X224Dt::parse(&mut r).unwrap(), h);
    }

    #[test]
    fn neg_failure_roundtrip() {
        let n = RdpNegFailure {
            flags: 0,
            failure_code: neg_failure::HYBRID_REQUIRED_BY_SERVER,
        };
        let mut buf = [0u8; 8];
        let mut w = Writer::new(&mut buf);
        n.write(&mut w).unwrap();
        let mut r = Reader::new(&buf);
        assert_eq!(RdpNegFailure::parse(&mut r).unwrap(), n);
    }
}
