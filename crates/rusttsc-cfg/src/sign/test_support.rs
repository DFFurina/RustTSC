//! 测试用的最小自签证书构造器。
//!
//! 只用来喂 [`crate::sign`] 的签名/验签路径，不参与生产构建。
//! `sign.rs` 里的测试通过 `crate::sign::test_support::make_self_signed` 引用它，
//! 因此必须是 `sign` 的子模块（放在 `tests` 模块内部会让该路径解析失败）。

use rsa::pkcs1::EncodeRsaPublicKey;
use rsa::pkcs1v15::SigningKey;
use rsa::signature::{SignatureEncoding, Signer};
use rsa::RsaPrivateKey;
use sha2::Sha256;

use super::{Der, OID_RSA};

/// X.509 Name：CN=rusttsc-test
fn name() -> Vec<u8> {
    // SEQUENCE { SET { SEQUENCE { OID 2.5.4.3, UTF8String "rusttsc-test" } } }
    let oid = Der::oid(&[0x55, 0x04, 0x03]);
    let val = Der::tlv(0x0C, b"rusttsc-test");
    let atv = Der::seq(&[oid, val].concat());
    let rdn = Der::set(&atv);
    Der::seq(&rdn)
}

/// 用给定私钥生成一张最小自签证书的 DER。
pub fn make_self_signed(key: &RsaPrivateKey) -> Vec<u8> {
    let spki_doc = key.to_public_key().to_pkcs1_der().unwrap();
    let spki_inner: Vec<u8> = spki_doc.as_bytes().to_vec();
    let alg = Der::seq(&[Der::oid(OID_RSA), Der::null()].concat());
    let mut bits = vec![0x00u8];
    bits.extend_from_slice(&spki_inner);
    let spki = Der::seq(&[alg.clone(), Der::tlv(0x03, &bits)].concat());
    let name = name();
    // UTCTime "250101000000Z"
    let validity = Der::seq(
        &[
            Der::tlv(0x17, b"250101000000Z"),
            Der::tlv(0x17, b"350101000000Z"),
        ]
        .concat(),
    );
    let tbs = Der::seq(
        &[
            // version [0] EXPLICIT：必须是 A0 包住 INTEGER 2，不能直接写 INTEGER。
            // 少了这层包裹，serial 的位置整体左移，按固定偏移解析的 X.509 读取器会
            // 报 "expected tag 0x02, got 0x30"。
            Der::ctx(0, &Der::int_u(2)),
            Der::int_u(0x1234_5678), // serial
            alg.clone(),
            name.clone(),
            validity,
            name.clone(),
            spki,
        ]
        .concat(),
    );

    let signing_key = SigningKey::<Sha256>::new(key.clone());
    let sig = signing_key.try_sign(&tbs).unwrap();
    Der::seq(
        &[
            tbs,
            alg,
            Der::tlv(0x03, &[&[0x00u8][..], &sig.to_vec()].concat()),
        ]
        .concat(),
    )
}
