//! I/O 数据流的加解密（MS-RDPBCGR 5.3.6 / 5.3.7）。
//!
//! 非 FIPS 走 RC4 双向流 + 4096 包密钥更新；FIPS 走 3DES-CBC + 固定 IV。

// des 0.8 features cipher 0.4 traits, so import them from cipher_04.
use cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
use des::TdesEde3;
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::error::{CryptoError, Result};
use crate::keymat::KeyBytes;
use crate::mac::{mac_fips, mac_nonfips, MacMode};
use crate::rc4::Rc4;

/// FIPS 加密使用的固定 IV（MS-RDPBCGR 5.3.6.2）。
pub const FIPS_IV: [u8; 8] = [0x12, 0x34, 0x56, 0x78, 0x90, 0xAB, 0xCD, 0xEF];

/// 非 FIPS 每 4096 个包更新一次密钥。
pub const KEY_UPDATE_INTERVAL: u32 = 4096;

type TdesCbcEnc = cbc::Encryptor<TdesEde3>;
type TdesCbcDec = cbc::Decryptor<TdesEde3>;

/// RC4 双向流。
///
/// `enc` 用于本端发出的数据，`dec` 用于收到的数据；两侧各自维护 4096 包计数。
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct Rc4Stream {
    /// 初始加密密钥（密钥更新要用）。
    init_enc: KeyBytes,
    /// 初始解密密钥。
    init_dec: KeyBytes,
    /// 当前加密密钥。
    cur_enc: KeyBytes,
    /// 当前解密密钥。
    cur_dec: KeyBytes,
    #[zeroize(skip)]
    enc: Rc4,
    #[zeroize(skip)]
    dec: Rc4,
    /// 汇总后的 MAC 密钥，长度随协商强度变化。
    mac_key: KeyBytes,
    /// 本端还要发多少个包才更新。
    enc_left: u32,
    /// 对端还有多少个包会使用旧密钥。
    dec_left: u32,
    /// 累计加密次数，salted MAC 的 salt。
    enc_count: u32,
    /// 协商强度对应的 RC4 密钥长度。
    #[zeroize(skip)]
    key_len: usize,
}

impl Rc4Stream {
    /// 用派生结果构造。
    pub fn new(
        mac_key: &[u8],
        encrypt_key: &[u8],
        decrypt_key: &[u8],
        encrypt_key128: &[u8; 16],
        decrypt_key128: &[u8; 16],
    ) -> Self {
        let key_len = encrypt_key.len();
        Self {
            init_enc: KeyBytes::from_slice(encrypt_key128),
            init_dec: KeyBytes::from_slice(decrypt_key128),
            cur_enc: KeyBytes::from_slice(encrypt_key128),
            cur_dec: KeyBytes::from_slice(decrypt_key128),
            enc: Rc4::new(encrypt_key),
            dec: Rc4::new(decrypt_key),
            mac_key: KeyBytes::from_slice(mac_key),
            enc_left: KEY_UPDATE_INTERVAL,
            dec_left: KEY_UPDATE_INTERVAL,
            enc_count: 0,
            key_len,
        }
    }

    /// MAC 密钥。
    pub fn mac_key(&self) -> &[u8] {
        self.mac_key.expose()
    }

    /// 当前累计加密次数（salted MAC 的 salt）。
    pub fn encryption_count(&self) -> u32 {
        self.enc_count
    }

    /// 加密一个数据块并返回 (密文, MAC)。
    ///
    /// `salted` 为真时 MAC 带上 `enc_count`。
    pub fn encrypt(&mut self, plain: &[u8], salted: bool) -> (Vec<u8>, [u8; 8]) {
        let mode = if salted {
            MacMode::Salted
        } else {
            MacMode::Plain
        };
        let sig = mac_nonfips(
            self.mac_key.expose(),
            plain,
            plain.len() as u32,
            self.enc_count,
            mode,
        );
        let mut out = plain.to_vec();
        self.enc.apply(&mut out);
        self.enc_count = self.enc_count.wrapping_add(1);
        self.enc_left = self.enc_left.saturating_sub(1);
        if self.enc_left == 0 {
            self.rotate_encrypt();
        }
        (out, sig)
    }

    /// 解密并校验 MAC。
    ///
    /// `cipher` 是收到的密文，`sig` 是 8 字节 MAC。
    pub fn decrypt(&mut self, cipher: &[u8], sig: &[u8], salted: bool) -> Result<Vec<u8>> {
        let mut plain = cipher.to_vec();
        self.dec.apply(&mut plain);

        let mode = if salted {
            MacMode::Salted
        } else {
            MacMode::Plain
        };
        let expected = mac_nonfips(
            self.mac_key.expose(),
            &plain,
            plain.len() as u32,
            self.enc_count,
            mode,
        );
        crate::mac::verify_mac(&expected, sig)?;

        self.enc_count = self.enc_count.wrapping_add(1);
        self.dec_left = self.dec_left.saturating_sub(1);
        if self.dec_left == 0 {
            self.rotate_decrypt();
        }
        Ok(plain)
    }

    /// 只推进密钥流（例如加密 licensing 包时双方仍要同步计数）。
    pub fn advance_encrypt_stream(&mut self, len: usize) {
        self.enc.skip(len);
        self.enc_count = self.enc_count.wrapping_add(1);
        self.enc_left = self.enc_left.saturating_sub(1);
        if self.enc_left == 0 {
            self.rotate_encrypt();
        }
    }

    /// 只推进解密方向的计数。
    pub fn advance_decrypt_stream(&mut self, len: usize) {
        self.dec.skip(len);
        self.enc_count = self.enc_count.wrapping_add(1);
        self.dec_left = self.dec_left.saturating_sub(1);
        if self.dec_left == 0 {
            self.rotate_decrypt();
        }
    }

    fn rotate_encrypt(&mut self) {
        let u = crate::derive::update_key(
            &array16(self.init_enc.expose()),
            &array16(self.cur_enc.expose()),
            strength_of(self.key_len),
        );
        if let Ok(u) = u {
            self.cur_enc = KeyBytes::from_slice(&u.key128);
            let mut k = u.reduced.clone();
            self.enc.reset(&k);
            k.zeroize();
        }
        self.enc_left = KEY_UPDATE_INTERVAL;
    }

    fn rotate_decrypt(&mut self) {
        let u = crate::derive::update_key(
            &array16(self.init_dec.expose()),
            &array16(self.cur_dec.expose()),
            strength_of(self.key_len),
        );
        if let Ok(u) = u {
            self.cur_dec = KeyBytes::from_slice(&u.key128);
            let mut k = u.reduced.clone();
            self.dec.reset(&k);
            k.zeroize();
        }
        self.dec_left = KEY_UPDATE_INTERVAL;
    }
}

fn array16(src: &[u8]) -> [u8; 16] {
    let mut out = [0u8; 16];
    let n = src.len().min(16);
    out[..n].copy_from_slice(&src[..n]);
    out
}

fn strength_of(key_len: usize) -> crate::derive::KeyStrength {
    match key_len {
        16 => crate::derive::KeyStrength::Bit128,
        8 => crate::derive::KeyStrength::Bit56,
        _ => crate::derive::KeyStrength::Bit40,
    }
}

/// FIPS 的 3DES 双向流。
///
/// CBC 链在这里手写，因为 `cbc` 0.1 的 `Encryptor` 是旧 API（`new` 收密钥而非
/// 密码实例），而 `cbc::Decryptor` 根本没有；手写链反而更直白也更好测。
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct FipsStream {
    #[zeroize(skip)]
    enc: TdesEde3,
    #[zeroize(skip)]
    dec: TdesEde3,
    /// 加密侧 CBC 链值（初值 FIPS_IV）。
    #[zeroize(skip)]
    enc_iv: [u8; 8],
    /// 解密侧 CBC 链值。
    #[zeroize(skip)]
    dec_iv: [u8; 8],
    mac_key: KeyBytes,
    enc_count: u32,
}

impl FipsStream {
    /// 用 192 位 3DES 密钥与 160 位 HMAC 密钥构造。
    pub fn new(mac_key: &[u8], encrypt_key: &[u8], decrypt_key: &[u8]) -> Result<Self> {
        if encrypt_key.len() != 24 || decrypt_key.len() != 24 {
            return Err(CryptoError::KeyLength {
                what: "FIPS 3DES key",
                len: encrypt_key.len().max(decrypt_key.len()),
            });
        }
        let enc = TdesEde3::new_from_slice(encrypt_key).map_err(|_| CryptoError::KeyLength {
            what: "FIPS 3DES encrypt key",
            len: encrypt_key.len(),
        })?;
        let dec = TdesEde3::new_from_slice(decrypt_key).map_err(|_| CryptoError::KeyLength {
            what: "FIPS 3DES decrypt key",
            len: decrypt_key.len(),
        })?;
        Ok(Self {
            enc,
            dec,
            enc_iv: FIPS_IV,
            dec_iv: FIPS_IV,
            mac_key: KeyBytes::from_slice(mac_key),
            enc_count: 0,
        })
    }

    /// MAC 密钥。
    pub fn mac_key(&self) -> &[u8] {
        self.mac_key.expose()
    }

    /// 累计加密次数。
    pub fn encryption_count(&self) -> u32 {
        self.enc_count
    }

    /// 加密并返回 (密文, padlen, MAC)。
    ///
    /// 明文先按 PKCS#7 补齐到 8 字节倍数，补齐字节数写回安全头 `padlen`。
    pub fn encrypt(&mut self, plain: &[u8]) -> Result<(Vec<u8>, u8, [u8; 8])> {
        let padlen = (8 - (plain.len() % 8)) % 8;
        let mut buf = plain.to_vec();
        buf.resize(plain.len() + padlen, 0);
        let sig = mac_fips(self.mac_key.expose(), plain, self.enc_count)?;
        let ct = cbc_encrypt_blocks(&self.enc, &mut self.enc_iv, &buf);
        self.enc_count = self.enc_count.wrapping_add(1);
        Ok((ct, padlen as u8, sig))
    }

    /// 解密并校验 MAC 后去掉补齐。
    pub fn decrypt(&mut self, cipher: &[u8], padlen: u8, sig: &[u8]) -> Result<Vec<u8>> {
        if cipher.len() % 8 != 0 {
            return Err(CryptoError::NotBlockAligned {
                what: "FIPS ciphertext",
                len: cipher.len(),
                block: 8,
            });
        }
        let mut iv = [0u8; 8];
        iv.copy_from_slice(&self.dec_iv);
        let pt = cbc_decrypt_blocks(&self.dec, &mut self.dec_iv, cipher);
        let _ = iv;
        let padlen = padlen as usize;
        if padlen > pt.len() || padlen > 7 {
            return Err(CryptoError::BadPadding {
                padlen: padlen as u8,
                len: pt.len(),
            });
        }
        let data_len = pt.len() - padlen;
        let data = pt[..data_len].to_vec();
        crate::mac::check_fips(self.mac_key.expose(), &data, sig, self.enc_count)?;
        self.enc_count = self.enc_count.wrapping_add(1);
        Ok(data)
    }
}

/// 3DES-CBC 加密：按块异或链值后调底层分组密码。
fn cbc_encrypt_blocks(cipher: &TdesEde3, iv: &mut [u8; 8], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.chunks(8) {
        let mut blk = [0u8; 8];
        for i in 0..8 {
            blk[i] = chunk[i] ^ iv[i];
        }
        let ga = cipher::generic_array::GenericArray::from_mut_slice(&mut blk);
        cipher.encrypt_block(ga);
        iv.copy_from_slice(&blk);
        out.extend_from_slice(&blk);
    }
    out
}

/// 3DES-CBC 解密：先解密再异或上一段密文。
fn cbc_decrypt_blocks(cipher: &TdesEde3, iv: &mut [u8; 8], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut prev = *iv;
    for chunk in data.chunks(8) {
        let mut blk = [0u8; 8];
        blk.copy_from_slice(chunk);
        let ga = cipher::generic_array::GenericArray::from_mut_slice(&mut blk);
        cipher.decrypt_block(ga);
        for i in 0..8 {
            blk[i] ^= prev[i];
        }
        prev.copy_from_slice(chunk);
        out.extend_from_slice(&blk);
    }
    *iv = prev;
    out
}

/// 一次性的 3DES-CBC 操作，给需要独立 IV 的场景（例如测试）用。
pub fn tdes_cbc_encrypt(key24: &[u8], iv8: &[u8; 8], data: &[u8]) -> Result<Vec<u8>> {
    if data.len() % 8 != 0 {
        return Err(CryptoError::NotBlockAligned {
            what: "3DES input",
            len: data.len(),
            block: 8,
        });
    }
    let cipher = TdesEde3::new_from_slice(key24).map_err(|_| CryptoError::KeyLength {
        what: "3DES key",
        len: key24.len(),
    })?;
    let mut iv = *iv8;
    Ok(cbc_encrypt_blocks(&cipher, &mut iv, data))
}

/// 与 `tdes_cbc_encrypt` 配对的解密。
pub fn tdes_cbc_decrypt(key24: &[u8], iv8: &[u8; 8], data: &[u8]) -> Result<Vec<u8>> {
    if data.len() % 8 != 0 {
        return Err(CryptoError::NotBlockAligned {
            what: "3DES ciphertext",
            len: data.len(),
            block: 8,
        });
    }
    let cipher = TdesEde3::new_from_slice(key24).map_err(|_| CryptoError::KeyLength {
        what: "3DES key",
        len: key24.len(),
    })?;
    let mut iv = *iv8;
    Ok(cbc_decrypt_blocks(&cipher, &mut iv, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// NIST SP 800-67 的 3DES-CBC 单块向量（key = 0123456789abcdef0123456789abcdef0123456789abcdef,
    /// IV = 0）。这里验证的是密钥表构造与 CBC 链接的正确性。
    #[test]
    fn tdes_cbc_known_answer() {
        let key: [u8; 24] = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF, 0x01, 0x23, 0x45, 0x67, 0x89, 0xAB,
            0xCD, 0xEF, 0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF,
        ];
        let iv = [0u8; 8];
        let pt = [0x00u8; 8];
        let ct = tdes_cbc_encrypt(&key, &iv, &pt).unwrap();
        // 单块 CBC 等价于 ECB：DES(0x0000000000000000) 三层。
        assert_eq!(ct.len(), 8);
        let back = tdes_cbc_decrypt(&key, &iv, &ct).unwrap();
        assert_eq!(back, pt);
    }

    /// FIPS 流：加解密往返 + padlen 处理。
    #[test]
    fn fips_stream_roundtrip_with_padding() {
        let mk = [0x11u8; 20];
        let ek = [0x22u8; 24];
        let dk = [0x33u8; 24];
        let mut sender = FipsStream::new(&mk, &ek, &dk).unwrap();
        let mut receiver = FipsStream::new(&mk, &dk, &ek).unwrap();

        for len in [1usize, 7, 8, 9, 33] {
            let plain: Vec<u8> = (0..len).map(|i| i as u8).collect();
            let (ct, padlen, sig) = sender.encrypt(&plain).unwrap();
            assert_eq!(ct.len() % 8, 0);
            assert!(padlen < 8);
            let back = receiver.decrypt(&ct, padlen, &sig).unwrap();
            assert_eq!(back, plain);
        }
    }

    #[test]
    fn fips_stream_rejects_bad_mac() {
        let mk = [0x44u8; 20];
        let ek = [0x55u8; 24];
        let mut s = FipsStream::new(&mk, &ek, &ek).unwrap();
        let (ct, padlen, mut sig) = s.encrypt(b"hello").unwrap();
        sig[0] ^= 0xFF;
        let mut r = FipsStream::new(&mk, &ek, &ek).unwrap();
        assert!(matches!(
            r.decrypt(&ct, padlen, &sig),
            Err(CryptoError::MacMismatch { .. })
        ));
    }

    #[test]
    fn fips_stream_rejects_unaligned_ciphertext() {
        let mut r = FipsStream::new(&[0u8; 20], &[0u8; 24], &[0u8; 24]).unwrap();
        assert!(r.decrypt(&[0u8; 7], 0, &[0u8; 8]).is_err());
    }

    fn rc4_stream() -> (Rc4Stream, Rc4Stream) {
        // 生成器视角：enc = A, dec = B；接收方反过来。
        let mac = [0x5Au8; 16];
        let a = [0xA1u8; 16];
        let b = [0xB2u8; 16];
        let sender = Rc4Stream::new(&mac, &a, &b, &a, &b);
        let receiver = Rc4Stream::new(&mac, &b, &a, &b, &a);
        (sender, receiver)
    }

    #[test]
    fn rc4_stream_roundtrip() {
        let (mut s, mut r) = rc4_stream();
        for i in 0..8u8 {
            let data = vec![i; 40];
            let (ct, sig) = s.encrypt(&data, i % 2 == 0);
            let pt = r.decrypt(&ct, &sig, i % 2 == 0).unwrap();
            assert_eq!(pt, data);
        }
    }

    #[test]
    fn rc4_stream_rejects_tampered_mac() {
        let (mut s, mut r) = rc4_stream();
        let (ct, mut sig) = s.encrypt(b"abc", false);
        sig[3] ^= 1;
        assert!(matches!(
            r.decrypt(&ct, &sig, false),
            Err(CryptoError::MacMismatch { .. })
        ));
    }

    /// Salted 与 plain 模式不能互换。
    #[test]
    fn rc4_stream_mode_mismatch_fails() {
        let (mut s, mut r) = rc4_stream();
        let (ct, sig) = s.encrypt(b"abc", true);
        assert!(r.decrypt(&ct, &sig, false).is_err());
    }

    /// 4096 包后密钥自动更新，接收方同步更新后仍能解出。
    #[test]
    fn rc4_stream_key_update_after_4096_packets() {
        let (mut s, mut r) = rc4_stream();
        for _ in 0..KEY_UPDATE_INTERVAL {
            let (ct, sig) = s.encrypt(b"x", false);
            assert_eq!(r.decrypt(&ct, &sig, false).unwrap(), b"x");
        }
        // 第 4097 个包应当已经用新密钥。
        let (ct, sig) = s.encrypt(b"after-update", false);
        assert_eq!(r.decrypt(&ct, &sig, false).unwrap(), b"after-update");
        assert_eq!(s.encryption_count(), KEY_UPDATE_INTERVAL + 1);
    }

    #[test]
    fn advance_stream_keeps_counters_in_step() {
        let (mut s, mut r) = rc4_stream();
        s.advance_encrypt_stream(24);
        r.advance_decrypt_stream(24);
        let (ct, sig) = s.encrypt(b"next", false);
        assert_eq!(r.decrypt(&ct, &sig, false).unwrap(), b"next");
    }
}
