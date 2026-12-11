//! RDP 连接序列状态机。
//!
//! 纯逻辑，不做 IO：调用方把网络收到的字节喂进 [`Session::on_bytes`]，
//! 取回待发送的字节与事件。这样状态机可以在没有服务端的情况下单测，
//! 也是 `rusttsc-client` 与 `rusttsc-server` 的公共核心。
//!
//! 阶段顺序（MS-RDPBCGR 的 Client Connection Sequence）：
//! X.224 协商 → MCS 连接 → Erect Domain → Attach User → Channel Join
//! → Security Exchange → Client Info → Licensing → Demand Active
//! → Confirm Active → Synchronize → Control Cooperate → Request Control
//! → Font List → Ready。

use crate::caps::{build_client_caps, parse_server_caps, resolve_graphics, CapSets, SessionParams};
use crate::channel::{ChannelRouter, DynChannelState};
use crate::error::{CoreError, CoreResult};
use crate::input::{InputBatch, InputEvent};
use crate::wire::{
    encode_cs_cluster, encode_cs_core, encode_cs_monitor, encode_cs_msg_channel, encode_cs_net,
    encode_cs_security, encode_info_packet, encode_user_data, CliPdu, CoreDataCfg, InfoPacketCfg,
    LocalCodec, NegPdu, PduCodec, SrvPdu, UserDataId, CONTROL_ACTION_COOPERATE,
    CONTROL_ACTION_REQUEST_CONTROL, GCC_KEY, TPKT_RESERVED, TPKT_VERSION,
};
use crate::wire_types::{SecuritySettings, SessionCfg};

/// 连接序列所处的阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// 未开始。
    Idle,
    /// 已发出 X.224 Connection Request。
    X224CrSent,
    /// 已收到 X.224 Connection Confirm。
    X224CcReceived,
    /// 已发出 MCS Connect Initial。
    ConnectInitialSent,
    /// 已收到 MCS Connect Response。
    ConnectResponseReceived,
    /// 已发出 Erect Domain Request。
    DomainErected,
    /// 已收到 Attach User Confirm。
    UserAttached,
    /// 全部通道已 Join。
    ChannelsJoined,
    /// 标准安全下已发 Security Exchange。
    SecurityExchanged,
    /// 已发 Client Info。
    ClientInfoSent,
    /// Licensing 阶段结束（无授权错误或已处理）。
    LicensingDone,
    /// 已收到 Demand Active。
    DemandActiveReceived,
    /// 已发 Confirm Active。
    ConfirmActiveSent,
    /// 已发 Deactivate All。
    Deactivated,
    /// 已发 Synchronize。
    Synchronized,
    /// 已发 Control Cooperate。
    ControlCooperated,
    /// 已发 Request Control。
    ControlRequested,
    /// 已发 Font List。
    FontListSent,
    /// 会话可用，进入 FastPath 数据流。
    Ready,
    /// 已关闭。
    Closed,
    /// 出错终止。
    Failed,
}

impl Stage {
    /// 名字，用于日志与错误信息。
    pub const fn name(self) -> &'static str {
        match self {
            Stage::Idle => "Idle",
            Stage::X224CrSent => "X224CrSent",
            Stage::X224CcReceived => "X224CcReceived",
            Stage::ConnectInitialSent => "ConnectInitialSent",
            Stage::ConnectResponseReceived => "ConnectResponseReceived",
            Stage::DomainErected => "DomainErected",
            Stage::UserAttached => "UserAttached",
            Stage::ChannelsJoined => "ChannelsJoined",
            Stage::SecurityExchanged => "SecurityExchanged",
            Stage::ClientInfoSent => "ClientInfoSent",
            Stage::LicensingDone => "LicensingDone",
            Stage::DemandActiveReceived => "DemandActiveReceived",
            Stage::ConfirmActiveSent => "ConfirmActiveSent",
            Stage::Deactivated => "Deactivated",
            Stage::Synchronized => "Synchronized",
            Stage::ControlCooperated => "ControlCooperated",
            Stage::ControlRequested => "ControlRequested",
            Stage::FontListSent => "FontListSent",
            Stage::Ready => "Ready",
            Stage::Closed => "Closed",
            Stage::Failed => "Failed",
        }
    }

    /// 是否已进入可用状态。
    pub const fn is_ready(self) -> bool {
        matches!(self, Stage::Ready)
    }

    /// 是否已终止。
    pub const fn is_terminal(self) -> bool {
        matches!(self, Stage::Closed | Stage::Failed)
    }
}

/// 状态机对外抛出的事件。
#[derive(Debug, Clone, PartialEq)]
pub enum SessionEvent {
    /// 进入新阶段。
    StageChanged(Stage),
    /// 会话参数已确定（能力协商完成后给出）。
    ParamsReady(Box<SessionParams>),
    /// 收到服务端的 FastPath 更新，载荷交给上层解码。
    FastPath { flags: u8, data: Vec<u8> },
    /// 收到静态虚拟通道数据。
    ChannelData { channel_id: u16, data: Vec<u8> },
    /// 服务端要求做本地时间测量。
    AutoDetect { sequence: u32, request_type: u32 },
    /// 服务端发来的授权错误（已由状态机回 VALID_CLIENT 处理）。
    LicenseError { error: u32, state_transition: u32 },
    /// 会话结束。
    Disconnected { reason: String },
}

/// 状态机希望调用方执行的动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionAction {
    /// 把字节写进传输层。
    Send(Vec<u8>),
    /// 建议的超时预算。
    Timeout { stage: &'static str, ms: u64 },
    /// 无需动作。
    None,
}

/// 每个阶段的默认超时预算，毫秒。
const STAGE_TIMEOUT_MS: u64 = 10_000;
/// Ready 前的宽限期。
const SETUP_TIMEOUT_MS: u64 = 30_000;

/// 会话状态机。
pub struct Session {
    cfg: SessionCfg,
    stage: Stage,
    codec: LocalCodec,
    params: SessionParams,
    security: SecuritySettings,
    router: ChannelRouter,
    input: InputBatch,
    /// 待 join 的通道队列（用户通道 + I/O 通道 + 静态通道）。
    join_queue: Vec<u16>,
    /// MCS 分配的用户通道号。
    user_channel: u16,
    /// 已 join 的通道数。
    joined: usize,
    /// 服务端 Drop 到 Demand Active 时的 shareId。
    share_id: u32,
    /// 累计收发的字节数。
    bytes_in: u64,
    bytes_out: u64,
    /// 进入当前阶段的时间戳，毫秒。
    stage_since_ms: u64,
    /// 当前时间戳，毫秒。
    now_ms: u64,
}

impl Session {
    /// 新建会话。
    pub fn new(cfg: SessionCfg) -> Self {
        let mut router = ChannelRouter::new();
        for (i, ch) in cfg.channels.iter().enumerate() {
            // 用户通道 1002，I/O 通道 1003，静态通道从 1004 开始。
            router.register_static(&ch.name_str(), 1004 + i as u16);
        }
        Self {
            user_channel: 0,
            join_queue: Vec::new(),
            joined: 0,
            share_id: 0,
            codec: LocalCodec::default(),
            params: SessionParams::default(),
            security: SecuritySettings::default(),
            input: InputBatch::new(),
            bytes_in: 0,
            bytes_out: 0,
            stage_since_ms: 0,
            now_ms: 0,
            stage: Stage::Idle,
            cfg,
            router,
        }
    }

    /// 当前阶段。
    pub fn stage(&self) -> Stage {
        self.stage
    }

    /// 会话参数。
    pub fn params(&self) -> &SessionParams {
        &self.params
    }

    /// 安全参数。
    pub fn security(&self) -> &SecuritySettings {
        &self.security
    }

    /// 通道路由器。
    pub fn router(&self) -> &ChannelRouter {
        &self.router
    }

    /// 可变的通道路由器。
    pub fn router_mut(&mut self) -> &mut ChannelRouter {
        &mut self.router
    }

    /// 累计接收字节。
    pub fn bytes_in(&self) -> u64 {
        self.bytes_in
    }

    /// 累计发送字节。
    pub fn bytes_out(&self) -> u64 {
        self.bytes_out
    }

    /// 进入阶段，记录时间戳。
    fn enter(&mut self, s: Stage, out: &mut Vec<SessionEvent>) {
        if self.stage != s {
            self.stage = s;
            self.stage_since_ms = self.now_ms;
            out.push(SessionEvent::StageChanged(s));
        }
    }

    /// 生成初始连接序列要发送的字节。
    ///
    /// 与 mstsc 的行为一致：先发 X.224 Connection Request（带 Cookie 与 RDP 协商请求），
    /// 等服务端 Connection Confirm 后再继续。
    pub fn start(&mut self, cookie: Option<&str>) -> CoreResult<SessionAction> {
        if self.stage != Stage::Idle {
            return Err(CoreError::BadTransition {
                from: self.stage.name(),
                to: Stage::X224CrSent.name(),
            });
        }
        let mask = self.cfg.protocol_mask();
        let neg = if self.cfg.protocols.is_empty() {
            None
        } else {
            Some(NegPdu::Request { protocols: mask })
        };
        let pdu = CliPdu::X224Cr {
            cookie: cookie.unwrap_or("RustTSC").to_string(),
            neg,
        };
        let bytes = self.codec.write_client(&pdu)?;
        self.stage = Stage::X224CrSent;
        self.bytes_out += bytes.len() as u64;
        Ok(SessionAction::Send(bytes))
    }

    /// 时钟推进，用于超时判定。
    pub fn tick(&mut self, now_ms: u64) -> CoreResult<Vec<SessionEvent>> {
        self.now_ms = now_ms;
        let limit = if self.stage.is_ready() {
            SETUP_TIMEOUT_MS
        } else {
            STAGE_TIMEOUT_MS
        };
        let elapsed = self.now_ms.saturating_sub(self.stage_since_ms);
        if !self.stage.is_terminal() && self.stage != Stage::Idle && elapsed > limit {
            self.stage = Stage::Failed;
            return Err(CoreError::Timeout {
                stage: self.stage.name(),
                elapsed_ms: elapsed,
                limit_ms: limit,
            });
        }
        Ok(vec![])
    }

    /// 最近一次超时预算，供调用方设置定时器。
    pub fn timeout_budget_ms(&self) -> u64 {
        if self.stage.is_ready() {
            0
        } else {
            STAGE_TIMEOUT_MS
        }
    }

    /// 投喂网络收到的字节；返回要发出的动作与事件。
    ///
    /// `buf` 里可以包含半个 PDU 或若干个 PDU，函数会尽量消费；
    /// 未消费的字节留在 `buf` 里等下次投喂。
    pub fn on_bytes(
        &mut self,
        buf: &mut Vec<u8>,
    ) -> CoreResult<(Vec<SessionAction>, Vec<SessionEvent>)> {
        let mut actions = Vec::new();
        let mut events = Vec::new();
        self.bytes_in += buf.len() as u64;

        while let Some(frame) = take_frame(buf)? {
            let srv = self.codec.parse_server(&frame)?;
            self.handle(srv, &mut actions, &mut events)?;
            if self.stage.is_terminal() {
                break;
            }
        }
        Ok((actions, events))
    }

    /// 把一条服务端 PDU 推进状态机。
    fn handle(
        &mut self,
        srv: SrvPdu,
        actions: &mut Vec<SessionAction>,
        events: &mut Vec<SessionEvent>,
    ) -> CoreResult<()> {
        match srv {
            SrvPdu::X224Cc { neg } => {
                self.enter(Stage::X224CcReceived, events);
                match neg {
                    Some(NegPdu::Response { selected, .. }) => {
                        self.apply_negotiated(selected)?;
                    }
                    Some(NegPdu::Failure { code }) => {
                        self.stage = Stage::Failed;
                        return Err(CoreError::NegotiationFailure { code });
                    }
                    _ => {
                        // 没有协商响应：走标准 RDP 安全。
                        self.security.proto = crate::wire_types::SecurityProtocol::Rdp;
                    }
                }
                let pdu = self.build_connect_initial()?;
                self.send(pdu, actions)?;
                self.enter(Stage::ConnectInitialSent, events);
            }
            SrvPdu::ConnectResponse { user_data } => {
                self.enter(Stage::ConnectResponseReceived, events);
                if let Some(sec) = user_data.security.as_ref() {
                    self.security.encryption_level = sec.encryption_level;
                    self.security.encryption_method = sec.encryption_method;
                    self.security.server_cert_len = sec.server_cert_len;
                }
                self.security.send_security_exchange =
                    self.security.proto.is_standard() && self.security.encryption_level > 0;
                // 服务端网络数据给出静态通道的通道号。
                for (i, ch) in self.cfg.channels.iter().enumerate() {
                    let mcs = if i < user_data.net.channels.len() {
                        user_data.net.channels[i]
                    } else {
                        1004 + i as u16
                    };
                    self.router.register_static(&ch.name_str(), mcs);
                }
                let pdu = CliPdu::ErectDomain;
                self.send(pdu, actions)?;
                self.enter(Stage::DomainErected, events);
                let pdu = CliPdu::AttachUser;
                self.send(pdu, actions)?;
            }
            SrvPdu::AttachUserConfirm { user_id } => {
                self.enter(Stage::UserAttached, events);
                self.user_channel = user_id;
                // 依次 join：用户通道、I/O 通道、各静态通道。
                self.join_queue = vec![user_id, 1003];
                for ch in &self.cfg.channels {
                    if let Some(crate::channel::ChannelId::Static(n)) =
                        self.router.id_of(&ch.name_str())
                    {
                        self.join_queue.push(n);
                    }
                }
                self.joined = 0;
                if let Some(id) = self.join_queue.first().copied() {
                    let pdu = CliPdu::JoinChannel(id);
                    self.send(pdu, actions)?;
                }
            }
            SrvPdu::JoinConfirm { channel } => {
                // 服务端会为每个 join 回一个 confirm。
                if self.join_queue.first().copied() == Some(channel) {
                    self.join_queue.remove(0);
                }
                self.joined += 1;
                if let Some(id) = self.join_queue.first().copied() {
                    let pdu = CliPdu::JoinChannel(id);
                    self.send(pdu, actions)?;
                } else {
                    self.enter(Stage::ChannelsJoined, events);
                    self.after_channels_joined(actions, events)?;
                }
            }
            SrvPdu::LicenseError {
                error,
                state_transition,
                blob: _,
            } => {
                events.push(SessionEvent::LicenseError {
                    error,
                    state_transition,
                });
                self.enter(Stage::LicensingDone, events);
            }
            SrvPdu::DemandActive {
                share_id,
                caps,
                source_descriptor: _,
                session_id: _,
            } => {
                self.enter(Stage::DemandActiveReceived, events);
                self.share_id = share_id;
                self.params = parse_server_caps(&caps)?;
                self.params.share_id = share_id;
                events.push(SessionEvent::ParamsReady(Box::new(self.params.clone())));
                let pdu = self.build_confirm_active()?;
                self.send(pdu, actions)?;
                self.enter(Stage::ConfirmActiveSent, events);
                // Deactivate All 用同一类型的 PDU 表达，服务端不回执。
                self.enter(Stage::Deactivated, events);
                let pdu = CliPdu::Synchronize {
                    target_user: self.user_channel as u32,
                };
                self.send(pdu, actions)?;
                self.enter(Stage::Synchronized, events);
            }
            SrvPdu::Synchronize { .. } => {
                // 服务端 Synchronize 到达后发 Cooperate + Request Control。
                self.enter(Stage::Synchronized, events);
            }
            SrvPdu::Control { action, .. } => {
                if action == CONTROL_ACTION_COOPERATE {
                    self.enter(Stage::ControlCooperated, events);
                    let pdu = CliPdu::Control {
                        target_user: self.user_channel as u32,
                        action: CONTROL_ACTION_REQUEST_CONTROL,
                    };
                    self.send(pdu, actions)?;
                    self.enter(Stage::ControlRequested, events);
                    let pdu = CliPdu::FontList {
                        sequence: 0,
                        fonts: Vec::new(),
                    };
                    self.send(pdu, actions)?;
                    self.enter(Stage::FontListSent, events);
                    self.enter(Stage::Ready, events);
                } else if action == CONTROL_ACTION_REQUEST_CONTROL {
                    self.enter(Stage::ControlRequested, events);
                }
            }
            SrvPdu::FontMap { .. } => {
                if !self.stage.is_ready() {
                    self.enter(Stage::Ready, events);
                }
            }
            SrvPdu::AutoDetectReq {
                sequence,
                request_type,
            } => {
                events.push(SessionEvent::AutoDetect {
                    sequence,
                    request_type,
                });
            }
            SrvPdu::AutoDetectRsp { sequence, response } => {
                events.push(SessionEvent::AutoDetect {
                    sequence,
                    request_type: response,
                });
            }
            SrvPdu::FastPath { flags, data } => {
                events.push(SessionEvent::FastPath { flags, data });
            }
            SrvPdu::ChannelData { channel_id, data } => {
                events.push(SessionEvent::ChannelData { channel_id, data });
            }
        }
        Ok(())
    }

    /// 通道全部 join 完成后的动作。
    fn after_channels_joined(
        &mut self,
        actions: &mut Vec<SessionAction>,
        events: &mut Vec<SessionEvent>,
    ) -> CoreResult<()> {
        self.router.set_dyn_state(DynChannelState::CapsSent);
        if self.security.send_security_exchange {
            // 标准安全：Security Exchange 的加密需要服务端公钥，
            // 真正加密由 `rusttsc-crypto` 完成，这里由调用方注入后重放。
            self.enter(Stage::SecurityExchanged, events);
        }
        let info = self.build_info_packet();
        let pdu = CliPdu::ClientInfo { info };
        self.send(pdu, actions)?;
        self.enter(Stage::ClientInfoSent, events);
        // 无授权服务端会直接回 Demand Active，有授权则先回 License Error。
        self.enter(Stage::LicensingDone, events);
        Ok(())
    }

    /// 应用协商结果。
    fn apply_negotiated(&mut self, selected: u32) -> CoreResult<()> {
        use crate::wire_types::SecurityProtocol;
        let proto = SecurityProtocol::from_flag(selected)
            .ok_or_else(|| CoreError::Wire(format!("unknown selected protocol {selected:#x}")))?;
        self.security.proto = proto;
        Ok(())
    }

    /// 组装 MCS Connect Initial 的 GCC user data。
    fn build_connect_initial(&mut self) -> CoreResult<CliPdu> {
        let core = encode_cs_core(&CoreDataCfg {
            width: self.cfg.width,
            height: self.cfg.height,
            color_depth: self.cfg.color_depth,
            client_name: &self.cfg.client_name,
            keyboard_layout: self.cfg.keyboard_layout,
            requested_protocols: self.cfg.protocol_mask(),
            connection_type: self.cfg.connection_type,
            perf_flags: self.cfg.perf_flags,
        });
        let sec = encode_cs_security();
        let net = encode_cs_net(&self.cfg.channels);
        let cluster = encode_cs_cluster();
        let msg = encode_cs_msg_channel();
        let mut blocks = vec![
            (UserDataId::CsCore, core),
            (UserDataId::CsSecurity, sec),
            (UserDataId::CsNet, net),
            (UserDataId::CsCluster, cluster),
            (UserDataId::CsMsgChannel, msg),
        ];
        if self.cfg.send_monitor_data {
            blocks.push((UserDataId::CsMonitor, encode_cs_monitor(&self.cfg)));
        }
        let ud = encode_user_data(&blocks);
        let _ = GCC_KEY;
        Ok(CliPdu::ConnectInitial { user_data: ud })
    }

    /// 组装 Client Info PDU。
    fn build_info_packet(&self) -> Vec<u8> {
        let (info, _flags) = encode_info_packet(&InfoPacketCfg {
            username: self.cfg.client_name.as_str(),
            domain: "",
            password: "",
            alternate_shell: "",
            working_dir: "",
            auto_reconnect_cookie: &[],
        });
        info
    }

    /// 组装 Confirm Active PDU。
    fn build_confirm_active(&mut self) -> CoreResult<CliPdu> {
        let mut params = self.params.clone();
        let caps: CapSets = build_client_caps(&self.cfg, &mut params)?;
        resolve_graphics(&self.cfg, &caps, &mut params);
        self.params = params;
        Ok(CliPdu::ConfirmActive {
            share_id: self.share_id,
            caps: caps.into_blocks(),
        })
    }

    /// 入队一个输入事件。
    pub fn queue_input(&mut self, ev: InputEvent) {
        self.input.push(ev);
    }

    /// 取出并编码待发送的输入，无事件时返回 None。
    pub fn flush_input(&mut self) -> Option<Vec<u8>> {
        if self.input.is_empty() {
            return None;
        }
        self.input.coalesce();
        let events = self.input.take();
        match self.codec.write_input(&events) {
            Ok(b) => {
                self.bytes_out += b.len() as u64;
                Some(b)
            }
            Err(_) => None,
        }
    }

    /// 发送一个客户端 PDU 并记录字节数。
    fn send(&mut self, pdu: CliPdu, actions: &mut Vec<SessionAction>) -> CoreResult<()> {
        let bytes = self.codec.write_client(&pdu)?;
        if bytes.is_empty() {
            // 本层尚未实现的 PDU：只记日志，不打断连接序列。
            tracing::debug!(pdu = ?pdu, "client pdu not encoded by local codec");
            return Ok(());
        }
        self.bytes_out += bytes.len() as u64;
        actions.push(SessionAction::Send(bytes));
        Ok(())
    }
}

/// 从缓冲里取出一整帧（TPKT 或 FastPath），不足则返回 None。
fn take_frame(buf: &mut Vec<u8>) -> CoreResult<Option<Vec<u8>>> {
    if buf.is_empty() {
        return Ok(None);
    }
    if buf[0] == TPKT_VERSION && buf.len() >= 2 && buf[1] == TPKT_RESERVED {
        if buf.len() < 4 {
            return Ok(None);
        }
        // TPKT 长度字段是大端。
        let len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
        if len < 4 {
            return Err(CoreError::Wire(format!("tpkt length {len}")));
        }
        if buf.len() < len {
            return Ok(None);
        }
        let frame: Vec<u8> = buf.drain(..len).collect();
        return Ok(Some(frame));
    }
    // FastPath：1 字节 flags + 2 字节 7-bit 小端长度（含头自身）。
    // 注意不是「2 字节长度 + 1 字节 flags」，否则长度计算会错位。
    if buf.len() < 3 {
        return Ok(None);
    }
    let len = ((buf[1] as usize & 0x7F) << 7) | (buf[0] as usize & 0x7F);
    if len < 3 {
        return Err(CoreError::Wire(format!("fastpath length {len}")));
    }
    if buf.len() < len {
        return Ok(None);
    }
    let frame: Vec<u8> = buf.drain(..len).collect();
    Ok(Some(frame))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::ByteReader;

    fn session() -> Session {
        Session::new(SessionCfg::default().with_default_channels())
    }

    #[test]
    fn start_emits_x224_cr_with_tpkt_header() {
        let mut s = session();
        let a = s.start(Some("Test")).expect("start");
        match a {
            SessionAction::Send(b) => {
                assert_eq!(b[0], TPKT_VERSION);
                // TPKT 长度字段是大端。
                assert_eq!(u16::from_be_bytes([b[2], b[3]]) as usize, b.len());
                // LI 不含 TPKT 头与自己：total - 5
                assert_eq!(b[4] as usize, b.len() - 5);
                assert_eq!(s.stage(), Stage::X224CrSent);
                assert_eq!(s.bytes_out(), b.len() as u64);
            }
            _ => panic!("expected send"),
        }
    }

    #[test]
    fn start_twice_is_bad_transition() {
        let mut s = session();
        s.start(None).unwrap();
        assert!(matches!(
            s.start(None),
            Err(CoreError::BadTransition { .. })
        ));
    }

    #[test]
    fn take_frame_waits_for_full_tpkt() {
        // 合法的半包：TPKT 头声明 7 字节，只来了 5 字节。
        let mut b = vec![TPKT_VERSION, TPKT_RESERVED, 0, 7, 0x02];
        assert!(take_frame(&mut b).unwrap().is_none());
        b.extend_from_slice(&[0xF0, 0x80]);
        let f = take_frame(&mut b).unwrap().expect("frame");
        assert_eq!(f.len(), 7);
        assert!(b.is_empty());
    }

    #[test]
    fn take_frame_rejects_malformed_tpkt_length() {
        // 声明长度为 0 的 TPKT 是坏帧，不应无限等待。
        let mut b = vec![TPKT_VERSION, TPKT_RESERVED, 0, 0, 0xAA];
        assert!(matches!(take_frame(&mut b), Err(CoreError::Wire(_))));
    }

    #[test]
    fn take_frame_splits_two_pdus() {
        // 每帧 7 字节，TPKT 长度字段是大端 00 07。
        let mut b = vec![
            TPKT_VERSION,
            0,
            0,
            7,
            0x02,
            0xF0,
            0x80,
            TPKT_VERSION,
            0,
            0,
            7,
            0x02,
            0xF0,
            0x80,
        ];
        let f1 = take_frame(&mut b).unwrap().expect("f1");
        let f2 = take_frame(&mut b).unwrap().expect("f2");
        assert_eq!(f1.len(), 7);
        assert_eq!(f2.len(), 7);
        assert!(take_frame(&mut b).unwrap().is_none());
    }

    #[test]
    fn take_frame_fastpath_length_is_7bit_little_endian() {
        // 长度 6：低 7 位 6，高位 0
        let mut b = vec![0x06, 0x00, 0x00, 0xAA, 0xBB, 0xCC];
        let f = take_frame(&mut b).unwrap().expect("fastpath");
        assert_eq!(f.len(), 6);
        assert_eq!(f[3], 0xAA);
    }

    #[test]
    fn take_frame_rejects_zero_length() {
        let mut b = vec![0x00, 0x00, 0x00];
        assert!(take_frame(&mut b).is_err());
    }

    #[test]
    fn x224_cc_with_failure_becomes_failed() {
        let mut s = session();
        s.start(None).unwrap();
        // 构造一个带 RDP_NEG_FAILURE 的 Connection Confirm。
        let fail = NegPdu::Failure { code: 0x0000_0301 };
        let mut payload = vec![0x02, 0xD0, 0x00, 0x00, 0x12, 0x34, 0x00];
        payload.extend_from_slice(&fail.encode());
        let mut frame = vec![TPKT_VERSION, 0, 0, 0];
        frame.extend_from_slice(&payload);
        let n = frame.len() as u16;
        frame[2..4].copy_from_slice(&n.to_be_bytes());
        let mut buf = frame;
        let e = s.on_bytes(&mut buf).unwrap_err();
        assert!(matches!(e, CoreError::NegotiationFailure { .. }));
        assert_eq!(s.stage(), Stage::Failed);
    }

    #[test]
    fn half_packet_is_buffered_not_consumed() {
        let mut s = session();
        s.start(None).unwrap();
        let mut buf = vec![TPKT_VERSION, 0, 0, 10, 0x02];
        let (a, ev) = s.on_bytes(&mut buf).unwrap();
        assert!(a.is_empty());
        assert!(ev.is_empty());
        assert_eq!(buf.len(), 5, "unconsumed bytes stay in the buffer");
        assert_eq!(s.stage(), Stage::X224CrSent);
    }

    #[test]
    fn tick_times_out_a_stalled_stage() {
        let mut s = session();
        s.start(None).unwrap();
        s.tick(1_000).unwrap();
        let e = s.tick(1_000 + STAGE_TIMEOUT_MS + 1).unwrap_err();
        assert!(matches!(e, CoreError::Timeout { .. }));
        assert_eq!(s.stage(), Stage::Failed);
    }

    #[test]
    fn input_flush_produces_fastpath_bytes() {
        let mut s = session();
        assert!(s.flush_input().is_none());
        s.queue_input(InputEvent::mouse_move(3, 4));
        let b = s.flush_input().expect("bytes");
        assert_eq!(b[2] & 0x01, 0);
        let declared = ((b[1] as usize & 0x7F) << 7) | (b[0] as usize & 0x7F);
        assert_eq!(declared, b.len());
        assert!(s.flush_input().is_none());
    }

    #[test]
    fn flush_input_reports_encoded_size() {
        let mut s = session();
        s.queue_input(InputEvent::mouse_move(1, 2));
        let b = s.flush_input().expect("fastpath bytes");
        // 头 3 字节 + 一条鼠标事件（eventCode|flags 1 + pointerFlags 2 + x 2 + y 2）
        assert!(!b.is_empty(), "fastpath input must produce bytes");
        let l0 = b.len() as u8;
        let l1 = ((b.len() >> 7) & 0x7F) as u8;
        assert_eq!(&b[..3], &[l0 & 0x7F, l1, 0x00]);
    }

    #[test]
    fn input_coalesces_moves_before_encoding() {
        let mut s = session();
        s.queue_input(InputEvent::mouse_move(1, 1));
        s.queue_input(InputEvent::mouse_move(2, 2));
        let b = s.flush_input().expect("bytes");
        assert!(!b.is_empty(), "coalesced batch must still encode");
    }

    #[test]
    fn info_packet_is_usable() {
        let s = session();
        let info = s.build_info_packet();
        assert!(info.len() >= 20);
        let mut r = ByteReader::new(&info);
        let _flags = r.u32().unwrap();
        assert!(r.u32().is_ok());
    }

    #[test]
    fn timeout_budget_zero_when_ready() {
        let mut s = session();
        s.stage = Stage::Ready;
        assert_eq!(s.timeout_budget_ms(), 0);
        s.stage = Stage::Idle;
        assert_eq!(s.timeout_budget_ms(), STAGE_TIMEOUT_MS);
    }

    #[test]
    fn stage_names_are_stable() {
        assert_eq!(Stage::Ready.name(), "Ready");
        assert!(Stage::Ready.is_ready());
        assert!(Stage::Closed.is_terminal());
        assert!(Stage::Failed.is_terminal());
        assert!(!Stage::Idle.is_terminal());
    }

    #[test]
    fn server_network_data_registers_channel_ids() {
        let mut s = session();
        // 手工把通道注册成服务端给出的号。
        s.router_mut().register_static("rdpdr", 1004);
        assert_eq!(
            s.router().id_of("rdpdr"),
            Some(crate::channel::ChannelId::Static(1004))
        );
    }
}
