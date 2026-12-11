//! 小工具：字节序、位截取、常量时间比较。

use subtle::{Choice, ConstantTimeEq};

/// 按 MSB 优先取前 n 个 bit 对应的字节前缀。
///
/// 规范里的 `First128Bits` / `Last40Bits` 都在整字节边界上取值，
/// 唯一的非整字节用法是 `Last40Bits(First64Bits(x))`，即先取前 8 字节再取后 5 字节。
pub fn first_bits(src: &[u8], bits: usize) -> Vec<u8> {
    let n = (bits + 7) / 8;
    src[..n.min(src.len())].to_vec()
}

/// 按 MSB 优先取后 n 个 bit 对应的字节后缀。
pub fn last_bits(src: &[u8], bits: usize) -> Vec<u8> {
    let n = (bits + 7) / 8;
    let n = n.min(src.len());
    src[src.len() - n..].to_vec()
}

/// 先取前 `pre` 字节，再取这部分的最后 `bits` 个 bit。
pub fn last_bits_of_first(src: &[u8], pre: usize, bits: usize) -> Vec<u8> {
    last_bits(&first_bits(src, pre * 8), bits)
}

/// 把 salt 拼在尾部字段前面，得到降熵后的短密钥。
pub fn salted(salt: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(salt.len() + body.len());
    out.extend_from_slice(salt);
    out.extend_from_slice(body);
    out
}

/// 小端 u32 编码。
pub fn le_u32(v: u32) -> [u8; 4] {
    v.to_le_bytes()
}

/// 从切片读小端 u32。
pub fn read_le_u32(src: &[u8]) -> Option<u32> {
    if src.len() < 4 {
        return None;
    }
    Some(u32::from_le_bytes([src[0], src[1], src[2], src[3]]))
}

/// 常量时间字节比较，返回是否相等。
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    bool::from(a.ct_eq(b))
}

/// 常量时间比较并返回 `Choice`，长度不等直接返回 0。
pub fn ct_choice(a: &[u8], b: &[u8]) -> Choice {
    if a.len() != b.len() {
        return Choice::from(0u8);
    }
    a.ct_eq(b)
}

/// 定长十六进制小写，用于指纹展示。
pub fn hex_lower(src: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(src.len() * 2);
    for b in src {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}

/// 解析十六进制串，奇数长度或含非法字符返回 None。
pub fn hex_decode(src: &str) -> Option<Vec<u8>> {
    let src = src.trim();
    if src.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(src.len() / 2);
    let bytes = src.as_bytes();
    let val = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    for pair in bytes.chunks(2) {
        out.push((val(pair[0])? << 4) | val(pair[1])?);
    }
    Some(out)
}

/// 大小写不敏感比较（ASCII），用于 `User`/域名构造。
pub fn ascii_upper_utf16_units(s: &str) -> Vec<u16> {
    s.chars()
        .map(|c| {
            let c = c.to_ascii_uppercase();
            c as u32 as u16
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bit_slicing_matches_spec_examples() {
        let src: Vec<u8> = (0u8..16).collect();
        assert_eq!(first_bits(&src, 128), src);
        assert_eq!(last_bits(&src, 128), src);
        assert_eq!(first_bits(&src, 64), &src[..8]);
        assert_eq!(last_bits_of_first(&src, 8, 40), &src[3..8]);
        assert_eq!(last_bits_of_first(&src, 8, 56), &src[1..8]);
    }

    #[test]
    fn salted_prepends() {
        assert_eq!(
            salted(&[0xD1, 0x26, 0x9E], &[1, 2]),
            vec![0xD1, 0x26, 0x9E, 1, 2]
        );
    }

    #[test]
    fn le_u32_roundtrip() {
        let v = 0x01020304u32;
        assert_eq!(le_u32(v), [4, 3, 2, 1]);
        assert_eq!(read_le_u32(&le_u32(v)).unwrap(), v);
        assert!(read_le_u32(&[1, 2, 3]).is_none());
    }

    #[test]
    fn ct_eq_behaviour() {
        assert!(ct_eq(b"abc", b"abc"));
        assert!(!ct_eq(b"abc", b"abd"));
        assert!(!ct_eq(b"abc", b"ab"));
        assert!(bool::from(ct_choice(b"", b"")));
    }

    #[test]
    fn hex_roundtrip() {
        assert_eq!(hex_lower(&[0x00, 0xAB, 0xFF]), "00abff");
        assert_eq!(hex_decode("00aBfF").unwrap(), vec![0x00, 0xAB, 0xFF]);
        assert!(hex_decode("abc").is_none());
        assert!(hex_decode("zz").is_none());
    }

    #[test]
    fn upper_utf16() {
        assert_eq!(
            ascii_upper_utf16_units("Domain"),
            vec![0x44, 0x4F, 0x4D, 0x41, 0x49, 0x4E]
        );
    }
}
