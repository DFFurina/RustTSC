//! MAC 生成与校验（MS-RDPBCGR 5.3.6）。
//!
//! 三种形态：标准 MD5+SHA-1、salted MD5+SHA-1（`SEC_SECURE_CHECKSUM`）、
//! FIPS HMAC-SHA1。

use hmac::{Hmac, Mac};
use md5::{Digest, Md5};
use sha1::Sha1;
use subtle::ConstantTimeEq;

use crate::error::{CryptoError, Result};

/// 标准 MAC 的 Pad1，40 个 0x36。
pub const PAD1: [u8; 40] = [0x36; 40];
/// 标准 MAC 的 Pad2，48 个 0x5C。
pub const PAD2: [u8; 48] = [0x5C; 48];

/// MAC 使用哪种变体。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacMode {
    /// 标准 MAC（无 salt）。
    Plain,
    /// 带 EncryptionCount 的 salted MAC（安全头 `SEC_SECURE_CHECKSUM`）。
    Salted,
}

/// 非 FIPS MAC。
///
/// `data_len` 是待加密数据的字节数，`enc_count` 只在 `Salted` 模式下参与计算。
pub fn mac_nonfips(
    mac_key: &[u8],
    data: &[u8],
    data_len: u32,
    enc_count: u32,
    mode: MacMode,
) -> [u8; 8] {
    let mut sha = Sha1::new();
    sha.update(mac_key);
    sha.update(PAD1);
    sha.update(data_len.to_le_bytes());
    sha.update(data);
    if mode == MacMode::Salted {
        sha.update(enc_count.to_le_bytes());
    }
    let sha_component = sha.finalize();

    let mut md5 = Md5::new();
    md5.update(mac_key);
    md5.update(PAD2);
    md5.update(sha_component);
    let out = md5.finalize();

    let mut sig = [0u8; 8];
    sig.copy_from_slice(&out[..8]);
    sig
}

/// FIPS MAC：`First64Bits(HMAC_SHA1(HMACKey, Data + EncryptionCount))`。
pub fn mac_fips(mac_key: &[u8], data: &[u8], enc_count: u32) -> Result<[u8; 8]> {
    let mut mac = Hmac::<Sha1>::new_from_slice(mac_key).map_err(|_| CryptoError::KeyLength {
        what: "FIPS HMAC key",
        len: mac_key.len(),
    })?;
    mac.update(data);
    mac.update(&enc_count.to_le_bytes());
    let out = mac.finalize().into_bytes();
    let mut sig = [0u8; 8];
    sig.copy_from_slice(&out[..8]);
    Ok(sig)
}

/// 常量时间比较收到的 MAC 与本地算出的 MAC。
pub fn verify_mac(expected: &[u8; 8], received: &[u8]) -> Result<()> {
    if received.len() != 8 {
        return Err(CryptoError::Truncated {
            what: "MAC signature",
            need: 8,
            have: received.len(),
        });
    }
    if expected.ct_eq(received).into() {
        Ok(())
    } else {
        Err(CryptoError::MacMismatch {
            what: "RDP data signature",
        })
    }
}

/// 便捷封装：算完直接校验。
pub fn check_nonfips(
    mac_key: &[u8],
    data: &[u8],
    received: &[u8],
    enc_count: u32,
    mode: MacMode,
) -> Result<()> {
    let expected = mac_nonfips(mac_key, data, data.len() as u32, enc_count, mode);
    verify_mac(&expected, received)
}

/// 便捷封装：算完直接校验（FIPS）。
pub fn check_fips(mac_key: &[u8], data: &[u8], received: &[u8], enc_count: u32) -> Result<()> {
    let expected = mac_fips(mac_key, data, enc_count)?;
    verify_mac(&expected, received)
}

/// NTLM 用的 HMAC-MD5，返回 16 字节。
pub fn hmac_md5(key: &[u8], parts: &[&[u8]]) -> Result<[u8; 16]> {
    let mut mac = Hmac::<Md5>::new_from_slice(key).map_err(|_| CryptoError::KeyLength {
        what: "HMAC-MD5 key",
        len: key.len(),
    })?;
    for p in parts {
        mac.update(p);
    }
    let out = mac.finalize().into_bytes();
    let mut res = [0u8; 16];
    res.copy_from_slice(&out);
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// RFC 2104 测试向量：key = 0x0b * 16，data = "Hi There"。
    #[test]
    fn hmac_md5_rfc2104_vector() {
        let key = [0x0bu8; 16];
        let out = hmac_md5(&key, &[b"Hi There"]).unwrap();
        assert_eq!(
            out,
            [
                0x92, 0x94, 0x72, 0x7a, 0x36, 0x38, 0xbb, 0x1c, 0x13, 0xf4, 0x8e, 0xf8, 0x15, 0x8b,
                0xfc, 0x9d
            ]
        );
    }

    /// RFC 2202 测试向量：key = 0x0b * 20，data = "Hi There"。
    #[test]
    fn hmac_sha1_rfc2202_vector() {
        let key = [0x0bu8; 20];
        let mut mac = Hmac::<Sha1>::new_from_slice(&key).unwrap();
        mac.update(b"Hi There");
        let out = mac.finalize().into_bytes();
        assert_eq!(&out[..8], &[0xb6, 0x17, 0x31, 0x86, 0x55, 0x05, 0x72, 0x64]);
    }

    #[test]
    fn salted_differs_from_plain() {
        let key = [0x11u8; 16];
        let data = b"payload";
        let plain = mac_nonfips(&key, data, data.len() as u32, 7, MacMode::Plain);
        let salted = mac_nonfips(&key, data, data.len() as u32, 7, MacMode::Salted);
        assert_ne!(plain, salted);
    }

    #[test]
    fn salted_is_deterministic_and_count_sensitive() {
        let key = [0x22u8; 16];
        let data = b"payload";
        let a = mac_nonfips(&key, data, 7, 1, MacMode::Salted);
        let b = mac_nonfips(&key, data, 7, 1, MacMode::Salted);
        let c = mac_nonfips(&key, data, 7, 2, MacMode::Salted);
        assert_eq!(a, b);
        assert_ne!(a, c);
    }

    #[test]
    fn data_length_is_part_of_the_hash() {
        let key = [0x33u8; 16];
        let a = mac_nonfips(&key, b"abcdef", 6, 0, MacMode::Plain);
        let b = mac_nonfips(&key, b"abcdef", 5, 0, MacMode::Plain);
        assert_ne!(a, b);
    }

    #[test]
    fn fips_mac_is_hmac_sha1_truncated() {
        let key = [0x44u8; 20];
        let data = b"data";
        let got = mac_fips(&key, data, 0).unwrap();
        let mut mac = Hmac::<Sha1>::new_from_slice(&key).unwrap();
        mac.update(data);
        mac.update(&0u32.to_le_bytes());
        let out = mac.finalize().into_bytes();
        assert_eq!(&got[..], &out[..8]);
    }

    #[test]
    fn verify_accepts_and_rejects() {
        let key = [0x55u8; 16];
        let sig = mac_nonfips(&key, b"x", 1, 0, MacMode::Plain);
        assert!(verify_mac(&sig, &sig).is_ok());
        let mut bad = sig;
        bad[0] ^= 1;
        assert!(matches!(
            verify_mac(&sig, &bad),
            Err(CryptoError::MacMismatch { .. })
        ));
        assert!(verify_mac(&sig, &sig[..7]).is_err());
    }

    #[test]
    fn check_helpers() {
        let key = [0x66u8; 16];
        let data = b"payload";
        let sig = mac_nonfips(&key, data, data.len() as u32, 3, MacMode::Salted);
        assert!(check_nonfips(&key, data, &sig, 3, MacMode::Salted).is_ok());
        assert!(check_nonfips(&key, data, &sig, 4, MacMode::Salted).is_err());

        let fkey = [0x77u8; 20];
        let fsig = mac_fips(&fkey, data, 9).unwrap();
        assert!(check_fips(&fkey, data, &fsig, 9).is_ok());
        assert!(check_fips(&fkey, data, &fsig, 10).is_err());
    }
}
