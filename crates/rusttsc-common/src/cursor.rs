//! 字节读写游标。
//!
//! 解析路径只读不分配，写出路径直接写进调用方给的缓冲。
//! 所有读取都做边界检查，越界返回 [CommonError::Truncated]。

use crate::error::{CommonError, Result};

/// 只读游标。
#[derive(Debug, Clone)]
pub struct ReadCursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> ReadCursor<'a> {
    /// 从切片建游标。
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    /// 当前位置。
    pub fn pos(&self) -> usize {
        self.pos
    }

    /// 剩余字节数。
    pub fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    /// 是否读空。
    pub fn is_empty(&self) -> bool {
        self.remaining() == 0
    }

    /// 整体底层切片。
    pub fn as_slice(&self) -> &'a [u8] {
        self.buf
    }

    /// 已读部分。
    pub fn consumed(&self) -> &'a [u8] {
        &self.buf[..self.pos]
    }

    /// 剩余部分，不推进。
    pub fn rest(&self) -> &'a [u8] {
        &self.buf[self.pos..]
    }

    fn need(&self, n: usize) -> Result<()> {
        if self.remaining() < n {
            return Err(CommonError::trunc(n, self.remaining(), self.pos));
        }
        Ok(())
    }

    /// 跳 n 字节。
    pub fn skip(&mut self, n: usize) -> Result<()> {
        self.need(n)?;
        self.pos += n;
        Ok(())
    }

    /// 读 u8。
    pub fn u8(&mut self) -> Result<u8> {
        self.need(1)?;
        let v = self.buf[self.pos];
        self.pos += 1;
        Ok(v)
    }

    /// 读有符号 u8 当 i8。
    pub fn i8(&mut self) -> Result<i8> {
        Ok(self.u8()? as i8)
    }

    /// 读小端 u16。
    pub fn u16_le(&mut self) -> Result<u16> {
        self.need(2)?;
        let v = u16::from_le_bytes([self.buf[self.pos], self.buf[self.pos + 1]]);
        self.pos += 2;
        Ok(v)
    }

    /// 读大端 u16（TPKT/X.224 用）。
    pub fn u16_be(&mut self) -> Result<u16> {
        self.need(2)?;
        let v = u16::from_be_bytes([self.buf[self.pos], self.buf[self.pos + 1]]);
        self.pos += 2;
        Ok(v)
    }

    /// 读小端 i16。
    pub fn i16_le(&mut self) -> Result<i16> {
        Ok(self.u16_le()? as i16)
    }

    /// 读小端 u32。
    pub fn u32_le(&mut self) -> Result<u32> {
        self.need(4)?;
        let b = &self.buf[self.pos..self.pos + 4];
        self.pos += 4;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// 读大端 u32。
    pub fn u32_be(&mut self) -> Result<u32> {
        self.need(4)?;
        let b = &self.buf[self.pos..self.pos + 4];
        self.pos += 4;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// 读小端 i32。
    pub fn i32_le(&mut self) -> Result<i32> {
        Ok(self.u32_le()? as i32)
    }

    /// 读小端 u64。
    pub fn u64_le(&mut self) -> Result<u64> {
        self.need(8)?;
        let mut b = [0u8; 8];
        b.copy_from_slice(&self.buf[self.pos..self.pos + 8]);
        self.pos += 8;
        Ok(u64::from_le_bytes(b))
    }

    /// 读 n 字节的借用切片。
    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        self.need(n)?;
        let s = &self.buf[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    /// 读剩余全部。
    pub fn take_rest(&mut self) -> &'a [u8] {
        let s = &self.buf[self.pos..];
        self.pos = self.buf.len();
        s
    }

    /// 在当前位置起找子序列，找到则返回相对偏移。
    pub fn find(&self, needle: &[u8]) -> Option<usize> {
        if needle.is_empty() || needle.len() > self.remaining() {
            return None;
        }
        self.rest().windows(needle.len()).position(|w| w == needle)
    }
}

/// 只写游标，写入调用方提供的缓冲。
#[derive(Debug)]
pub struct WriteCursor<'a> {
    buf: &'a mut [u8],
    pos: usize,
}

impl<'a> WriteCursor<'a> {
    /// 从可变切片建游标。
    pub fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    /// 已写入长度。
    pub fn pos(&self) -> usize {
        self.pos
    }

    /// 剩余可写长度。
    pub fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    /// 已写部分。
    pub fn written(&self) -> &[u8] {
        &self.buf[..self.pos]
    }

    fn need(&self, n: usize) -> Result<()> {
        if self.remaining() < n {
            return Err(CommonError::trunc(n, self.remaining(), self.pos));
        }
        Ok(())
    }

    /// 写 u8。
    pub fn u8(&mut self, v: u8) -> Result<()> {
        self.need(1)?;
        self.buf[self.pos] = v;
        self.pos += 1;
        Ok(())
    }

    /// 写小端 u16。
    pub fn u16_le(&mut self, v: u16) -> Result<()> {
        self.need(2)?;
        self.buf[self.pos..self.pos + 2].copy_from_slice(&v.to_le_bytes());
        self.pos += 2;
        Ok(())
    }

    /// 写大端 u16。
    pub fn u16_be(&mut self, v: u16) -> Result<()> {
        self.need(2)?;
        self.buf[self.pos..self.pos + 2].copy_from_slice(&v.to_be_bytes());
        self.pos += 2;
        Ok(())
    }

    /// 写小端 u32。
    pub fn u32_le(&mut self, v: u32) -> Result<()> {
        self.need(4)?;
        self.buf[self.pos..self.pos + 4].copy_from_slice(&v.to_le_bytes());
        self.pos += 4;
        Ok(())
    }

    /// 写大端 u32。
    pub fn u32_be(&mut self, v: u32) -> Result<()> {
        self.need(4)?;
        self.buf[self.pos..self.pos + 4].copy_from_slice(&v.to_be_bytes());
        self.pos += 4;
        Ok(())
    }

    /// 写小端 u64。
    pub fn u64_le(&mut self, v: u64) -> Result<()> {
        self.need(8)?;
        self.buf[self.pos..self.pos + 8].copy_from_slice(&v.to_le_bytes());
        self.pos += 8;
        Ok(())
    }

    /// 写字节串。
    pub fn bytes(&mut self, v: &[u8]) -> Result<()> {
        self.need(v.len())?;
        self.buf[self.pos..self.pos + v.len()].copy_from_slice(v);
        self.pos += v.len();
        Ok(())
    }

    /// 写 n 个零。
    pub fn zeros(&mut self, n: usize) -> Result<()> {
        self.need(n)?;
        self.buf[self.pos..self.pos + n].fill(0);
        self.pos += n;
        Ok(())
    }

    /// 回填一个已写位置的 u16 小端值。
    pub fn patch_u16_le(&mut self, at: usize, v: u16) -> Result<()> {
        if at + 2 > self.pos {
            return Err(CommonError::trunc(2, self.pos.saturating_sub(at), at));
        }
        self.buf[at..at + 2].copy_from_slice(&v.to_le_bytes());
        Ok(())
    }

    /// 回填一个已写位置的 u32 小端值。
    pub fn patch_u32_le(&mut self, at: usize, v: u32) -> Result<()> {
        if at + 4 > self.pos {
            return Err(CommonError::trunc(4, self.pos.saturating_sub(at), at));
        }
        self.buf[at..at + 4].copy_from_slice(&v.to_le_bytes());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_round_trip() {
        let data = [
            1u8, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b,
        ];
        let mut c = ReadCursor::new(&data);
        assert_eq!(c.u8().unwrap(), 1);
        assert_eq!(c.u16_le().unwrap(), 0x0302);
        assert_eq!(c.u32_le().unwrap(), 0x07060504);
        assert_eq!(c.remaining(), 4);
        assert_eq!(c.bytes(4).unwrap(), &[0x08, 0x09, 0x0a, 0x0b]);
        assert!(c.is_empty());
    }

    #[test]
    fn read_truncation_reports_offset() {
        let data = [1u8, 2, 3];
        let mut c = ReadCursor::new(&data);
        c.u8().unwrap();
        let e = c.u32_le().unwrap_err();
        assert!(matches!(
            e,
            CommonError::Truncated {
                need: 4,
                have: 2,
                offset: 1
            }
        ));
    }

    #[test]
    fn u16_be_and_le_differ() {
        let data = [0x12u8, 0x34];
        assert_eq!(ReadCursor::new(&data).u16_be().unwrap(), 0x1234);
        assert_eq!(ReadCursor::new(&data).u16_le().unwrap(), 0x3412);
    }

    #[test]
    fn write_and_patch() {
        let mut buf = [0u8; 8];
        let mut w = WriteCursor::new(&mut buf);
        let at = w.pos();
        w.u16_le(0).unwrap();
        w.u16_le(0xbeef).unwrap();
        w.patch_u16_le(at, 0x1234).unwrap();
        assert_eq!(w.written(), &[0x34, 0x12, 0xef, 0xbe]);
        assert_eq!(w.pos(), 4);
        assert_eq!(w.remaining(), 4);
    }

    #[test]
    fn write_overflow_errors() {
        let mut buf = [0u8; 2];
        let mut w = WriteCursor::new(&mut buf);
        w.u16_le(1).unwrap();
        assert!(w.u32_le(1).is_err());
    }

    #[test]
    fn find_subsequence() {
        let c = ReadCursor::new(b"hello rdp world");
        assert_eq!(c.find(b"rdp"), Some(6));
        assert_eq!(c.find(b"xyz"), None);
    }
}
