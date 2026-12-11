//! 读写游标：零分配的字节读写，所有越界访问返回 `PduError::Truncated`。

use crate::error::{PduError, Result};

/// 读游标，包住一段 `&[u8]`，记录当前偏移。
#[derive(Debug, Clone)]
pub struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    /// 用法：`let mut r = Reader::new(data);`
    pub const fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    /// 当前偏移。
    pub const fn pos(&self) -> usize {
        self.pos
    }

    /// 剩余可读字节数。
    pub const fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    /// 是否读完。
    pub const fn is_empty(&self) -> bool {
        self.pos >= self.buf.len()
    }

    /// 底层缓冲。
    pub const fn buf(&self) -> &'a [u8] {
        self.buf
    }

    /// 剩余未读部分的借用切片。
    pub fn rest(&self) -> &'a [u8] {
        &self.buf[self.pos..]
    }

    /// 取 `n` 字节，越界返回 Truncated。
    pub fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).ok_or(PduError::Truncated {
            need: n,
            have: self.remaining(),
            offset: self.pos,
        })?;
        if end > self.buf.len() {
            return Err(PduError::Truncated {
                need: n,
                have: self.remaining(),
                offset: self.pos,
            });
        }
        let s = &self.buf[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    /// 跳过 `n` 字节。
    pub fn skip(&mut self, n: usize) -> Result<()> {
        self.take(n).map(|_| ())
    }

    /// 在一个子游标上解析长度已知的块，返回子游标与消耗的字节。
    pub fn sub(&mut self, n: usize) -> Result<Reader<'a>> {
        Ok(Reader::new(self.take(n)?))
    }

    /// 读 `u8`。
    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    /// 读 `i8`。
    pub fn i8(&mut self) -> Result<i8> {
        Ok(self.u8()? as i8)
    }

    /// 读小端 `u16`。
    pub fn u16le(&mut self) -> Result<u16> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    /// 读小端 `i16`。
    pub fn i16le(&mut self) -> Result<i16> {
        Ok(self.u16le()? as i16)
    }

    /// 读小端 `u32`。
    pub fn u32le(&mut self) -> Result<u32> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// 读小端 `i32`。
    pub fn i32le(&mut self) -> Result<i32> {
        Ok(self.u32le()? as i32)
    }

    /// 读小端 `u64`。
    pub fn u64le(&mut self) -> Result<u64> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    /// 读大端 `u16`（MCS / BER 用）。
    pub fn u16be(&mut self) -> Result<u16> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    /// 读大端 `u32`。
    pub fn u32be(&mut self) -> Result<u32> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// 读固定长度数组。
    pub fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        let b = self.take(N)?;
        let mut out = [0u8; N];
        out.copy_from_slice(b);
        Ok(out)
    }

    /// 读以 `\0` 结尾的 UTF-16LE 字符串，返回不含终结符的借用切片原始字节。
    /// 用法：结果交给 `utf16_z_bytes_to_str` 之类的调用方处理。
    pub fn utf16_z(&mut self) -> Result<&'a [u8]> {
        let start = self.pos;
        loop {
            if self.u16le()? == 0 {
                break;
            }
        }
        let end = self.pos - 2;
        Ok(&self.buf[start..end])
    }
}

/// 写游标，包住一段 `&mut [u8]`，记录已写偏移。
#[derive(Debug)]
pub struct Writer<'a> {
    buf: &'a mut [u8],
    pos: usize,
}

impl<'a> Writer<'a> {
    /// 用法：`let mut w = Writer::new(buf);`
    pub fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    /// 已写字节数。
    pub const fn pos(&self) -> usize {
        self.pos
    }

    /// 剩余可写字节数。
    pub const fn remaining(&self) -> usize {
        self.buf.len() - self.pos
    }

    /// 写入一段字节。
    pub fn put(&mut self, b: &[u8]) -> Result<()> {
        let end = self
            .pos
            .checked_add(b.len())
            .ok_or(PduError::OutputTooSmall {
                need: b.len(),
                have: self.remaining(),
            })?;
        if end > self.buf.len() {
            return Err(PduError::OutputTooSmall {
                need: b.len(),
                have: self.remaining(),
            });
        }
        self.buf[self.pos..end].copy_from_slice(b);
        self.pos = end;
        Ok(())
    }

    /// 写 `u8`。
    pub fn u8(&mut self, v: u8) -> Result<()> {
        self.put(&[v])
    }

    /// 写小端 `u16`。
    pub fn u16le(&mut self, v: u16) -> Result<()> {
        self.put(&v.to_le_bytes())
    }

    /// 写小端 `i16`。
    pub fn i16le(&mut self, v: i16) -> Result<()> {
        self.put(&v.to_le_bytes())
    }

    /// 写小端 `u32`。
    pub fn u32le(&mut self, v: u32) -> Result<()> {
        self.put(&v.to_le_bytes())
    }

    /// 写小端 `i32`。
    pub fn i32le(&mut self, v: i32) -> Result<()> {
        self.put(&v.to_le_bytes())
    }

    /// 写小端 `u64`。
    pub fn u64le(&mut self, v: u64) -> Result<()> {
        self.put(&v.to_le_bytes())
    }

    /// 写大端 `u16`。
    pub fn u16be(&mut self, v: u16) -> Result<()> {
        self.put(&v.to_be_bytes())
    }

    /// 写大端 `u32`。
    pub fn u32be(&mut self, v: u32) -> Result<()> {
        self.put(&v.to_be_bytes())
    }

    /// 写入 `n` 个 0。
    pub fn zeros(&mut self, n: usize) -> Result<()> {
        let end = self.pos.checked_add(n).ok_or(PduError::OutputTooSmall {
            need: n,
            have: self.remaining(),
        })?;
        if end > self.buf.len() {
            return Err(PduError::OutputTooSmall {
                need: n,
                have: self.remaining(),
            });
        }
        self.buf[self.pos..end].fill(0);
        self.pos = end;
        Ok(())
    }

    /// 回填已写区域中的小端 u16，用于头部长度的补写。
    pub fn patch_u16le(&mut self, at: usize, v: u16) -> Result<()> {
        if at + 2 > self.buf.len() {
            return Err(PduError::OutputTooSmall {
                need: 2,
                have: self.buf.len().saturating_sub(at),
            });
        }
        self.buf[at..at + 2].copy_from_slice(&v.to_le_bytes());
        Ok(())
    }

    /// 回填已写区域中的大端 u16。
    pub fn patch_u16be(&mut self, at: usize, v: u16) -> Result<()> {
        if at + 2 > self.buf.len() {
            return Err(PduError::OutputTooSmall {
                need: 2,
                have: self.buf.len().saturating_sub(at),
            });
        }
        self.buf[at..at + 2].copy_from_slice(&v.to_be_bytes());
        Ok(())
    }

    /// 已写部分的切片。
    pub fn written(&self) -> &[u8] {
        &self.buf[..self.pos]
    }

    /// 已写部分的可变切片。
    pub fn written_mut(&mut self) -> &mut [u8] {
        &mut self.buf[..self.pos]
    }

    /// 结束写入，返回总字节数。
    pub const fn finish(self) -> usize {
        self.pos
    }
}

/// 交换字节序，公开给 MCS PER 编码复用。
#[inline]
pub const fn swap_u16(v: u16) -> u16 {
    v.swap_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_le() {
        let d = [0x01u8, 0x02, 0x03, 0x04, 0x05, 0x06];
        let mut r = Reader::new(&d);
        assert_eq!(r.u8().unwrap(), 0x01);
        assert_eq!(r.u16le().unwrap(), 0x0302);
        assert_eq!(r.remaining(), 3);
        assert_eq!(r.take(3).unwrap(), &[0x04, 0x05, 0x06]);
        assert!(r.is_empty());
    }

    #[test]
    fn read_truncated() {
        let d = [0x01u8];
        let mut r = Reader::new(&d);
        assert_eq!(
            r.u16le().unwrap_err(),
            PduError::Truncated {
                need: 2,
                have: 1,
                offset: 0
            }
        );
    }

    #[test]
    fn write_roundtrip() {
        let mut buf = [0u8; 8];
        let mut w = Writer::new(&mut buf);
        w.u8(0xAA).unwrap();
        w.u16le(0x1234).unwrap();
        w.u32le(0xDEADBEEF).unwrap();
        assert_eq!(w.finish(), 7);
        assert_eq!(buf, [0xAA, 0x34, 0x12, 0xEF, 0xBE, 0xAD, 0xDE, 0x00]);
    }

    #[test]
    fn write_overflow() {
        let mut buf = [0u8; 2];
        let mut w = Writer::new(&mut buf);
        w.u16le(1).unwrap();
        assert!(w.u8(1).is_err());
    }

    #[test]
    fn utf16_z_read() {
        let d = [b'a', 0x00, b'b', 0x00, 0x00, 0x00];
        let mut r = Reader::new(&d);
        let s = r.utf16_z().unwrap();
        assert_eq!(s, &[b'a', 0x00, b'b', 0x00]);
        assert_eq!(r.remaining(), 0);
    }
}
