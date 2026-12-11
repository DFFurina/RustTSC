//! RDP 密码学：RC4、3DES、MAC、密钥派生、证书策略。
//!
//! 标准 RDP 安全（PROTOCOL_RDP）需要的全部原语都在这里；
//! TLS/CredSSP 路径只用到密钥零化与证书校验的部分。

pub mod derive;
pub mod error;
pub mod header;
pub mod keymat;
pub mod mac;
pub mod rc4;
pub mod symmetric;
pub mod util;

pub use derive::{
    expand_odd_parity, final_hash, is_zero32, le32_pair, random32, random_vec, reduce_entropy,
    salted_hash, update_key, FipsKeys, KeyStrength, KeyUpdate, Randoms, SessionKeys,
};
pub use error::{CertError, CryptoError, Redacted, Result};
pub use header::{
    flags, fp_flags, BasicHeader, FastPathHeader, FipsHeader, NonFipsHeader, TSFIPS_HEADER_LEN,
    TSFIPS_VERSION1,
};
pub use keymat::{Key16, KeyBytes};
pub use mac::{
    check_fips, check_nonfips, hmac_md5, mac_fips, mac_nonfips, verify_mac, MacMode, PAD1, PAD2,
};
pub use rc4::{ksa_sbox, Rc4};
pub use symmetric::{
    tdes_cbc_decrypt, tdes_cbc_encrypt, FipsStream, Rc4Stream, FIPS_IV, KEY_UPDATE_INTERVAL,
};
pub use util::{
    ascii_upper_utf16_units, ct_choice, ct_eq, first_bits, hex_decode, hex_lower, last_bits,
    last_bits_of_first, le_u32, read_le_u32, salted,
};

#[cfg(test)]
mod tests {
    #[test]
    fn crypto_crate_compiles() {}
}
