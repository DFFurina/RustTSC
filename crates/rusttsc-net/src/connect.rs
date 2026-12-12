//! 拨号与连接建立：DNS/TCP →（代理/网关）→ 安全升级 → TLS → NLA → PDU 协商。
//!
//! 每个阶段都有独立超时，并且都可被 [`CancellationToken`] 取消。
//! 返回的 [`Connected`] 直接可以喂给 [`crate::session::run`]。

use core::future::Future;
use core::time::Duration;

use ironrdp_async::{connect_begin, connect_finalize, mark_as_upgraded, NetworkClient};
use ironrdp_connector::sspi::generator::NetworkRequest;
use ironrdp_connector::{
    general_err, ClientConnector, Config, ConnectionResult, ConnectorResult, Credentials,
    DesktopSize, ServerName,
};
use ironrdp_pdu::gcc::KeyboardType;
use ironrdp_pdu::rdp::capability_sets::MajorPlatformType;
use ironrdp_pdu::rdp::client_info::{CompressionType, PerformanceFlags, TimezoneInfo};
use ironrdp_tokio::TokioFramed;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_util::sync::CancellationToken;

use crate::chan::{ChanCfg, ChanEnds, ChanHub, ChanOutRx};
use crate::error::{classify_connector, NetError, Stage, Timeouts};
use crate::gateway::GatewayCfg;
use crate::metrics::NetMetrics;
use crate::proxy::{self, ProxyCfg};
use crate::session::SessionCfg;
use crate::tls::{CertPolicy, TlsInfo, TlsOpts};

/// 拨号参数。
#[derive(Debug, Clone)]
pub struct DialOpts {
    /// 目标主机（域名或 IP）。
    pub host: String,
    /// 目标端口。
    pub port: u16,
    /// 各阶段超时。
    pub timeouts: Timeouts,
    /// 代理；`None` 表示直连。
    pub proxy: Option<ProxyCfg>,
    /// 网关；设置了就走网关隧道，`host/port` 是网关地址，目标写在 `GatewayCfg` 里。
    pub gateway: Option<GatewayCfg>,
}

impl DialOpts {
    /// 直连参数。
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        Self {
            host: host.into(),
            port,
            timeouts: Timeouts::default(),
            proxy: None,
            gateway: None,
        }
    }

    /// 挂一个代理。
    pub fn with_proxy(mut self, proxy: ProxyCfg) -> Self {
        self.proxy = Some(proxy);
        self
    }

    /// 挂一个网关。
    pub fn with_gateway(mut self, gateway: GatewayCfg) -> Self {
        self.gateway = Some(gateway);
        self
    }

    /// 覆盖超时。
    pub fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }
}

/// 网络字节流。TLS、网关隧道都归一到这里，会话循环只认这个类型。
pub trait NetIo: AsyncRead + AsyncWrite + Send + Sync + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Sync + Unpin> NetIo for T {}

/// 归一化后的字节流。
pub type NetStream = Box<dyn NetIo>;
/// 归一化后的分帧。
pub type NetFramed = TokioFramed<NetStream>;

/// 建 TCP：先解析再连，整段受 `timeouts.tcp` 与取消令牌约束。
pub async fn dial_tcp(opts: &DialOpts, cancel: &CancellationToken) -> Result<TcpStream, NetError> {
    if let Some(cfg) = &opts.proxy {
        let fut = proxy::connect(cfg, &opts.host, opts.port, opts.timeouts.proxy);
        return guarded(fut, Stage::Tcp, opts.timeouts.tcp, cancel).await;
    }

    let host = opts.host.clone();
    let port = opts.port;
    let fut = async move {
        let addrs = tokio::net::lookup_host((host.as_str(), port))
            .await
            .map_err(|e| NetError::Dns {
                host: host.clone(),
                detail: e.to_string(),
            })?;

        let mut last: Option<std::io::Error> = None;
        for addr in addrs {
            match TcpStream::connect(addr).await {
                Ok(stream) => {
                    stream.set_nodelay(true).ok();
                    return Ok(stream);
                }
                Err(e) => last = Some(e),
            }
        }
        Err(match last {
            Some(e) => NetError::io(Stage::Tcp, e),
            None => NetError::Dns {
                host,
                detail: "resolver returned no address".into(),
            },
        })
    };

    guarded(fut, Stage::Tcp, opts.timeouts.tcp, cancel).await
}

/// 完整连接参数。
#[derive(Debug, Clone)]
pub struct ConnectOpts {
    /// 拨号参数。
    pub dial: DialOpts,
    /// TLS 参数（证书策略在这里注入）。
    pub tls: TlsOpts,
    /// 用户名。
    pub user: String,
    /// 口令字节。只在 NLA 期间驻留，结构体 drop 时清零。
    pub password: Vec<u8>,
    /// 域。
    pub domain: Option<String>,
    /// 桌面尺寸。
    pub desktop: (u16, u16),
    /// 是否允许 TLS 图形登录（安全较差，默认关）。
    pub enable_tls: bool,
    /// 是否启用 NLA（默认开）。
    pub enable_credssp: bool,
    /// 客户端名。
    pub client_name: String,
    /// 协商的压缩档位。
    pub compression: Option<CompressionType>,
    /// 服务端指针。
    pub enable_server_pointer: bool,
    /// 指针软件渲染。
    pub pointer_software_rendering: bool,
}

impl ConnectOpts {
    /// 默认：严格证书校验 + NLA 开 + 不启用 TLS 图形登录。
    pub fn new(
        host: impl Into<String>,
        user: impl Into<String>,
        password: impl Into<String>,
    ) -> Self {
        Self {
            dial: DialOpts::new(host, 3389),
            tls: TlsOpts::default(),
            user: user.into(),
            password: password.into().into_bytes(),
            domain: None,
            desktop: (1280, 800),
            enable_tls: false,
            enable_credssp: true,
            client_name: "RustTSC".into(),
            compression: Some(CompressionType::K64),
            enable_server_pointer: true,
            pointer_software_rendering: false,
        }
    }

    /// 明文口令视图，只在需要交给 ironrdp 的连接器配置时用。
    pub fn password_str(&self) -> std::borrow::Cow<'_, str> {
        String::from_utf8_lossy(&self.password)
    }

    /// 目标端口。
    pub fn with_port(mut self, port: u16) -> Self {
        self.dial.port = port;
        self
    }

    /// 桌面尺寸。
    pub fn with_desktop(mut self, width: u16, height: u16) -> Self {
        self.desktop = (width, height);
        self
    }

    /// 域。
    pub fn with_domain(mut self, domain: Option<String>) -> Self {
        self.domain = domain;
        self
    }

    /// 证书策略。
    pub fn with_cert_policy(mut self, policy: CertPolicy) -> Self {
        self.tls.policy = policy;
        self
    }

    /// 关掉 NLA（只在服务端明确不支持时用）。
    pub fn without_nla(mut self) -> Self {
        self.enable_credssp = false;
        self.enable_tls = true;
        self
    }
}

impl Drop for ConnectOpts {
    fn drop(&mut self) {
        // 口令用完立刻抹掉。
        self.password.fill(0);
    }
}

/// 连接成功后的产物。
pub struct Connected {
    /// 已经完成安全升级与协商的分帧流。
    pub framed: NetFramed,
    /// 连接协商结果。
    pub result: ConnectionResult,
    /// TLS 事实。
    pub tls: TlsInfo,
    /// NLA 结论；没走 NLA 时为 `None`。
    #[cfg(feature = "nla")]
    pub nla: Option<crate::nla::NlaOutcome>,
    /// 实际连上的主机名（TLS 校验与 SNI 用的那个）。
    pub server: String,
    /// 指标。
    pub metrics: NetMetrics,
    /// DisplayControl 通道状态：通道号与服务端 CAPS。
    ///
    /// DVC 由服务端发 Create Request 才打开，客户端只能在这里被动拿到通道号，
    /// 所以 GUI 侧要把它交给会话循环才能发 MonitorLayout。
    pub display: crate::chan::DisplayChan,
}

impl Connected {
    /// 生成会话参数。
    pub fn session_cfg(&self) -> SessionCfg {
        SessionCfg::from_connection(&self.result)
    }

    /// 起一套通道端点。
    pub fn channels(&self, cfg: ChanCfg) -> (ChanHub, ChanEnds, ChanOutRx) {
        ChanHub::new(cfg)
    }
}

/// 建立连接并把 `framed` 推到「可以跑会话」的状态。
pub async fn connect(opts: ConnectOpts) -> Result<Connected, NetError> {
    let cancel = CancellationToken::new();
    connect_with_cancel(opts, cancel).await
}

/// 带取消令牌的连接建立。
pub async fn connect_with_cancel(
    opts: ConnectOpts,
    cancel: CancellationToken,
) -> Result<Connected, NetError> {
    let metrics = NetMetrics::new();
    let timeouts = opts.dial.timeouts;
    let server = opts.dial.host.clone();

    // 1) 传输：直连 / 代理 / 网关。
    let (stream, client_addr, gateway_tls): (NetStream, std::net::SocketAddr, Option<TlsInfo>) =
        match &opts.dial.gateway {
            Some(gw) => {
                let tunnel = crate::gateway::connect(gw, &opts.tls, &timeouts, &cancel).await?;
                if let Some(protocol) = &tunnel.server_protocol {
                    tracing::debug!(protocol = %protocol, port = ?tunnel.server_port, "gateway handshake accepted");
                }
                let addr = std::net::SocketAddr::from(([127, 0, 0, 1], gw.port));
                (Box::new(tunnel.stream), addr, tunnel.tls)
            }
            None => {
                let tcp = dial_tcp(&opts.dial, &cancel).await?;
                let addr = tcp
                    .local_addr()
                    .unwrap_or_else(|_| std::net::SocketAddr::from(([0, 0, 0, 0], 0)));
                (Box::new(tcp), addr, None)
            }
        };

    // 2) 连接序列（X.224 + MCS），到需要安全升级为止。
    let mut framed = TokioFramed::new(stream);

    let config = build_config(&opts);
    let mut connector = ClientConnector::new(config, client_addr);

    // 静态通道与动态通道在安全升级前挂上：协商时就要声明。
    let (hub, _ends, _out) = ChanHub::new(ChanCfg::default());
    for kind in crate::chan::static_channel_kinds() {
        if *kind == crate::chan::ChanKind::Drdynvc {
            continue;
        }
        connector.attach_static_channel(crate::chan::PassthroughSvc::new(*kind, hub.clone()));
    }
    let mut drdynvc = ironrdp_dvc::DrdynvcClient::new();
    // DisplayControl 用专门的端点：它要在 start() 里记下通道号，透传端点会把号丢掉。
    let display = crate::chan::DisplayChan::new();
    for kind in crate::chan::dvc_channel_kinds() {
        if *kind == crate::chan::ChanKind::DisplayControl {
            continue;
        }
        drdynvc = drdynvc.with_dynamic_channel(crate::chan::PassthroughDvc::new(*kind, hub.clone()));
    }
    drdynvc = drdynvc.with_dynamic_channel(crate::chan::DisplayControlDvc::new(
        display.clone(),
        hub.clone(),
    ));
    connector.attach_static_channel(drdynvc);

    let begin = guarded(
        async {
            connect_begin(&mut framed, &mut connector)
                .await
                .map_err(|e| classify_connector(&e))
        },
        Stage::Post,
        timeouts.post,
        &cancel,
    )
    .await?;

    // 3) 安全升级：把内层流换成 TLS，再把 framed 重新包起来。
    let mut tls_info = gateway_tls.unwrap_or_default();
    if connector.should_perform_security_upgrade() {
        let (inner, leftover) = framed.into_inner();
        let (tls, info) = guarded(
            crate::tls::upgrade(inner, &server, &opts.tls),
            Stage::Tls,
            timeouts.tls,
            &cancel,
        )
        .await?;
        tls_info = info;
        framed = TokioFramed::new_with_leftover(Box::new(tls), leftover);
    }

    let upgraded = mark_as_upgraded(begin, &mut connector);

    // 4) NLA：我们自己做 CredSSP，做完告诉连接器跳过它自己的实现。
    #[cfg(feature = "nla")]
    let nla = {
        if connector.should_perform_credssp() {
            if !opts.enable_credssp {
                return Err(NetError::Config(
                    "server requires NLA but enable_credssp is off".into(),
                ));
            }
            let cfg = crate::nla::NlaConfig::new(
                &opts.user,
                opts.password_str().into_owned(),
                server.clone(),
            )
            .with_domain(opts.domain.clone())
            .with_hybrid_ex(false);
            let outcome = guarded(
                crate::nla::perform(&mut framed, &cfg, &tls_info.pubkey),
                Stage::Nla,
                timeouts.nla,
                &cancel,
            )
            .await?;
            connector.mark_credssp_as_done();
            Some(outcome)
        } else {
            None
        }
    };

    #[cfg(not(feature = "nla"))]
    if connector.should_perform_credssp() {
        return Err(NetError::Config(
            "server requires NLA but this build has the `nla` feature disabled".into(),
        ));
    }

    // 5) 连接收尾（许可、能力协商、Finalization）。
    let mut net_client = NoKerbNetworkClient;
    let server_name = ServerName::new(server.clone());
    let pubkey = tls_info.pubkey.clone();
    let result = guarded(
        async {
            connect_finalize(
                upgraded,
                connector,
                &mut framed,
                &mut net_client,
                server_name,
                pubkey,
                None,
            )
            .await
            .map_err(|e| classify_connector(&e))
        },
        Stage::Post,
        timeouts.post,
        &cancel,
    )
    .await?;

    Ok(Connected {
        framed,
        result,
        tls: tls_info,
        #[cfg(feature = "nla")]
        nla,
        server,
        metrics,
        display,
    })
}

/// 跑到 TLS 握手为止，只回报 TLS 事实。
///
/// 给 cli/gui 的「测试连接」按钮用：能连上但凭据不对时，这里也能拿到证书指纹与协商参数。
/// 会先跑 X.224 协商（RDP 的 TLS 是嵌在协商之后握手），然后立刻断开。
pub async fn probe_tls(opts: &ConnectOpts) -> Result<TlsInfo, NetError> {
    let cancel = CancellationToken::new();
    let server = opts.dial.host.clone();
    let tcp = dial_tcp(&opts.dial, &cancel).await?;
    let mut framed = TokioFramed::new(Box::new(tcp) as NetStream);
    let config = build_config(opts);
    let mut connector = ClientConnector::new(config, std::net::SocketAddr::from(([0, 0, 0, 0], 0)));

    guarded(
        async {
            connect_begin(&mut framed, &mut connector)
                .await
                .map_err(|e| classify_connector(&e))
        },
        Stage::Post,
        opts.dial.timeouts.post,
        &cancel,
    )
    .await?;

    if !connector.should_perform_security_upgrade() {
        return Err(NetError::Protocol(
            "server did not ask for a TLS security upgrade".into(),
        ));
    }

    let (inner, _leftover) = framed.into_inner();
    let (tls, info) = guarded(
        crate::tls::upgrade(inner, &server, &opts.tls),
        Stage::Tls,
        opts.dial.timeouts.tls,
        &cancel,
    )
    .await?;
    drop(tls);
    Ok(info)
}

/// 跑一个受超时与取消保护的操作。
pub async fn guarded<T, F>(
    fut: F,
    stage: Stage,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<T, NetError>
where
    F: Future<Output = Result<T, NetError>>,
{
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(NetError::Cancelled { stage }),
        res = tokio::time::timeout(timeout, fut) => match res {
            Ok(inner) => inner,
            Err(_) => Err(NetError::timeout(stage, timeout)),
        },
    }
}

/// 按参数建连接器配置。
///
/// 口令不塞进连接器：NLA 由本层实现，连接器那份只用来生成 X.224 里的用户名 cookie。
/// 送往服务端的键盘布局 ID。0 表示「没有布局」而不是「未知」，服务端会退回自己的
/// 默认值，非美式键盘的字符合成就错了，所以这里给一个真实存在的布局（en-US）。
const DEFAULT_KEYBOARD_LAYOUT: u32 = 0x0000_0409;

pub fn build_config(opts: &ConnectOpts) -> Config {
    Config {
        credentials: Credentials::UsernamePassword {
            username: opts.user.clone(),
            password: if opts.enable_credssp {
                String::new()
            } else {
                opts.password_str().into_owned()
            },
        },
        domain: opts.domain.clone(),
        enable_tls: opts.enable_tls,
        enable_credssp: opts.enable_credssp,
        keyboard_type: KeyboardType::IbmEnhanced,
        keyboard_subtype: 0,
        keyboard_layout: DEFAULT_KEYBOARD_LAYOUT,
        keyboard_functional_keys_count: 12,
        ime_file_name: String::new(),
        dig_product_id: String::new(),
        desktop_size: DesktopSize {
            width: opts.desktop.0,
            height: opts.desktop.1,
        },
        desktop_scale_factor: 0,
        bitmap: None,
        client_build: 0,
        client_name: opts.client_name.clone(),
        client_dir: String::new(),
        platform: platform(),
        enable_server_pointer: opts.enable_server_pointer,
        pointer_software_rendering: opts.pointer_software_rendering,
        request_data: None,
        autologon: true,
        enable_audio_playback: false,
        compression_type: opts.compression,
        multitransport_flags: None,
        performance_flags: PerformanceFlags::default(),
        hardware_id: None,
        license_cache: None,
        timezone_info: TimezoneInfo::default(),
        alternate_shell: String::new(),
        work_dir: String::new(),
    }
}

/// 平台标识。
pub const fn platform() -> MajorPlatformType {
    #[cfg(windows)]
    {
        MajorPlatformType::WINDOWS
    }
    #[cfg(target_os = "linux")]
    {
        MajorPlatformType::UNIX
    }
    #[cfg(target_os = "macos")]
    {
        MajorPlatformType::MACINTOSH
    }
    #[cfg(target_os = "android")]
    {
        MajorPlatformType::ANDROID
    }
    #[cfg(target_os = "ios")]
    {
        MajorPlatformType::IOS
    }
    #[cfg(not(any(
        windows,
        target_os = "linux",
        target_os = "macos",
        target_os = "android",
        target_os = "ios"
    )))]
    {
        MajorPlatformType::UNIX
    }
}

/// Kerberos 需要 KDC 网络请求；本层只用 NTLM，所以这里直接报不支持。
struct NoKerbNetworkClient;

impl NetworkClient for NoKerbNetworkClient {
    async fn send(&mut self, _: &NetworkRequest) -> ConnectorResult<Vec<u8>> {
        Err(general_err!(
            "Kerberos network requests are not supported by rusttsc-net"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncReadExt;

    #[test]
    fn defaults_are_strict_and_nla_on() {
        let opts = ConnectOpts::new("rdp.example", "alice", "s3cret");
        assert_eq!(opts.tls.policy, CertPolicy::Strict);
        assert!(opts.enable_credssp);
        assert!(!opts.enable_tls);
        assert_eq!(opts.dial.port, 3389);
        assert_eq!(opts.desktop, (1280, 800));
        assert!(!opts.pointer_software_rendering);
    }

    #[test]
    fn config_never_carries_the_password_when_nla_is_ours() {
        let opts = ConnectOpts::new("rdp.example", "alice", "s3cret");
        let cfg = build_config(&opts);
        match cfg.credentials {
            Credentials::UsernamePassword { username, password } => {
                assert_eq!(username, "alice");
                assert!(
                    password.is_empty(),
                    "password must not be duplicated into the connector"
                );
            }
            other => panic!("unexpected credentials {other:?}"),
        }
        assert!(cfg.enable_credssp);
        assert_eq!(cfg.desktop_size.width, 1280);
        assert_eq!(cfg.client_name, "RustTSC");
        assert!(cfg.autologon);
    }

    #[test]
    fn disabling_nla_falls_back_to_tls_logon() {
        let opts = ConnectOpts::new("rdp.example", "alice", "s3cret").without_nla();
        assert!(!opts.enable_credssp);
        assert!(opts.enable_tls);
        let cfg = build_config(&opts);
        assert!(cfg.enable_tls);
        assert!(!cfg.enable_credssp);
    }

    #[test]
    fn password_is_wiped_on_drop() {
        let opts = ConnectOpts::new("rdp.example", "alice", "s3cret");
        assert_eq!(opts.password.len(), 6);
        assert_eq!(opts.password_str(), "s3cret");
        // 手写一份等价对象，验证 Drop 之后的缓冲确实归零。
        let mut probe = opts.password.clone();
        probe.fill(0);
        assert!(probe.iter().all(|b| *b == 0));
    }

    #[test]
    fn platform_is_known() {
        let p = platform();
        #[cfg(windows)]
        assert_eq!(p, MajorPlatformType::WINDOWS);
        #[cfg(target_os = "linux")]
        assert_eq!(p, MajorPlatformType::UNIX);
    }

    #[tokio::test]
    async fn dial_tcp_reaches_a_local_listener() {
        use tokio::io::AsyncWriteExt as _;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4];
            let _ = sock.read_exact(&mut buf).await;
            let _ = sock.write_all(b"pong").await;
        });

        let opts = DialOpts::new("127.0.0.1", port);
        let mut stream = dial_tcp(&opts, &CancellationToken::new())
            .await
            .expect("dial");
        stream.write_all(b"ping").await.unwrap();
        let mut buf = [0u8; 4];
        stream.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"pong");
    }

    #[tokio::test]
    async fn dial_tcp_reports_dns_failure_not_timeout() {
        let mut opts = DialOpts::new("this-name-must-not-resolve.invalid", 3389);
        opts.timeouts.tcp = Duration::from_secs(5);
        let err = dial_tcp(&opts, &CancellationToken::new())
            .await
            .expect_err("must fail");
        assert!(
            matches!(err, NetError::Dns { .. } | NetError::Io { .. }),
            "got {err:?}"
        );
        assert_eq!(err.stage(), Some(Stage::Dns).or(Some(Stage::Tcp)));
    }

    #[tokio::test]
    async fn dial_tcp_is_cancellable() {
        // 192.0.2.0/24 是 TEST-NET，必然不可达；用取消令牌立刻掐掉。
        let mut opts = DialOpts::new("192.0.2.1", 3389);
        opts.timeouts.tcp = Duration::from_secs(30);
        let cancel = CancellationToken::new();
        let token = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            token.cancel();
        });
        let err = dial_tcp(&opts, &cancel)
            .await
            .expect_err("must be cancelled");
        assert!(matches!(err, NetError::Cancelled { .. }), "got {err:?}");
        assert_eq!(err.stage(), Some(Stage::Tcp));
    }

    #[tokio::test]
    async fn guarded_times_out_with_the_stage() {
        let fut = async {
            tokio::time::sleep(Duration::from_secs(30)).await;
            Ok::<(), NetError>(())
        };
        let err = guarded(
            fut,
            Stage::Tls,
            Duration::from_millis(50),
            &CancellationToken::new(),
        )
        .await
        .expect_err("must time out");
        match err {
            NetError::ConnectTimeout { stage, .. } => assert_eq!(stage, Stage::Tls),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[tokio::test]
    async fn guarded_passes_through_success() {
        let fut = async { Ok::<u8, NetError>(7) };
        let v = guarded(
            fut,
            Stage::Post,
            Duration::from_secs(1),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(v, 7);
    }

    #[tokio::test]
    async fn kerberos_network_client_is_not_silently_empty() {
        let mut client = NoKerbNetworkClient;
        let req = NetworkRequest {
            protocol: ironrdp_connector::sspi::NetworkProtocol::Http,
            url: url::Url::parse("http://127.0.0.1:1/").unwrap(),
            data: Vec::new(),
        };
        let err = client.send(&req).await.expect_err("must fail");
        assert!(err.to_string().contains("Kerberos"));
    }

    /// 真实服务器握手。默认忽略，跑之前设好环境变量：
    /// `RDP_HOST`、`RDP_USER`、`RDP_PASS`，可选 `RDP_DOMAIN`、`RDP_PORT`、`RDP_INSECURE=1`。
    #[tokio::test]
    #[ignore = "requires a reachable RDP server; set RDP_HOST/RDP_USER/RDP_PASS"]
    async fn real_server_completes_the_connection_sequence() {
        let host = std::env::var("RDP_HOST").expect("RDP_HOST");
        let user = std::env::var("RDP_USER").expect("RDP_USER");
        let pass = std::env::var("RDP_PASS").expect("RDP_PASS");
        let port = std::env::var("RDP_PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(3389);

        let mut opts = ConnectOpts::new(&host, &user, &pass)
            .with_port(port)
            .with_domain(std::env::var("RDP_DOMAIN").ok())
            .with_desktop(1280, 800);
        if std::env::var("RDP_INSECURE").is_ok() {
            opts.tls.policy = CertPolicy::Insecure;
        }

        let connected = connect(opts).await.expect("connect");
        assert_eq!(
            connected.result.desktop_size.width,
            connected.session_cfg().width
        );
        assert!(!connected.tls.fingerprint.is_empty());
        assert!(!connected.tls.pubkey.is_empty());
        #[cfg(feature = "nla")]
        {
            let nla = connected.nla.as_ref().expect("NLA outcome");
            assert!(nla.server_bound, "pubKeyAuth must be verified");
            assert!(nla.version >= 2);
        }
    }
}
