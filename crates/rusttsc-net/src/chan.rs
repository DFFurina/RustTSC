//! 虚拟通道：静态通道 + 动态通道（DRDYNVC）的注册、分发、分片重组、背压与优先级。
//!
//! 线级分片由 ironrdp-svc（`CHANNEL_PDU_LENGTH`）与 ironrdp-dvc（DataFirst/Data）负责；
//! 本层负责的是**端点消息边界**：对透传类通道加 4 字节长度头做分片重组，
//! 让上层每次拿到的都是一条完整消息。
//!
//! 出方向按优先级分三条有界队列（hi/mid/lo），写侧用 `biased` select 先取高优先级。
//! 队列满时丢包并计数，不阻塞会话循环。

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use ironrdp_core::{impl_as_any, Encode, EncodeResult, WriteCursor};
use ironrdp_dvc::{DvcEncode, DvcMessage, DvcProcessor};
use ironrdp_pdu::gcc::ChannelName;
use ironrdp_pdu::PduResult;
use ironrdp_svc::{SvcClientProcessor, SvcMessage, SvcProcessor};
use rusttsc_pdu::cursor::{Reader, Writer};
use rusttsc_pdu::disp::{self, DisplayCaps, MonitorLayout, MonitorLayoutPdu};
use tokio::sync::mpsc;

use crate::error::{NetError, Stage};

/// 通道种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChanKind {
    /// 设备重定向（`rdpdr`）。
    Rdpdr,
    /// 剪贴板（`cliprdr`）。
    Cliprdr,
    /// 音频输出（`rdpsnd`）。
    Rdpsnd,
    /// RemoteApp（`rail`）。
    Rail,
    /// 动态通道控制（`drdynvc`）。
    Drdynvc,
    /// 图形管线（`Microsoft::Windows::RDS::Graphics`）。
    Gfx,
    /// 动态分辨率（`Microsoft::Windows::RDS::DisplayControl`）。
    DisplayControl,
    /// 触摸/笔输入（`Microsoft::Windows::RDS::Input`）。
    Input,
    /// 其它通道，按名字透传。
    Other,
}

impl ChanKind {
    /// 静态通道名（含结尾 NUL 的 8 字节）。
    pub const fn static_name8(self) -> Option<&'static [u8; 8]> {
        match self {
            Self::Rdpdr => Some(b"rdpdr\0\0\0"),
            Self::Cliprdr => Some(b"cliprdr\0"),
            Self::Rdpsnd => Some(b"rdpsnd\0\0"),
            Self::Rail => Some(b"rail\0\0\0\0"),
            Self::Drdynvc => Some(b"drdynvc\0"),
            _ => None,
        }
    }

    /// 动态通道名。
    pub const fn dvc_name(self) -> Option<&'static str> {
        match self {
            Self::Gfx => Some("Microsoft::Windows::RDS::Graphics"),
            Self::DisplayControl => Some("Microsoft::Windows::RDS::DisplayControl"),
            Self::Input => Some("Microsoft::Windows::RDS::Input"),
            _ => None,
        }
    }

    /// 紧凑索引，用于计数数组。
    pub const fn index(self) -> usize {
        match self {
            Self::Rdpdr => 0,
            Self::Cliprdr => 1,
            Self::Rdpsnd => 2,
            Self::Rail => 3,
            Self::Drdynvc => 4,
            Self::Gfx => 5,
            Self::DisplayControl => 6,
            Self::Input => 7,
            Self::Other => 8,
        }
    }

    /// 优先级挡位。
    pub const fn priority(self) -> Pri {
        match self {
            Self::DisplayControl | Self::Input | Self::Rail => Pri::Hi,
            Self::Cliprdr | Self::Rdpsnd | Self::Other => Pri::Mid,
            Self::Rdpdr | Self::Gfx | Self::Drdynvc => Pri::Lo,
        }
    }

    /// 这条通道的端点是不是由本层加长度头分片的。
    pub const fn framed(self) -> bool {
        // rdpdr/cliprdr/rdpsnd/gfx/displaycontrol 自带消息长度，直接透传。
        matches!(self, Self::Rail | Self::Input | Self::Other)
    }

    /// 是否需要本层做分片重组。
    pub const fn name(self) -> &'static str {
        match self {
            Self::Rdpdr => "rdpdr",
            Self::Cliprdr => "cliprdr",
            Self::Rdpsnd => "rdpsnd",
            Self::Rail => "rail",
            Self::Drdynvc => "drdynvc",
            Self::Gfx => "Microsoft::Windows::RDS::Graphics",
            Self::DisplayControl => "Microsoft::Windows::RDS::DisplayControl",
            Self::Input => "Microsoft::Windows::RDS::Input",
            Self::Other => "other",
        }
    }

    /// 由静态通道名解析。
    pub fn from_static_name(name: &str) -> Self {
        match name.to_ascii_lowercase().trim_end_matches('\0') {
            "rdpdr" => Self::Rdpdr,
            "cliprdr" => Self::Cliprdr,
            "rdpsnd" => Self::Rdpsnd,
            "rail" => Self::Rail,
            "drdynvc" => Self::Drdynvc,
            _ => Self::Other,
        }
    }

    /// 由动态通道名解析。
    pub fn from_dvc_name(name: &str) -> Self {
        match name {
            "Microsoft::Windows::RDS::Graphics" => Self::Gfx,
            "Microsoft::Windows::RDS::DisplayControl" => Self::DisplayControl,
            "Microsoft::Windows::RDS::Input" => Self::Input,
            _ => Self::Other,
        }
    }
}

/// 通道优先级挡位。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Pri {
    /// 高：输入、动态分辨率、RemoteApp。
    Hi,
    /// 中：剪贴板、音频。
    Mid,
    /// 低：设备重定向、图形管线大流量。
    Lo,
}

/// 通道数（含 `Other`）。
pub const CHAN_SLOTS: usize = 9;

/// 会话里注册的静态通道。
pub const STATIC_CHANNELS: [ChanKind; 5] = [
    ChanKind::Rdpdr,
    ChanKind::Cliprdr,
    ChanKind::Rdpsnd,
    ChanKind::Rail,
    ChanKind::Drdynvc,
];

/// 会话里注册的动态通道。
pub const DVC_CHANNELS: [ChanKind; 3] = [ChanKind::Gfx, ChanKind::DisplayControl, ChanKind::Input];

/// 入站通道数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChanIn {
    /// 通道种类。
    pub kind: ChanKind,
    /// DVC 通道号；静态通道为 0。
    pub chan_id: u32,
    /// 完整消息载荷。
    pub payload: Vec<u8>,
}

/// 出站通道数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChanOut {
    /// 通道种类。
    pub kind: ChanKind,
    /// DVC 通道号；静态通道为 0。
    pub chan_id: u32,
    /// 载荷（未分片的完整消息）。
    pub payload: Vec<u8>,
}

/// 通道队列配置。
#[derive(Debug, Clone, Copy)]
pub struct ChanCfg {
    /// 单条队列深度。
    pub queue: usize,
    /// 分片大小上限。
    pub chunk: usize,
}

impl Default for ChanCfg {
    fn default() -> Self {
        Self {
            queue: 64,
            chunk: 16 * 1024,
        }
    }
}

/// 每类通道的收发计数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ChanCount {
    /// 入站消息数。
    pub inbound: u64,
    /// 出站消息数。
    pub outbound: u64,
    /// 因队列满丢掉的消息数。
    pub dropped: u64,
}

/// 通道指标。
#[derive(Debug, Clone)]
pub struct ChanStats {
    inner: Arc<[AtomicU64]>,
}

impl Default for ChanStats {
    fn default() -> Self {
        Self::new()
    }
}

impl ChanStats {
    /// 全零计数。
    pub fn new() -> Self {
        Self {
            inner: Arc::from(new_slots()),
        }
    }

    fn bump(&self, kind: ChanKind, field: usize) {
        self.inner[kind.index() * 3 + field].fetch_add(1, Ordering::Relaxed);
    }

    /// 取某一类通道的计数。
    pub fn of(&self, kind: ChanKind) -> ChanCount {
        ChanCount {
            inbound: self.inner[kind.index() * 3].load(Ordering::Relaxed),
            outbound: self.inner[kind.index() * 3 + 1].load(Ordering::Relaxed),
            dropped: self.inner[kind.index() * 3 + 2].load(Ordering::Relaxed),
        }
    }

    /// 全部丢掉的消息数。
    pub fn dropped_total(&self) -> u64 {
        (0..CHAN_SLOTS)
            .map(|i| self.inner[i * 3 + 2].load(Ordering::Relaxed))
            .sum()
    }
}

fn new_slots() -> Vec<AtomicU64> {
    (0..CHAN_SLOTS * 3).map(|_| AtomicU64::new(0)).collect()
}

/// 交给上层的端点：读入站、写出站。
pub struct ChanEnds {
    /// 每类通道的入站接收端。
    pub inbound: Vec<(ChanKind, mpsc::Receiver<ChanIn>)>,
    /// 高优先级出站发送端。
    pub out_hi: mpsc::Sender<ChanOut>,
    /// 中优先级出站发送端。
    pub out_mid: mpsc::Sender<ChanOut>,
    /// 低优先级出站发送端。
    pub out_lo: mpsc::Sender<ChanOut>,
    /// 指标。
    pub stats: ChanStats,
}

/// 网络侧会话循环持有的出站接收端。
pub struct ChanOutRx {
    hi: mpsc::Receiver<ChanOut>,
    mid: mpsc::Receiver<ChanOut>,
    lo: mpsc::Receiver<ChanOut>,
}

impl ChanOutRx {
    /// 按优先级取出站数据，高优先级先出，取到就计数。
    pub async fn recv(&mut self, hub: &ChanHub) -> Option<ChanOut> {
        let msg = tokio::select! {
            biased;
            Some(msg) = self.hi.recv() => msg,
            Some(msg) = self.mid.recv() => msg,
            Some(msg) = self.lo.recv() => msg,
            else => return None,
        };
        hub.note_outbound(msg.kind);
        Some(msg)
    }
}

/// 网络侧持有的通道中枢。
#[derive(Clone, Debug)]
pub struct ChanHub {
    inbound: Arc<[Option<mpsc::Sender<ChanIn>>; CHAN_SLOTS]>,
    stats: ChanStats,
    cfg: ChanCfg,
}

impl ChanHub {
    /// 建中枢、上层端点与出站接收端。
    pub fn new(cfg: ChanCfg) -> (Self, ChanEnds, ChanOutRx) {
        let stats = ChanStats::new();
        let mut receivers: Vec<(ChanKind, mpsc::Receiver<ChanIn>)> = Vec::with_capacity(CHAN_SLOTS);
        let mut outbound: [Option<mpsc::Sender<ChanIn>>; CHAN_SLOTS] =
            std::array::from_fn(|_| None);

        for kind in all_kinds() {
            let (tx, rx) = mpsc::channel(cfg.queue);
            outbound[kind.index()] = Some(tx);
            receivers.push((kind, rx));
        }

        let (hi_tx, hi_rx) = mpsc::channel(cfg.queue);
        let (mid_tx, mid_rx) = mpsc::channel(cfg.queue);
        let (lo_tx, lo_rx) = mpsc::channel(cfg.queue);

        let hub = Self {
            inbound: Arc::new(outbound),
            stats: stats.clone(),
            cfg,
        };
        let ends = ChanEnds {
            inbound: receivers,
            out_hi: hi_tx,
            out_mid: mid_tx,
            out_lo: lo_tx,
            stats,
        };
        let out_rx = ChanOutRx {
            hi: hi_rx,
            mid: mid_rx,
            lo: lo_rx,
        };
        (hub, ends, out_rx)
    }

    /// 分片上限。
    pub fn chunk(&self) -> usize {
        self.cfg.chunk
    }

    /// 指标。
    pub fn stats(&self) -> &ChanStats {
        &self.stats
    }

    /// 收一条通道数据。队列满时丢掉并计数，不阻塞。
    pub fn inbound(&self, in_msg: ChanIn) -> Result<(), NetError> {
        let kind = in_msg.kind;
        let Some(sender) = self.inbound[kind.index()].as_ref() else {
            return Err(NetError::Config(format!(
                "channel {} not registered",
                kind.name()
            )));
        };
        match sender.try_send(in_msg) {
            Ok(()) => {
                self.stats.bump(kind, 0);
                Ok(())
            }
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.stats.bump(kind, 2);
                Ok(())
            }
            Err(mpsc::error::TrySendError::Closed(_)) => Err(NetError::Disconnected(format!(
                "channel {} endpoint closed",
                kind.name()
            ))),
        }
    }

    /// 记一次出站。
    pub fn note_outbound(&self, kind: ChanKind) {
        self.stats.bump(kind, 1);
    }
}

fn all_kinds() -> [ChanKind; CHAN_SLOTS] {
    [
        ChanKind::Rdpdr,
        ChanKind::Cliprdr,
        ChanKind::Rdpsnd,
        ChanKind::Rail,
        ChanKind::Drdynvc,
        ChanKind::Gfx,
        ChanKind::DisplayControl,
        ChanKind::Input,
        ChanKind::Other,
    ]
}

impl ChanEnds {
    /// 按种类选队列。
    pub async fn send(&self, msg: ChanOut) -> Result<(), NetError> {
        if let Err(e) = self.pick(msg.kind).send(msg).await {
            return Err(NetError::Disconnected(format!(
                "channel outbound closed: {e}"
            )));
        }
        Ok(())
    }

    fn pick(&self, kind: ChanKind) -> &mpsc::Sender<ChanOut> {
        match kind.priority() {
            Pri::Hi => &self.out_hi,
            Pri::Mid => &self.out_mid,
            Pri::Lo => &self.out_lo,
        }
    }

    /// 分片后发送。
    pub async fn send_fragmented(&self, msg: ChanOut, chunk: usize) -> Result<usize, NetError> {
        let parts = frag_split(&msg.payload, chunk)?;
        let n = parts.len();
        for part in parts {
            self.send(ChanOut {
                kind: msg.kind,
                chan_id: msg.chan_id,
                payload: part,
            })
            .await?;
        }
        Ok(n)
    }
}

/// 透传静态通道使用的端点处理器。
#[derive(Debug)]
pub struct PassthroughSvc {
    kind: ChanKind,
    hub: ChanHub,
    frag: FragBuf,
}

impl PassthroughSvc {
    /// 建一个透传处理器。
    pub fn new(kind: ChanKind, hub: ChanHub) -> Self {
        Self {
            kind,
            hub,
            frag: FragBuf::default(),
        }
    }

    /// 通道名对应的 8 字节常量。
    pub fn name8(&self) -> &'static [u8; 8] {
        self.kind.static_name8().unwrap_or(b"other\0\0\0")
    }

    fn route(&mut self, payload: &[u8]) -> Result<(), NetError> {
        if self.kind.framed() {
            if let Some(msg) = self.frag.feed(payload)? {
                let owned = msg.to_vec();
                self.hub.inbound(ChanIn {
                    kind: self.kind,
                    chan_id: 0,
                    payload: owned,
                })?;
            }
            Ok(())
        } else {
            self.hub.inbound(ChanIn {
                kind: self.kind,
                chan_id: 0,
                payload: payload.to_vec(),
            })
        }
    }
}

impl_as_any!(PassthroughSvc);

impl SvcProcessor for PassthroughSvc {
    fn channel_name(&self) -> ChannelName {
        ChannelName::from_static(self.name8())
    }

    fn process(&mut self, payload: &[u8]) -> PduResult<Vec<SvcMessage>> {
        // 端点满只丢包，不让通道错误拖垮会话。
        if let Err(e) = self.route(payload) {
            tracing::warn!(channel = self.kind.name(), error = %e, "channel routing failed, payload dropped");
        }
        Ok(Vec::new())
    }
}

impl SvcClientProcessor for PassthroughSvc {}

/// 透传动态通道使用的端点处理器。
#[derive(Debug)]
pub struct PassthroughDvc {
    kind: ChanKind,
    hub: ChanHub,
}

impl PassthroughDvc {
    /// 建一个透传 DVC 处理器。
    pub fn new(kind: ChanKind, hub: ChanHub) -> Self {
        Self { kind, hub }
    }
}

impl_as_any!(PassthroughDvc);

impl DvcProcessor for PassthroughDvc {
    fn channel_name(&self) -> &str {
        self.kind.dvc_name().unwrap_or("RustTSC::Passthrough")
    }

    fn start(&mut self, _channel_id: u32) -> PduResult<Vec<DvcMessage>> {
        Ok(Vec::new())
    }

    fn process(&mut self, channel_id: u32, payload: &[u8]) -> PduResult<Vec<DvcMessage>> {
        let result = self.hub.inbound(ChanIn {
            kind: self.kind,
            chan_id: channel_id,
            payload: payload.to_vec(),
        });
        if let Err(e) = result {
            tracing::warn!(channel = self.kind.name(), error = %e, "dvc routing failed");
        }
        Ok(Vec::new())
    }
}

/// 透传 DVC 的裸载荷（实现 `DvcEncode`）。
#[derive(Debug)]
pub struct RawDvc(pub Vec<u8>);

impl Encode for RawDvc {
    fn encode(&self, dst: &mut WriteCursor<'_>) -> EncodeResult<()> {
        dst.write_slice(&self.0);
        Ok(())
    }

    fn name(&self) -> &'static str {
        "RawDvc"
    }

    fn size(&self) -> usize {
        self.0.len()
    }
}

impl DvcEncode for RawDvc {}

/// 分片头长度：`u32` 总长（小端）。
pub const FRAG_HEADER: usize = 4;

/// 单包最大载荷（`u16` 长度头之外的可分片上限）。
pub const FRAG_MAX: usize = 1 << 20;

/// 把一条消息切成「4 字节长度头 + 分片」。
pub fn frag_split(payload: &[u8], chunk: usize) -> Result<Vec<Vec<u8>>, NetError> {
    if payload.len() > FRAG_MAX {
        return Err(NetError::Config(format!(
            "message of {} bytes exceeds the {FRAG_MAX} byte channel limit",
            payload.len()
        )));
    }
    let chunk = chunk.clamp(FRAG_HEADER + 1, FRAG_MAX);
    let body = chunk - FRAG_HEADER;
    let total =
        u32::try_from(payload.len()).map_err(|_| NetError::Config("payload too large".into()))?;
    let header = total.to_le_bytes();

    let mut out = Vec::with_capacity(payload.len().div_ceil(body));
    for piece in payload.chunks(body.max(1)) {
        let mut part = Vec::with_capacity(FRAG_HEADER + piece.len());
        part.extend_from_slice(&header);
        part.extend_from_slice(piece);
        out.push(part);
    }
    if out.is_empty() {
        out.push(header.to_vec());
    }
    Ok(out)
}

/// 分片重组缓冲。
#[derive(Debug, Default, Clone)]
pub struct FragBuf {
    expect: Option<usize>,
    buf: Vec<u8>,
}

impl FragBuf {
    /// 丢掉半条消息。
    pub fn reset(&mut self) {
        self.expect = None;
        self.buf.clear();
    }

    /// 当前累积字节数。
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// 是否空。
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// 喂一片。凑齐一条消息时返回它，返回的切片在下一条消息开始前一直有效。
    pub fn feed(&mut self, part: &[u8]) -> Result<Option<&[u8]>, NetError> {
        if part.len() < FRAG_HEADER {
            return Err(NetError::Protocol(format!(
                "channel fragment shorter than the {FRAG_HEADER} byte header"
            )));
        }
        let total = u32::from_le_bytes([part[0], part[1], part[2], part[3]]) as usize;
        if total > FRAG_MAX {
            self.reset();
            return Err(NetError::Protocol(format!(
                "channel message of {total} bytes is too large"
            )));
        }
        if self.expect.is_none() {
            // 新消息：复用缓冲区。
            self.buf.clear();
            self.expect = Some(total);
        } else if self.expect != Some(total) {
            self.reset();
            return Err(NetError::Protocol(
                "channel fragment header changed mid-message".into(),
            ));
        }
        self.buf.extend_from_slice(&part[FRAG_HEADER..]);
        if self.buf.len() > total {
            self.reset();
            return Err(NetError::Protocol(
                "channel message longer than its declared length".into(),
            ));
        }
        if self.buf.len() == total {
            self.expect = None;
            return Ok(Some(&self.buf));
        }
        Ok(None)
    }
}

/// 把一条完整消息编码成静态通道 PDU。
pub fn encode_static_chan(
    payload: Vec<u8>,
    channel_id: u16,
    initiator_id: u16,
) -> Result<Vec<u8>, NetError> {
    ironrdp_svc::client_encode_svc_messages(
        vec![SvcMessage::from(payload)],
        channel_id,
        initiator_id,
    )
    .map_err(|e| NetError::Protocol(format!("encode channel pdu: {e}")))
}

/// 静态通道名列表，建连接器时按顺序挂。
pub fn static_channel_kinds() -> &'static [ChanKind] {
    &STATIC_CHANNELS
}

/// 动态通道名列表。
pub fn dvc_channel_kinds() -> &'static [ChanKind] {
    &DVC_CHANNELS
}

/// 通道号不合法时给出统一的错误。
pub fn bad_channel(kind: ChanKind) -> NetError {
    NetError::Protocol(format!(
        "channel {} is not registered on this session",
        kind.name()
    ))
}

/// 供日志用的阶段名。
pub fn channel_stage() -> Stage {
    Stage::Post
}

/// DisplayControl 的动态通道名。
pub const DVC_DISPLAY_CONTROL: &str = "Microsoft::Windows::RDS::DisplayControl";

/// DisplayControl 通道的共享状态：通道号 + 服务端能力上限。
///
/// DVC 只由服务端发 Create Request 才会打开，客户端在 `DvcProcessor::start` 里才拿到通道号，
/// 所以这份状态由 [`DisplayControlDvc`] 填、由会话循环读，两边共享同一个 `Arc`。
#[derive(Debug, Clone, Default)]
pub struct DisplayChan {
    inner: Arc<DispState>,
}

#[derive(Debug, Default)]
struct DispState {
    /// DVC 通道号；0 表示还没协商出来（DVC 号从 1 开始）。
    chan_id: AtomicU32,
    /// 服务端 `MaxNumMonitors`。
    max_monitors: AtomicU32,
    /// 服务端 `MaxMonitorAreaFactorA`。
    area_a: AtomicU32,
    /// 服务端 `MaxMonitorAreaFactorB`。
    area_b: AtomicU32,
    /// 是否收到过服务端 CAPS。
    caps_seen: AtomicBool,
}

impl DisplayChan {
    /// 全零状态：通道未打开、没有 CAPS。
    pub fn new() -> Self {
        Self::default()
    }

    /// 记下协商出来的通道号，之后就能发 MonitorLayout。
    pub fn open(&self, chan_id: u32) {
        self.inner.chan_id.store(chan_id, Ordering::Release);
    }

    /// 通道号；没协商出来是 `None`。
    pub fn chan_id(&self) -> Option<u32> {
        match self.inner.chan_id.load(Ordering::Acquire) {
            0 => None,
            id => Some(id),
        }
    }

    /// 通道是否已经打开。
    pub fn is_open(&self) -> bool {
        self.chan_id().is_some()
    }

    /// 记服务端 CAPS（§2.2.2.1）。
    pub fn set_caps(&self, caps: DisplayCaps) {
        self.inner
            .max_monitors
            .store(caps.max_monitors, Ordering::Release);
        self.inner.area_a.store(caps.area_a, Ordering::Release);
        self.inner.area_b.store(caps.area_b, Ordering::Release);
        self.inner.caps_seen.store(true, Ordering::Release);
    }

    /// 服务端 CAPS；没收到过是 `None`。
    pub fn caps(&self) -> Option<DisplayCaps> {
        if !self.inner.caps_seen.load(Ordering::Acquire) {
            return None;
        }
        Some(DisplayCaps {
            max_monitors: self.inner.max_monitors.load(Ordering::Acquire),
            area_a: self.inner.area_a.load(Ordering::Acquire),
            area_b: self.inner.area_b.load(Ordering::Acquire),
        })
    }

    /// §3.2.5.2：一次布局允许的最大面积（平方像素）。
    ///
    /// `None` 表示还没收到 CAPS（不设限）；服务端把三个字段发成 0 时也当不设限。
    pub fn max_area(&self) -> Option<u64> {
        match self.caps().map(|c| c.max_area()) {
            Some(0) | None => None,
            area => area,
        }
    }
}

/// DisplayControl DVC 端点：记录协商结果与服务端 CAPS，入站数据照旧转发给 hub。
#[derive(Debug)]
pub struct DisplayControlDvc {
    chan: DisplayChan,
    hub: ChanHub,
}

impl DisplayControlDvc {
    /// 建端点。
    pub fn new(chan: DisplayChan, hub: ChanHub) -> Self {
        Self { chan, hub }
    }

    /// 共享状态（会话循环用这一份）。
    pub fn handle(&self) -> DisplayChan {
        self.chan.clone()
    }
}

impl_as_any!(DisplayControlDvc);

impl DvcProcessor for DisplayControlDvc {
    fn channel_name(&self) -> &str {
        DVC_DISPLAY_CONTROL
    }

    fn start(&mut self, channel_id: u32) -> PduResult<Vec<DvcMessage>> {
        self.chan.open(channel_id);
        tracing::debug!(channel_id, "display control channel is open");
        Ok(Vec::new())
    }

    fn process(&mut self, channel_id: u32, payload: &[u8]) -> PduResult<Vec<DvcMessage>> {
        // 服务端 CAPS（§2.2.2.1）：记下上限，发 MonitorLayout 前按 §3.2.5.2 夹紧面积。
        if let Ok((kind, _)) = disp::peek_header(payload) {
            if kind == disp::PDU_TYPE_CAPS {
                if let Ok(caps) = DisplayCaps::parse(&mut Reader::new(payload)) {
                    self.chan.set_caps(caps);
                    tracing::debug!(?caps, "display control capabilities received");
                }
            }
        }
        if let Err(e) = self.hub.inbound(ChanIn {
            kind: ChanKind::DisplayControl,
            chan_id: channel_id,
            payload: payload.to_vec(),
        }) {
            tracing::warn!(error = %e, "dvc routing failed");
        }
        Ok(Vec::new())
    }
}

/// 构造一条单显示器 `DISPLAYCONTROL_MONITOR_LAYOUT_PDU`（§2.2.2.2），返回裸报文字节。
///
/// 尺寸先按 §2.2.2.2.1 夹进 `200..=8192` 并把宽取偶，收到服务端 CAPS 后再按 §3.2.5.2
/// 的面积上限等比缩小。`dpi` 用来把像素折算成物理毫米，传 0 按 96 处理。
/// 返回的字节还没做 DVC 封装，交给 [`crate::session`] 塞进 DisplayControl 通道。
pub fn monitor_layout_bytes(chan: &DisplayChan, w_px: u32, h_px: u32, dpi: u32) -> Result<Vec<u8>, NetError> {
    let (mut w, mut h) = disp::fit_size(w_px, h_px);
    if let Some(area) = chan.max_area() {
        let cur = u64::from(w) * u64::from(h);
        if cur > area {
            let s = (area as f64 / cur as f64).sqrt();
            let nw = (w as f64 * s).floor().max(1.0) as u32;
            let nh = (h as f64 * s).floor().max(1.0) as u32;
            (w, h) = disp::fit_size(nw, nh);
            tracing::debug!(area, from_w = w_px, from_h = h_px, to_w = w, to_h = h, "monitor layout scaled down to the server area limit");
        }
    }

    let mut mon = MonitorLayout::primary(w, h);
    if let Some((pw, ph)) = disp::physical_mm(w, h, dpi) {
        mon.phys_w = pw;
        mon.phys_h = ph;
    }
    let pdu = MonitorLayoutPdu::single(mon);
    let mut buf = vec![0u8; pdu.wire_len()];
    let mut out = Writer::new(&mut buf);
    pdu.write(&mut out)
        .map_err(|e| NetError::Protocol(format!("encode monitor layout: {e}")))?;
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_names_are_null_terminated_and_eight_bytes() {
        for kind in STATIC_CHANNELS {
            let name = kind.static_name8().expect("static name");
            assert_eq!(name.len(), 8);
            assert_eq!(name[7], 0, "{} must be NUL terminated", kind.name());
            assert_eq!(ChanKind::from_static_name(kind.name()), kind);
            assert_eq!(
                ChanKind::from_static_name(&kind.name().to_ascii_uppercase()),
                kind
            );
        }
        for kind in DVC_CHANNELS {
            let name = kind.dvc_name().expect("dvc name");
            assert!(name.starts_with("Microsoft::Windows::RDS::"));
            assert_eq!(ChanKind::from_dvc_name(name), kind);
        }
        assert_eq!(ChanKind::from_static_name("unknown"), ChanKind::Other);
        assert_eq!(ChanKind::from_dvc_name("Nope"), ChanKind::Other);
    }

    #[test]
    fn priorities_are_assigned_by_traffic_class() {
        assert_eq!(ChanKind::Input.priority(), Pri::Hi);
        assert_eq!(ChanKind::DisplayControl.priority(), Pri::Hi);
        assert_eq!(ChanKind::Cliprdr.priority(), Pri::Mid);
        assert_eq!(ChanKind::Gfx.priority(), Pri::Lo);
        assert!(Pri::Hi < Pri::Mid && Pri::Mid < Pri::Lo);
    }

    #[test]
    fn framed_kinds_are_the_passthrough_ones() {
        assert!(ChanKind::Rail.framed());
        assert!(ChanKind::Input.framed());
        assert!(!ChanKind::Rdpdr.framed());
        assert!(!ChanKind::Gfx.framed());
    }

    #[tokio::test]
    async fn hub_routes_and_counts_inbound() {
        let (hub, mut ends, _out) = ChanHub::new(ChanCfg::default());
        hub.inbound(ChanIn {
            kind: ChanKind::Cliprdr,
            chan_id: 0,
            payload: b"clip".to_vec(),
        })
        .unwrap();
        assert_eq!(hub.stats().of(ChanKind::Cliprdr).inbound, 1);

        let (kind, rx) = ends
            .inbound
            .iter_mut()
            .find(|(kind, _)| *kind == ChanKind::Cliprdr)
            .unwrap();
        assert_eq!(*kind, ChanKind::Cliprdr);
        let got = rx.recv().await.unwrap();
        assert_eq!(got.payload, b"clip");
    }

    #[tokio::test]
    async fn full_queue_drops_and_counts_instead_of_blocking() {
        let (hub, _ends, _out) = ChanHub::new(ChanCfg {
            queue: 2,
            chunk: 1024,
        });
        for i in 0..5u8 {
            hub.inbound(ChanIn {
                kind: ChanKind::Gfx,
                chan_id: 1,
                payload: vec![i],
            })
            .unwrap();
        }
        let count = hub.stats().of(ChanKind::Gfx);
        assert_eq!(count.inbound, 2);
        assert_eq!(count.dropped, 3);
        assert_eq!(hub.stats().dropped_total(), 3);
    }

    #[tokio::test]
    async fn outbound_priority_is_respected() {
        let (hub, ends, mut out) = ChanHub::new(ChanCfg {
            queue: 8,
            chunk: 1024,
        });
        ends.send(ChanOut {
            kind: ChanKind::Gfx,
            chan_id: 0,
            payload: b"lo".to_vec(),
        })
        .await
        .unwrap();
        ends.send(ChanOut {
            kind: ChanKind::Cliprdr,
            chan_id: 0,
            payload: b"mid".to_vec(),
        })
        .await
        .unwrap();
        ends.send(ChanOut {
            kind: ChanKind::DisplayControl,
            chan_id: 0,
            payload: b"hi".to_vec(),
        })
        .await
        .unwrap();

        // 高优先级必须先出，中优先级第二，低优先级最后。
        let first = out.recv(&hub).await.unwrap();
        assert_eq!(first.kind, ChanKind::DisplayControl);
        let second = out.recv(&hub).await.unwrap();
        assert_eq!(second.kind, ChanKind::Cliprdr);
        let third = out.recv(&hub).await.unwrap();
        assert_eq!(third.kind, ChanKind::Gfx);

        let count = hub.stats().of(ChanKind::DisplayControl);
        assert_eq!(count.outbound, 1);
        assert_eq!(hub.stats().of(ChanKind::Gfx).outbound, 1);
    }

    #[tokio::test]
    async fn fragmented_send_splits_large_messages() {
        let (_hub, ends, mut out) = ChanHub::new(ChanCfg {
            queue: 64,
            chunk: 128,
        });
        let payload: Vec<u8> = (0..1000u32).map(|i| (i % 7) as u8).collect();
        let n = ends
            .send_fragmented(
                ChanOut {
                    kind: ChanKind::Rail,
                    chan_id: 3,
                    payload: payload.clone(),
                },
                128,
            )
            .await
            .unwrap();
        assert!(n > 1);

        let mut frag = FragBuf::default();
        let mut whole = None;
        let mut drained = 0;
        while let Ok(msg) = out.hi.try_recv() {
            drained += 1;
            if let Some(done) = frag.feed(&msg.payload).unwrap() {
                whole = Some(done.to_vec());
            }
        }
        assert_eq!(drained, n);
        assert_eq!(whole.as_deref(), Some(payload.as_slice()));
    }

    #[test]
    fn frag_split_and_reassembly_round_trip() {
        let payload: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
        let parts = frag_split(&payload, 256).unwrap();
        assert!(parts.len() > 1);
        for part in &parts {
            assert!(part.len() <= 256);
            assert_eq!(
                u32::from_le_bytes([part[0], part[1], part[2], part[3]]) as usize,
                payload.len()
            );
        }
        let mut buf = FragBuf::default();
        let mut done = 0;
        for part in &parts {
            if let Some(msg) = buf.feed(part).unwrap() {
                assert_eq!(msg, payload.as_slice());
                done += 1;
            }
        }
        assert_eq!(done, 1);
        // 返回的切片在下一条消息开始前一直有效，缓冲区在那时被复用。
        assert_eq!(buf.len(), payload.len());
        let next = frag_split(b"again", 64).unwrap();
        assert_eq!(buf.feed(&next[0]).unwrap(), Some(&b"again"[..]));
    }

    #[test]
    fn frag_reassembly_rejects_broken_streams() {
        let mut buf = FragBuf::default();
        assert!(buf.feed(&[1, 2]).is_err());

        let mut buf = FragBuf::default();
        let first = frag_split(b"abcdef", 8).unwrap();
        assert!(buf.feed(&first[0]).unwrap().is_none());
        // 头里的总长变了。
        let mut bad = first[0].clone();
        bad[0] = 99;
        assert!(buf.feed(&bad).is_err());
        assert!(buf.is_empty(), "reset must clear the half message");

        let mut buf = FragBuf::default();
        let one = frag_split(b"xyz", 64).unwrap();
        assert_eq!(buf.feed(&one[0]).unwrap(), Some(&b"xyz"[..]));
    }

    #[test]
    fn empty_payload_still_produces_one_piece() {
        let parts = frag_split(b"", 64).unwrap();
        assert_eq!(parts.len(), 1);
        let mut buf = FragBuf::default();
        assert_eq!(buf.feed(&parts[0]).unwrap(), Some(&[][..]));
    }

    #[test]
    fn frag_rejects_oversized_messages() {
        let big = vec![0u8; FRAG_MAX + 1];
        assert!(frag_split(&big, 1024).is_err());
    }

    #[test]
    fn frag_buf_reuses_its_allocation() {
        let mut buf = FragBuf::default();
        let big = vec![7u8; 4096];
        for part in frag_split(&big, 512).unwrap() {
            let _ = buf.feed(&part).unwrap();
        }
        let cap = buf.buf.capacity();
        assert!(
            cap >= 4096,
            "buffer must hold the whole message, got cap {cap}"
        );

        // 第二条消息不能重新分配。
        let second = vec![9u8; 4096];
        for part in frag_split(&second, 512).unwrap() {
            let _ = buf.feed(&part).unwrap();
        }
        assert_eq!(
            buf.buf.capacity(),
            cap,
            "steady-state reassembly must not reallocate"
        );
    }

    #[test]
    fn raw_dvc_encodes_payload_verbatim() {
        let msg = RawDvc(b"hello".to_vec());
        assert_eq!(msg.size(), 5);
        assert_eq!(msg.name(), "RawDvc");
        let mut dst = vec![0u8; 16];
        let n = ironrdp_core::encode(&msg, &mut dst).unwrap();
        assert_eq!(n, 5);
        assert_eq!(&dst[..5], b"hello");
    }

    #[test]
    fn static_channel_pdu_is_encodable() {
        let pdu = encode_static_chan(b"abc".to_vec(), 1004, 1003).unwrap();
        assert!(!pdu.is_empty());
        // TPKT 头：版本 3 + 长度。
        assert_eq!(pdu[0], 0x03);
        assert_eq!(usize::from(u16::from_be_bytes([pdu[2], pdu[3]])), pdu.len());
    }

    #[test]
    fn passthrough_svc_exposes_its_channel_name() {
        let (hub, _ends, _out) = ChanHub::new(ChanCfg::default());
        let svc = PassthroughSvc::new(ChanKind::Rdpdr, hub);
        let name = svc.channel_name();
        assert_eq!(name, ChannelName::from_static(b"rdpdr\0\0\0"));
        assert_eq!(svc.name8(), b"rdpdr\0\0\0");
    }

    #[test]
    fn channel_error_helper_is_protocol_classed() {
        let e = bad_channel(ChanKind::Rdpsnd);
        assert!(matches!(e, NetError::Protocol(_)));
        assert_eq!(channel_stage(), Stage::Post);
    }

    #[test]
    fn the_wire_bytes_of_a_single_monitor_layout_are_exactly_these() {
        // 1920x1080 @96 DPI：这就是 DisplayControl 通道上要发出去的 56 个字节。
        let b = monitor_layout_bytes(&DisplayChan::new(), 1920, 1080, 96).unwrap();
        assert_eq!(hex::encode(&b), "020000003800000028000000010000000100000000000000000000008007000038040000fc0100001e010000000000006400000064000000");
    }

    #[test]
    fn display_chan_starts_closed_and_opens_on_a_channel_id() {
        let chan = DisplayChan::new();
        assert!(!chan.is_open());
        assert_eq!(chan.chan_id(), None);
        assert_eq!(chan.caps(), None);
        assert_eq!(chan.max_area(), None);
        chan.open(7);
        assert!(chan.is_open());
        assert_eq!(chan.chan_id(), Some(7));
    }

    #[test]
    fn display_chan_remembers_the_server_caps() {
        let chan = DisplayChan::new();
        let caps = DisplayCaps {
            max_monitors: 2,
            area_a: 4096,
            area_b: 2160,
        };
        chan.set_caps(caps);
        assert_eq!(chan.caps(), Some(caps));
        assert_eq!(chan.max_area(), Some(2 * 4096 * 2160));
        // 三个字段都是 0 的服务端等于不设限。
        chan.set_caps(DisplayCaps::default());
        assert_eq!(chan.max_area(), None);
    }

    #[test]
    fn display_control_dvc_opens_the_channel_and_reads_caps() {
        let (hub, _ends, _out) = ChanHub::new(ChanCfg::default());
        let chan = DisplayChan::new();
        let mut dvc = DisplayControlDvc::new(chan.clone(), hub);
        assert_eq!(dvc.channel_name(), DVC_DISPLAY_CONTROL);
        assert_eq!(dvc.handle().chan_id(), None);

        // 服务端 Create Request 才会走到 start，通道号只能从这里拿。
        assert!(dvc.start(5).unwrap().is_empty());
        assert_eq!(chan.chan_id(), Some(5));
        assert!(chan.is_open());

        // CAPS（§2.2.2.1）由服务端送来，解析后记进共享状态。
        let caps = DisplayCaps {
            max_monitors: 4,
            area_a: 8192,
            area_b: 8192,
        };
        let mut buf = vec![0u8; caps.wire_len()];
        caps.write(&mut Writer::new(&mut buf)).unwrap();
        assert!(dvc.process(5, &buf).unwrap().is_empty());
        assert_eq!(chan.caps(), Some(caps));
    }

    #[test]
    fn display_control_dvc_still_forwards_inbound_payloads() {
        let (hub, mut ends, _out) = ChanHub::new(ChanCfg::default());
        let mut dvc = DisplayControlDvc::new(DisplayChan::new(), hub.clone());
        // 不是 CAPS 的载荷也要照旧转发给 hub（保持原来的透传语义）。
        let payload = [0u8, 0, 0, 0, 8, 0, 0, 0];
        dvc.process(3, &payload).unwrap();
        assert_eq!(hub.stats().of(ChanKind::DisplayControl).inbound, 1);

        let (_, rx) = ends
            .inbound
            .iter_mut()
            .find(|(k, _)| *k == ChanKind::DisplayControl)
            .unwrap();
        let got = rx.try_recv().unwrap();
        assert_eq!(got.kind, ChanKind::DisplayControl);
        assert_eq!(got.chan_id, 3);
        assert_eq!(got.payload, payload);
    }

    #[test]
    fn monitor_layout_bytes_match_the_spec_on_the_wire() {
        let chan = DisplayChan::new();
        let b = monitor_layout_bytes(&chan, 1920, 1080, 96).unwrap();
        assert_eq!(b.len(), 56, "8 字节头 + 8 字节布局头 + 40 字节显示器");
        assert_eq!(&b[0..4], &2u32.to_le_bytes(), "Type = MONITOR_LAYOUT");
        assert_eq!(&b[4..8], &56u32.to_le_bytes(), "Length");
        assert_eq!(&b[8..12], &40u32.to_le_bytes(), "MonitorLayoutSize");
        assert_eq!(&b[12..16], &1u32.to_le_bytes(), "NumMonitors = 1");
        assert_eq!(&b[16..20], &1u32.to_le_bytes(), "Flags = PRIMARY");
        assert_eq!(&b[20..24], &0i32.to_le_bytes(), "Left = 0");
        assert_eq!(&b[24..28], &0i32.to_le_bytes(), "Top = 0");
        assert_eq!(&b[28..32], &1920u32.to_le_bytes(), "Width");
        assert_eq!(&b[32..36], &1080u32.to_le_bytes(), "Height");
        assert_eq!(&b[36..40], &508u32.to_le_bytes(), "PhysicalWidth mm");
        assert_eq!(&b[40..44], &286u32.to_le_bytes(), "PhysicalHeight mm");
        assert_eq!(&b[44..48], &0u32.to_le_bytes(), "Orientation = 0");
        assert_eq!(&b[48..52], &100u32.to_le_bytes(), "DesktopScaleFactor");
        assert_eq!(&b[52..56], &100u32.to_le_bytes(), "DeviceScaleFactor");
    }

    #[test]
    fn monitor_layout_bytes_round_trip_through_the_decoder() {
        let chan = DisplayChan::new();
        let b = monitor_layout_bytes(&chan, 1280, 800, 96).unwrap();
        let pdu = MonitorLayoutPdu::parse(&mut Reader::new(&b)).unwrap();
        assert_eq!(pdu.monitors.len(), 1);
        assert_eq!(pdu.monitors[0].flags, disp::MONITOR_PRIMARY);
        assert_eq!((pdu.monitors[0].width, pdu.monitors[0].height), (1280, 800));
        // 再编码一次必须逐字节相同。
        let mut again = vec![0u8; pdu.wire_len()];
        pdu.write(&mut Writer::new(&mut again)).unwrap();
        assert_eq!(again, b);
    }

    #[test]
    fn monitor_layout_bytes_clamp_the_requested_window_size() {
        let chan = DisplayChan::new();
        let odd = monitor_layout_bytes(&chan, 1921, 5000, 96).unwrap();
        let mon = MonitorLayoutPdu::parse(&mut Reader::new(&odd)).unwrap().monitors[0];
        assert_eq!((mon.width, mon.height), (1920, 5000), "宽取偶、高不越界");

        let tiny = monitor_layout_bytes(&chan, 10, 10, 96).unwrap();
        let mon = MonitorLayoutPdu::parse(&mut Reader::new(&tiny)).unwrap().monitors[0];
        assert_eq!((mon.width, mon.height), (200, 200), "夹到 200 下限");
        assert_eq!((mon.phys_w, mon.phys_h), (53, 53));

        let huge = monitor_layout_bytes(&chan, 99_999, 99_999, 96).unwrap();
        let mon = MonitorLayoutPdu::parse(&mut Reader::new(&huge)).unwrap().monitors[0];
        assert_eq!((mon.width, mon.height), (8192, 8192), "夹到 8192 上限");
    }

    #[test]
    fn monitor_layout_bytes_respect_the_server_area_limit() {
        let chan = DisplayChan::new();
        // §3.2.5.2：布局面积不得超过 MaxNumMonitors × A × B。
        let area: u64 = 640 * 480;
        chan.set_caps(DisplayCaps {
            max_monitors: 1,
            area_a: 640,
            area_b: 480,
        });
        let b = monitor_layout_bytes(&chan, 1920, 1080, 96).unwrap();
        let mon = MonitorLayoutPdu::parse(&mut Reader::new(&b)).unwrap().monitors[0];
        assert!(
            u64::from(mon.width) * u64::from(mon.height) <= area,
            "{}x{} exceeds the {area} pixel limit",
            mon.width,
            mon.height
        );
        assert!(mon.width % 2 == 0, "缩放后宽仍是偶数");
        assert!((200..=8192).contains(&mon.width) && (200..=8192).contains(&mon.height));
    }

    #[test]
    fn monitor_layout_pdu_survives_the_dvc_wrapper() {
        use ironrdp_dvc::pdu::{DataPdu, DrdynvcClientPdu, DrdynvcDataPdu};

        let payload = monitor_layout_bytes(&DisplayChan::new(), 1600, 900, 96).unwrap();
        let dvc = DrdynvcClientPdu::Data(DrdynvcDataPdu::Data(DataPdu::new(9, payload.clone())));

        let mut buf = vec![0u8; ironrdp_core::encode_vec(&dvc).unwrap().len()];
        ironrdp_core::encode(&dvc, &mut buf).unwrap();

        let back: DrdynvcClientPdu = ironrdp_core::decode(&buf).unwrap();
        assert_eq!(back, dvc, "DVC 封装后解回来必须与原 PDU 一致");
        if let DrdynvcClientPdu::Data(DrdynvcDataPdu::Data(p)) = &back {
            assert_eq!(p.data(), payload.as_slice(), "载荷就是 MonitorLayout 报文字节");
        } else {
            panic!("expected a data PDU");
        }
        let mon = MonitorLayoutPdu::parse(&mut Reader::new(&payload))
            .unwrap()
            .monitors[0];
        assert_eq!((mon.width, mon.height), (1600, 900));
    }
}
