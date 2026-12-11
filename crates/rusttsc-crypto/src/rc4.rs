//! RC4 流密码。
//!
//! RDP 的 Standard Security 与 NTLM 都用 RC4，但调用语义不同（RDP 每 4096 包重
//! 新初始化，NTLM 需要在同一条流上先加密数据再加密校验和），所以这里给一个可控
//! 的裸实现，不用高层的 `StreamCipher` 封装。

use zeroize::{Zeroize, ZeroizeOnDrop};

/// RC4 替换表状态。
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct Rc4 {
    s: [u8; 256],
    i: u8,
    j: u8,
    key_len: usize,
}

impl Rc4 {
    /// 用密钥初始化替换表（[SCHNEIER] 17.1 的 KSA）。
    pub fn new(key: &[u8]) -> Self {
        let mut s = [0u8; 256];
        for (idx, b) in s.iter_mut().enumerate() {
            *b = idx as u8;
        }
        let key_len = key.len();
        let mut j: u8 = 0;
        for i in 0..256usize {
            let k = key[i % key_len];
            j = j.wrapping_add(s[i]).wrapping_add(k);
            s.swap(i, j as usize);
        }
        Self {
            s,
            i: 0,
            j: 0,
            key_len,
        }
    }

    /// 重新用一个新密钥初始化，等价于 `*self = Rc4::new(key)` 但不额外分配。
    pub fn reset(&mut self, key: &[u8]) {
        *self = Self::new(key);
    }

    /// 当前密钥长度。
    pub fn key_len(&self) -> usize {
        self.key_len
    }

    /// 生成下一个密钥流字节（PRGA）。
    fn next_byte(&mut self) -> u8 {
        self.i = self.i.wrapping_add(1);
        self.j = self.j.wrapping_add(self.s[self.i as usize]);
        self.s.swap(self.i as usize, self.j as usize);
        let idx = self.s[self.i as usize].wrapping_add(self.s[self.j as usize]);
        self.s[idx as usize]
    }

    /// 就地异或一个缓冲。
    ///
    /// RC4 加密与解密是同一个操作。
    pub fn apply(&mut self, buf: &mut [u8]) {
        for b in buf.iter_mut() {
            *b ^= self.next_byte();
        }
    }

    /// 异或并返回新缓冲。
    pub fn apply_new(&mut self, buf: &[u8]) -> Vec<u8> {
        let mut out = buf.to_vec();
        self.apply(&mut out);
        out
    }

    /// 只推进密钥流，丢弃 n 个字节。
    pub fn skip(&mut self, n: usize) {
        for _ in 0..n {
            self.next_byte();
        }
    }

    /// 丢弃当前替换表，只在明文与校验和必须共用同一条流时使用。
    pub fn discard_keystream(&mut self, n: usize) {
        self.skip(n);
    }
}

/// RC4 的 KSA 结果，供测试与调试观察替换表。
pub fn ksa_sbox(key: &[u8]) -> [u8; 256] {
    let rc = Rc4::new(key);
    rc.s
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 6229 测试向量：key = 0x0102030405。
    #[test]
    fn rfc6229_key_0102030405() {
        let key = [0x01u8, 0x02, 0x03, 0x04, 0x05];
        let mut rc = Rc4::new(&key);
        let mut out = [0u8; 16];
        rc.apply(&mut out);
        assert_eq!(
            out,
            [
                0xb2, 0x39, 0x63, 0x05, 0xf0, 0x3d, 0xc0, 0x27, 0xcc, 0xc3, 0x52, 0x4a, 0x0a, 0x11,
                0x18, 0xa8
            ]
        );
    }

    /// RFC 6229 测试向量：key = 0x01020304050607。
    #[test]
    fn rfc6229_key_01020304050607() {
        let key = [0x01u8, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07];
        let mut rc = Rc4::new(&key);
        let mut out = [0u8; 16];
        rc.apply(&mut out);
        assert_eq!(
            out,
            [
                0x29, 0x3f, 0x02, 0xd4, 0x7f, 0x37, 0xc9, 0xb6, 0x33, 0xf2, 0xaf, 0x52, 0x85, 0xfe,
                0xb4, 0x6b
            ]
        );
    }

    /// 经典向量：key = "Key", plaintext = "Plaintext"。
    #[test]
    fn classic_key_plaintext() {
        let mut rc = Rc4::new(b"Key");
        let ct = rc.apply_new(b"Plaintext");
        assert_eq!(ct, [0xBB, 0xF3, 0x16, 0xE8, 0xD9, 0x40, 0xAF, 0x0A, 0xD3]);
    }

    #[test]
    fn encrypt_decrypt_roundtrip() {
        let data = b"rusttsc rdp stream";
        let mut enc = Rc4::new(&[9u8; 16]);
        let ct = enc.apply_new(data);
        let mut dec = Rc4::new(&[9u8; 16]);
        let pt = dec.apply_new(&ct);
        assert_eq!(pt, data);
    }

    /// 关键语义：同一条流先加密数据再加密校验和，与分段调用结果一致。
    #[test]
    fn keystream_is_contiguous_across_calls() {
        let key = [0x2Bu8; 16];
        let mut a = Rc4::new(&key);
        let mut buf = [0u8; 24];
        a.apply(&mut buf);

        let mut b = Rc4::new(&key);
        let mut d = [0u8; 16];
        b.apply(&mut d);
        let mut s = [0u8; 8];
        b.apply(&mut s);

        assert_eq!(&buf[..16], &d[..]);
        assert_eq!(&buf[16..], &s[..]);
    }

    #[test]
    fn reset_reproduces_keystream() {
        let mut rc = Rc4::new(b"abcdef");
        let mut first = [0u8; 8];
        rc.apply(&mut first);
        rc.reset(b"abcdef");
        let mut again = [0u8; 8];
        rc.apply(&mut again);
        assert_eq!(first, again);
    }

    #[test]
    fn skip_advances_keystream() {
        let mut a = Rc4::new(b"k");
        let mut whole = [0u8; 20];
        a.apply(&mut whole);

        let mut b = Rc4::new(b"k");
        b.skip(4);
        let mut tail = [0u8; 16];
        b.apply(&mut tail);
        assert_eq!(&whole[4..], &tail[..]);
    }
}
