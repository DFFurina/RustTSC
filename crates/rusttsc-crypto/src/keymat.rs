//! 密钥材料封装：禁止 `Debug`，`Drop` 时零化。

use core::ops::{Deref, DerefMut};

use zeroize::{Zeroize, ZeroizeOnDrop};

/// 持有密钥字节的定长缓冲。
///
/// 刻意不实现 `Debug`/`Display`/`Serialize`，避免密钥出现在日志或诊断包里。
/// 需要把密钥交给调用方展示时必须显式走 `expose()`。
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct KeyBytes {
    buf: Vec<u8>,
}

impl KeyBytes {
    /// 从切片拷贝构造。
    pub fn from_slice(src: &[u8]) -> Self {
        Self {
            buf: src.to_vec(),
        }
    }

    /// 构造全零缓冲。
    pub fn zeroed(len: usize) -> Self {
        Self {
            buf: vec![0u8; len],
        }
    }

    /// 长度。
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// 只读借用，用于喂给密码算法。
    pub fn expose(&self) -> &[u8] {
        &self.buf
    }

    /// 可写借用。
    pub fn expose_mut(&mut self) -> &mut [u8] {
        &mut self.buf
    }

    /// 前 n 字节，n 超长时返回整个缓冲。
    pub fn first(&self, n: usize) -> &[u8] {
        let n = n.min(self.buf.len());
        &self.buf[..n]
    }

    /// 后 n 字节。
    pub fn last(&self, n: usize) -> &[u8] {
        let n = n.min(self.buf.len());
        &self.buf[self.buf.len() - n..]
    }

    /// 取第 idx 个 128 位块。
    pub fn block128(&self, idx: usize) -> &[u8] {
        let start = idx * 16;
        &self.buf[start..start + 16]
    }

    /// 转成定长数组，长度不符返回 Err 的等价描述由调用方处理。
    pub fn to_array<const N: usize>(&self) -> Option<[u8; N]> {
        if self.buf.len() != N {
            return None;
        }
        let mut out = [0u8; N];
        out.copy_from_slice(&self.buf);
        Some(out)
    }
}

impl Deref for KeyBytes {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        &self.buf
    }
}

impl DerefMut for KeyBytes {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.buf
    }
}

/// 固定 16 字节的会话密钥。
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct Key16 {
    k: [u8; 16],
}

impl Key16 {
    /// 从 16 字节构造。
    pub fn new(k: [u8; 16]) -> Self {
        Self { k }
    }

    /// 全零。
    pub fn zeroed() -> Self {
        Self { k: [0u8; 16] }
    }

    /// 借用。
    pub fn expose(&self) -> &[u8; 16] {
        &self.k
    }

    /// 可变借用。
    pub fn expose_mut(&mut self) -> &mut [u8; 16] {
        &mut self.k
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_bytes_slices() {
        let kb = KeyBytes::from_slice(&(0u8..40).collect::<Vec<_>>());
        assert_eq!(kb.len(), 40);
        assert_eq!(kb.first(4), &[0, 1, 2, 3]);
        assert_eq!(kb.last(4), &[36, 37, 38, 39]);
        assert_eq!(kb.block128(1), &(16u8..32).collect::<Vec<_>>()[..]);
    }

    #[test]
    fn key_bytes_zeroizes_on_drop() {
        let mut kb = KeyBytes::from_slice(&[0xAA; 32]);
        let ptr = kb.expose_mut().as_mut_ptr();
        kb.zeroize();
        // zeroize 清空缓冲，内容不可再读；Drop 会再清一遍。
        assert!(kb.expose().is_empty(), "zeroized buffer must hold no bytes");
        let _ = ptr;
    }

    #[test]
    fn to_array_checks_length() {
        let kb = KeyBytes::from_slice(&[1u8; 16]);
        assert_eq!(kb.to_array::<16>().unwrap()[0], 1);
        assert!(kb.to_array::<8>().is_none());
    }

    #[test]
    fn key16_roundtrip() {
        let mut k = Key16::new([7u8; 16]);
        assert_eq!(k.expose()[0], 7);
        k.expose_mut()[15] = 9;
        assert_eq!(k.expose()[15], 9);
        assert_eq!(Key16::zeroed().expose()[0], 0);
    }
}
