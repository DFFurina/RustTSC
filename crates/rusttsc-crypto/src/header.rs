//! 慢路径与快路径的安全头（MS-RDPBCGR 2.2.8.1.1.2 / 2.2.9.1.1.2）。

use crate::error::{CryptoError, Result};

/// 安全标志位（TS_SECURITY_HEADER::flags）。
pub mod flags {
    /// Security Exchange PDU。
    pub const SEC_EXCHANGE_PKT: u16 = 0x0001;
    /// Multitransport 请求。
    pub const SEC_TRANSPORT_REQ: u16 = 0x0002;
    /// Multitransport 响应。
    pub const SEC_TRANSPORT_RSP: u16 = 0x0004;
    /// 数据已加密。
    pub const SEC_ENCRYPT: u16 = 0x0008;
    /// 保留，忽略。
    pub const SEC_RESET_SEQNO: u16 = 0x0010;
    /// 保留，忽略。
    pub const SEC_IGNORE_SEQNO: u16 = 0x0020;
    /// Client Info PDU。
    pub const SEC_INFO_PKT: u16 = 0x0040;
    /// Licensing PDU。
    pub const SEC_LICENSE_PKT: u16 = 0x0080;
    /// 服务端能处理加密的 licensing 包 / 客户端能处理（同值不同方向）。
    pub const SEC_LICENSE_ENCRYPT: u16 = 0x0200;
    /// Standard Security Server Redirection PDU。
    pub const SEC_REDIRECTION_PKT: u16 = 0x0400;
    /// MAC 使用 salted 变体。
    pub const SEC_SECURE_CHECKSUM: u16 = 0x0800;
    /// Auto-Detect Request。
    pub const SEC_AUTODETECT_REQ: u16 = 0x1000;
    /// Auto-Detect Response。
    pub const SEC_AUTODETECT_RSP: u16 = 0x2000;
    /// Heartbeat。
    pub const SEC_HEARTBEAT: u16 = 0x4000;
    /// flagsHi 有效。
    pub const SEC_FLAGSHI_VALID: u16 = 0x8000;
}

/// FIPS 安全头的版本字段。
pub const TSFIPS_VERSION1: u8 = 0x01;
/// FIPS 安全头的长度字段固定值。
pub const TSFIPS_HEADER_LEN: u16 = 0x0010;

/// Basic Security Header（TS_SECURITY_HEADER），4 字节。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BasicHeader {
    /// 标志位。
    pub flags: u16,
    /// 高 16 位保留字段。
    pub flags_hi: u16,
}

impl BasicHeader {
    /// 只带 flags 构造。
    pub fn new(flags: u16) -> Self {
        Self { flags, flags_hi: 0 }
    }

    /// 解析 4 字节。
    pub fn parse(src: &[u8]) -> Result<Self> {
        if src.len() < 4 {
            return Err(CryptoError::trunc("basic security header", 4, src.len()));
        }
        Ok(Self {
            flags: u16::from_le_bytes([src[0], src[1]]),
            flags_hi: u16::from_le_bytes([src[2], src[3]]),
        })
    }

    /// 写入 4 字节。
    pub fn write(&self, dst: &mut Vec<u8>) {
        dst.extend_from_slice(&self.flags.to_le_bytes());
        dst.extend_from_slice(&self.flags_hi.to_le_bytes());
    }

    /// 是否带某个标志。
    pub fn has(&self, flag: u16) -> bool {
        self.flags & flag != 0
    }
}

/// 非 FIPS 安全头（TS_SECURITY_HEADER1），flags + flagsHi + 8 字节 MAC。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NonFipsHeader {
    /// Basic 头。
    pub basic: BasicHeader,
    /// 64 位 MAC。
    pub signature: [u8; 8],
}

impl NonFipsHeader {
    /// 长度。
    pub const LEN: usize = 12;

    /// 解析 12 字节。
    pub fn parse(src: &[u8]) -> Result<Self> {
        if src.len() < Self::LEN {
            return Err(CryptoError::trunc(
                "non-FIPS security header",
                Self::LEN,
                src.len(),
            ));
        }
        let basic = BasicHeader::parse(src)?;
        let mut signature = [0u8; 8];
        signature.copy_from_slice(&src[4..12]);
        Ok(Self { basic, signature })
    }

    /// 写入。
    pub fn write(&self, dst: &mut Vec<u8>) {
        self.basic.write(dst);
        dst.extend_from_slice(&self.signature);
    }
}

/// FIPS 安全头（TS_SECURITY_HEADER2），16 字节。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FipsHeader {
    /// flags。
    pub flags: u16,
    /// flagsHi。
    pub flags_hi: u16,
    /// 头长度，固定 0x0010。
    pub length: u16,
    /// 版本，固定 0x01。
    pub version: u8,
    /// 补齐字节数。
    pub padlen: u8,
    /// 64 位 MAC。
    pub signature: [u8; 8],
}

impl FipsHeader {
    /// 长度。
    pub const LEN: usize = 16;

    /// 构造。
    pub fn new(flags: u16, padlen: u8, signature: [u8; 8]) -> Self {
        Self {
            flags,
            flags_hi: 0,
            length: TSFIPS_HEADER_LEN,
            version: TSFIPS_VERSION1,
            padlen,
            signature,
        }
    }

    /// 解析 16 字节。
    pub fn parse(src: &[u8]) -> Result<Self> {
        if src.len() < Self::LEN {
            return Err(CryptoError::trunc(
                "FIPS security header",
                Self::LEN,
                src.len(),
            ));
        }
        let length = u16::from_le_bytes([src[4], src[5]]);
        if length != TSFIPS_HEADER_LEN {
            return Err(CryptoError::InvalidField {
                field: "FIPS security header length",
                value: length as i64,
                allowed: "0x0010",
            });
        }
        let mut signature = [0u8; 8];
        signature.copy_from_slice(&src[8..16]);
        Ok(Self {
            flags: u16::from_le_bytes([src[0], src[1]]),
            flags_hi: u16::from_le_bytes([src[2], src[3]]),
            length,
            version: src[6],
            padlen: src[7],
            signature,
        })
    }

    /// 写入。
    pub fn write(&self, dst: &mut Vec<u8>) {
        dst.extend_from_slice(&self.flags.to_le_bytes());
        dst.extend_from_slice(&self.flags_hi.to_le_bytes());
        dst.extend_from_slice(&self.length.to_le_bytes());
        dst.push(self.version);
        dst.push(self.padlen);
        dst.extend_from_slice(&self.signature);
    }
}

/// 快路径的输出包头（MS-RDPBCGR 2.2.9.1.1.2.1）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FastPathHeader {
    /// 头部 2 字节。
    pub header: u8,
    /// 长度 2 字节，含安全头。
    pub length: u16,
}

/// 快路径安全标志。
pub mod fp_flags {
    /// 数据已加密（fpOutputHeader）。
    pub const FASTPATH_OUTPUT_ENCRYPTED: u8 = 0x02;
    /// 数据已加密（fpInputHeader）。
    pub const FASTPATH_INPUT_ENCRYPTED: u8 = 0x02;
    /// 使用 salted MAC。
    pub const FASTPATH_OUTPUT_SECURE_CHECKSUM: u8 = 0x01;
}

/// 快路径输出头的 `dataSignature` 长度。
pub const FP_SIGNATURE_LEN: usize = 8;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basic_header_roundtrip() {
        let h = BasicHeader::new(flags::SEC_ENCRYPT | flags::SEC_INFO_PKT);
        let mut buf = Vec::new();
        h.write(&mut buf);
        assert_eq!(buf.len(), 4);
        let back = BasicHeader::parse(&buf).unwrap();
        assert_eq!(back, h);
        assert!(back.has(flags::SEC_ENCRYPT));
        assert!(!back.has(flags::SEC_LICENSE_PKT));
    }

    #[test]
    fn nonfips_header_roundtrip() {
        let h = NonFipsHeader {
            basic: BasicHeader::new(flags::SEC_ENCRYPT | flags::SEC_SECURE_CHECKSUM),
            signature: [0xAB; 8],
        };
        let mut buf = Vec::new();
        h.write(&mut buf);
        assert_eq!(buf.len(), NonFipsHeader::LEN);
        assert_eq!(NonFipsHeader::parse(&buf).unwrap(), h);
    }

    #[test]
    fn fips_header_roundtrip() {
        let h = FipsHeader::new(flags::SEC_ENCRYPT, 3, [0xCD; 8]);
        let mut buf = Vec::new();
        h.write(&mut buf);
        assert_eq!(buf.len(), FipsHeader::LEN);
        let back = FipsHeader::parse(&buf).unwrap();
        assert_eq!(back, h);
        assert_eq!(back.padlen, 3);
        assert_eq!(back.version, TSFIPS_VERSION1);
    }

    #[test]
    fn fips_header_rejects_wrong_length_field() {
        let mut buf = Vec::new();
        FipsHeader::new(0, 0, [0u8; 8]).write(&mut buf);
        buf[4] = 0x20;
        assert!(matches!(
            FipsHeader::parse(&buf),
            Err(CryptoError::InvalidField { .. })
        ));
    }

    #[test]
    fn truncated_headers_are_errors() {
        assert!(BasicHeader::parse(&[0, 0, 0]).is_err());
        assert!(NonFipsHeader::parse(&[0u8; 11]).is_err());
        assert!(FipsHeader::parse(&[0u8; 15]).is_err());
    }
}
