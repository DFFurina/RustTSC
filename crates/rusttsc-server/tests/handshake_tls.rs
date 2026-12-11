//! 端到端联调：X.224 协商应答 + TLS 握手（用 rustls 作客户端）。
//!
//! 只验证服务端连接序列的头两步，后续 MCS/能力协商需要完整客户端（见 GAPS.md）。

use std::net::SocketAddr;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use rusttsc_server::capture::Hub;
use rusttsc_server::config::Config;
use rusttsc_server::listener::Listener;
use rusttsc_server::tls;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// 不校验证书的客户端验证器：只用于本机联调。
#[derive(Debug)]
struct NoVerify;

impl ServerCertVerifier for NoVerify {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        rustls::crypto::CryptoProvider::get_default()
            .expect("provider installed")
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// X.224 Connection Request + RDP_NEG_REQ(TLS)。
fn x224_cr_tls() -> Vec<u8> {
    vec![
        0x03, 0x00, 0x00, 0x13, 0x0E, 0xE0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x08, 0x00,
        0x01, 0x00, 0x00, 0x00,
    ]
}

async fn start_server() -> (Arc<Hub>, Listener) {
    let dir = std::env::temp_dir().join(format!("rusttsc-it-{}", std::process::id()));
    let cfg = Config {
        bind: "127.0.0.1".into(),
        port: 0,
        tls: rusttsc_server::config::TlsCfg {
            dir: dir.to_string_lossy().into_owned(),
            ..Default::default()
        },
        ..Config::default()
    };
    let hub = Hub::open(&cfg.capture, Arc::new(AtomicBool::new(false))).expect("hub");
    let listener = Listener::bind_with_hub(cfg, Arc::clone(&hub))
        .await
        .expect("listener");
    (hub, listener)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn x224_negotiates_tls_and_handshake_succeeds() {
    tls::install_provider();
    let (hub, listener) = start_server().await;
    let addr: SocketAddr = listener.local_addr();
    let handle = tokio::spawn(async move {
        let _ = listener.run().await;
    });
    tokio::time::sleep(Duration::from_millis(50)).await;

    // 1) X.224 协商：服务端必须回 CC，并选中 TLS。
    let mut stream = TcpStream::connect(addr).await.expect("connect");
    stream.write_all(&x224_cr_tls()).await.expect("write cr");
    let mut buf = [0u8; 19];
    stream.read_exact(&mut buf).await.expect("read cc");
    assert_eq!(buf[0], 0x03, "tpkt version");
    assert_eq!(buf[5], 0xd0, "x224 connection confirm");
    assert_eq!(buf[11], 0x02, "rdp_neg_rsp type");
    assert_eq!(&buf[15..19], &[0x01, 0x00, 0x00, 0x00], "ssl selected");

    // 2) TLS 握手：服务端的 rustls 必须接受一个合规客户端。
    let cfg = rustls::ClientConfig::builder()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(NoVerify))
        .with_no_client_auth();
    let connector = tokio_rustls::TlsConnector::from(Arc::new(cfg));
    let name = ServerName::try_from("localhost").expect("name");
    let tls = connector.connect(name, stream).await;
    match tls {
        Ok(mut s) => {
            // 3) TLS 建立后再灌非法 MCS：服务端应报协议错误而不是崩溃。
            let junk = [0x02u8, 0xF0, 0x80, 0x7F, 0x65, 0x00, 0x02, 0x00, 0x00];
            let _ = s.write_all(&junk).await;
            let mut out = [0u8; 1];
            let _ = tokio::time::timeout(Duration::from_millis(500), s.read(&mut out)).await;
            assert!(s.get_ref().1.peer_certificates().is_some());
        }
        Err(e) => {
            // 某些环境下客户端 sock 不发送 signature_algorithms，rustls 会主动拒绝；
            // 这种情况必须明确失败，不能静默通过。
            panic!("tls handshake failed: {e}");
        }
    }

    hub.stop();
    handle.abort();
}
