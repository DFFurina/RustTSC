//! 静态虚拟通道：CHANNEL_DEF 与 CHANNEL_PDU_HEADER。

use crate::cursor::{Reader, Writer};
use crate::error::Result;

/// 通道名固定 8 字节。
pub const CHANNEL_NAME_LEN: usize = 8;
/// 默认单块最大长度。
pub const CHANNEL_CHUNK_LENGTH: usize = 1600;

bitflags::bitflags! {
    /// CHANNEL_PDU_HEADER 的 flags 字段。
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct ChannelFlags: u32 {
        /// 分片的第一块。
        const FIRST = 0x0000_0001;
        /// 分片的最后一块。
        const LAST = 0x0000_0002;
        /// 数据前有通道协议头。
        const SHOW_PROTOCOL = 0x0000_0010;
        /// 通道挂起。
        const SUSPEND = 0x0000_0020;
        /// 通道恢复。
        const RESUME = 0x0000_0040;
        /// 影子会话持久化，已废弃。
        const SHADOW_PERSISTENT = 0x0000_0080;
        /// 数据被 MPPC 压缩。
        const COMPRESSED = 0x0020_0000;
        /// 压缩历史前移到前端。
        const AT_FRONT = 0x0040_0000;
        /// 压缩历史被清空。
        const FLUSHED = 0x0080_0000;
    }
}

/// 压缩类型掩码。
pub const CHANNEL_COMPRESSION_TYPE_MASK: u32 = 0x000F_0000;

bitflags::bitflags! {
    /// CHANNEL_DEF 的 options 字段。
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct ChannelOptions: u32 {
        /// 通道已初始化。
        const INITIALIZED = 0x8000_0000;
        /// 客户端到服务端加密。
        const ENCRYPT_RDP = 0x4000_0000;
        /// 服务端到客户端加密。
        const ENCRYPT_SC = 0x2000_0000;
        /// 客户端与服务端双向加密。
        const ENCRYPT_CS = 0x1000_0000;
        /// 高优先级。
        const PRI_HIGH = 0x0800_0000;
        /// 中优先级。
        const PRI_MED = 0x0400_0000;
        /// 低优先级。
        const PRI_LOW = 0x0200_0000;
        /// 压缩。
        const COMPRESS_RDP = 0x0080_0000;
        /// 数据前有协议头。
        const SHOW_PROTOCOL = 0x0020_0000;
        /// 远程控制。
        const REMOTE_CONTROL = 0x0010_0000;
    }
}

/// CHANNEL_PDU_HEADER：通道数据分片头。
/// `flags` 保存原始 32 位，压缩类型位不在 `ChannelFlags` 里，不能截断。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelPduHeader {
    /// 未压缩数据总长度。
    pub length: u32,
    /// 原始 flags。
    pub flags: u32,
}

impl ChannelPduHeader {
    /// 编码长度。
    pub const fn wire_len(&self) -> usize {
        8
    }

    /// 解析。
    pub fn parse(r: &mut Reader<'_>) -> Result<Self> {
        let length = r.u32le()?;
        let flags = r.u32le()?;
        Ok(Self { length, flags })
    }

    /// 写入。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        w.u32le(self.length)?;
        w.u32le(self.flags)
    }

    /// flags 的位标志视图。
    pub const fn bitflags(&self) -> ChannelFlags {
        ChannelFlags::from_bits_truncate(self.flags)
    }

    /// 取压缩类型，占 bit 16..19。
    pub const fn compression_type(&self) -> u32 {
        (self.flags & CHANNEL_COMPRESSION_TYPE_MASK) >> 16
    }
}

/// CHANNEL_DEF：静态虚拟通道定义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChannelDef {
    /// 通道名，最大 7 个 ASCII 字符加结尾 0。
    pub name: [u8; CHANNEL_NAME_LEN],
    /// 通道选项。
    pub options: ChannelOptions,
}

impl ChannelDef {
    /// 用 `&str` 构造，超过 7 字节会被截断。
    pub fn new(name: &str, options: ChannelOptions) -> Self {
        let mut buf = [0u8; CHANNEL_NAME_LEN];
        let raw = name.as_bytes();
        let n = core::cmp::min(raw.len(), CHANNEL_NAME_LEN - 1);
        buf[..n].copy_from_slice(&raw[..n]);
        Self { name: buf, options }
    }

    /// 编码长度。
    pub const fn wire_len(&self) -> usize {
        12
    }

    /// 解析。
    pub fn parse(r: &mut Reader<'_>) -> Result<Self> {
        let name = r.array::<CHANNEL_NAME_LEN>()?;
        let options = ChannelOptions::from_bits_truncate(r.u32le()?);
        Ok(Self { name, options })
    }

    /// 写入。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        w.put(&self.name)?;
        w.u32le(self.options.bits())
    }

    /// 通道名转 `&str`，非 ASCII 或未以 0 结尾时返回 None。
    pub fn name_str(&self) -> Option<&str> {
        let end = self
            .name
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(CHANNEL_NAME_LEN);
        core::str::from_utf8(&self.name[..end]).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_def_roundtrip() {
        let d = ChannelDef::new(
            "cliprdr",
            ChannelOptions::INITIALIZED | ChannelOptions::ENCRYPT_RDP,
        );
        assert_eq!(d.name_str(), Some("cliprdr"));
        let mut buf = [0u8; 12];
        let mut w = Writer::new(&mut buf);
        d.write(&mut w).unwrap();
        assert_eq!(w.finish(), 12);
        let mut r = Reader::new(&buf);
        assert_eq!(ChannelDef::parse(&mut r).unwrap(), d);
    }

    #[test]
    fn channel_def_long_name_truncated() {
        let d = ChannelDef::new("rdpdr_long_name", ChannelOptions::empty());
        assert_eq!(d.name_str(), Some("rdpdr_l"));
    }

    #[test]
    fn channel_pdu_header_roundtrip() {
        let h = ChannelPduHeader {
            length: 1600,
            flags: ChannelFlags::FIRST.bits()
                | ChannelFlags::LAST.bits()
                | ChannelFlags::SHOW_PROTOCOL.bits(),
        };
        let mut buf = [0u8; 8];
        let mut w = Writer::new(&mut buf);
        h.write(&mut w).unwrap();
        assert_eq!(buf, [0x40, 0x06, 0x00, 0x00, 0x13, 0x00, 0x00, 0x00]);
        let mut r = Reader::new(&buf);
        assert_eq!(ChannelPduHeader::parse(&mut r).unwrap(), h);
    }

    #[test]
    fn compression_type() {
        // 压缩类型占 bit 16..19，COMPRESSED 位在 bit 21。
        let h = ChannelPduHeader {
            length: 0,
            flags: ChannelFlags::COMPRESSED.bits() | (0x02u32 << 16),
        };
        assert_eq!(h.compression_type(), 0x02);
        assert!(h.bitflags().contains(ChannelFlags::COMPRESSED));
    }
}
