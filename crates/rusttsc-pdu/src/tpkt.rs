//! TPKT 头（RFC 1006 / ITU-T T.123 传输层封装）。

use crate::cursor::{Reader, Writer};
use crate::error::{PduError, Result};

/// TPKT 版本号，RDP 固定为 3。
pub const TPKT_VERSION: u8 = 3;
/// TPKT 头长度（不含保留字节）。
pub const TPKT_HDR_LEN: usize = 4;
/// 含保留字节的完整头长度。
pub const TPKT_HDR_LEN_FULL: usize = 4;

/// TPKT 头。`len` 是含本头在内的总长度。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tpkt {
    /// 版本，固定 3。
    pub version: u8,
    /// 保留字段，固定 0。
    pub reserved: u8,
    /// 总长度（含 4 字节头）。
    pub len: u16,
}

impl Tpkt {
    /// 用法：`Tpkt { version: TPKT_VERSION, reserved: 0, len: 0 }`。
    pub const fn new(payload_len: usize) -> Self {
        Self {
            version: TPKT_VERSION,
            reserved: 0,
            len: (payload_len + TPKT_HDR_LEN) as u16,
        }
    }

    /// 从读游标解析头。
    pub fn parse(r: &mut Reader<'_>) -> Result<Self> {
        let version = r.u8()?;
        if version != TPKT_VERSION {
            return Err(PduError::BadField("tpkt.version"));
        }
        let reserved = r.u8()?;
        let len = r.u16be()?;
        if (len as usize) < TPKT_HDR_LEN {
            return Err(PduError::BadLength(len as usize));
        }
        Ok(Self {
            version,
            reserved,
            len,
        })
    }

    /// 写入 4 字节头。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        w.u8(self.version)?;
        w.u8(self.reserved)?;
        w.u16be(self.len)
    }

    /// 载荷长度。
    pub const fn payload_len(&self) -> usize {
        self.len as usize - TPKT_HDR_LEN
    }

    /// 编码所需字节数。
    pub const fn wire_len(&self) -> usize {
        TPKT_HDR_LEN
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_cr_header() {
        let d = [0x03u8, 0x00, 0x00, 0x13];
        let mut r = Reader::new(&d);
        let t = Tpkt::parse(&mut r).unwrap();
        assert_eq!(t.version, 3);
        assert_eq!(t.len, 0x13);
        assert_eq!(t.payload_len(), 0x0F);
    }

    #[test]
    fn roundtrip() {
        let mut buf = [0u8; 4];
        let mut w = Writer::new(&mut buf);
        Tpkt::new(15).write(&mut w).unwrap();
        assert_eq!(w.finish(), 4);
        let mut r = Reader::new(&buf);
        assert_eq!(Tpkt::parse(&mut r).unwrap().len, 19);
    }

    #[test]
    fn bad_version() {
        let d = [0x04u8, 0x00, 0x00, 0x13];
        let mut r = Reader::new(&d);
        assert!(matches!(
            Tpkt::parse(&mut r).unwrap_err(),
            PduError::BadField(_)
        ));
    }
}
