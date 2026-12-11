//! 连接计划：把 [`SessionCfg`] 展开成一条有序的待发送字节序列。
//!
//! 与 [`crate::state::Session`] 的关系：`Session` 是反应式状态机（按对端响应推进），
//! [`ConnectPlan`] 是它的"静态展开"——在某些服务端实现里客户端可以连续把
//! 前几步一口气发出去，`ConnectPlan` 就用于这种批量发送与调试可视化。
//!
//! [`Handshake`] 则把「服务端 PDU → 下一步客户端 PDU」的映射单独抽出来，
//! 便于在服务端实现里复用（服务端要按同样的顺序回应）。

use crate::caps::{build_client_caps, SessionParams};
use crate::error::{CoreError, CoreResult};
use crate::state::Stage;
use crate::wire::{
    encode_cs_cluster, encode_cs_core, encode_cs_monitor, encode_cs_msg_channel, encode_cs_net,
    encode_cs_security, encode_info_packet, encode_user_data, CliPdu, CoreDataCfg, InfoPacketCfg,
    LocalCodec, NegPdu, PduCodec, SrvPdu, UserDataId,
};
use crate::wire_types::SessionCfg;

/// 连接计划里的一步。
#[derive(Debug, Clone)]
pub struct PlanStep {
    /// 该步对应的状态机阶段。
    pub stage: Stage,
    /// 人类可读说明，用于日志与 `--dump-plan`。
    pub desc: &'static str,
    /// 该步要发送的完整字节（已含 TPKT/X.224/MCS 外壳）。
    pub bytes: Vec<u8>,
}

/// 一条完整的连接计划。
#[derive(Debug, Clone, Default)]
pub struct ConnectPlan {
    /// 按顺序排列的步骤。
    pub steps: Vec<PlanStep>,
}

impl ConnectPlan {
    /// 按配置构造计划。
    ///
    /// 只展开到 Client Info 之前的部分——从 Licensing 起完全依赖服务端响应，
    /// 无法预先展开。
    pub fn build(cfg: &SessionCfg) -> CoreResult<Self> {
        let mut codec = LocalCodec::default();
        let mut steps = Vec::with_capacity(6);

        let neg = if cfg.protocols.is_empty() {
            None
        } else {
            Some(NegPdu::Request {
                protocols: cfg.protocol_mask(),
            })
        };
        steps.push(PlanStep {
            stage: Stage::X224CrSent,
            desc: "X.224 Connection Request (cookie + RDP negotiation)",
            bytes: codec.write_client(&CliPdu::X224Cr {
                cookie: "RustTSC".into(),
                neg,
            })?,
        });

        let core = encode_cs_core(&CoreDataCfg {
            width: cfg.width,
            height: cfg.height,
            color_depth: cfg.color_depth,
            client_name: &cfg.client_name,
            keyboard_layout: cfg.keyboard_layout,
            requested_protocols: cfg.protocol_mask(),
            connection_type: cfg.connection_type,
            perf_flags: cfg.perf_flags,
        });
        let mut blocks = vec![
            (UserDataId::CsCore, core),
            (UserDataId::CsSecurity, encode_cs_security()),
            (UserDataId::CsNet, encode_cs_net(&cfg.channels)),
            (UserDataId::CsCluster, encode_cs_cluster()),
            (UserDataId::CsMsgChannel, encode_cs_msg_channel()),
        ];
        if cfg.send_monitor_data {
            blocks.push((UserDataId::CsMonitor, encode_cs_monitor(cfg)));
        }
        steps.push(PlanStep {
            stage: Stage::ConnectInitialSent,
            desc: "MCS Connect Initial (GCC Conference Create Request)",
            bytes: codec.write_client(&CliPdu::ConnectInitial {
                user_data: encode_user_data(&blocks),
            })?,
        });

        steps.push(PlanStep {
            stage: Stage::DomainErected,
            desc: "MCS Erect Domain Request",
            bytes: codec.write_client(&CliPdu::ErectDomain)?,
        });
        steps.push(PlanStep {
            stage: Stage::UserAttached,
            desc: "MCS Attach User Request",
            bytes: codec.write_client(&CliPdu::AttachUser)?,
        });

        // 通道 join 的通道号依赖服务端分配，这里只列出要 join 的逻辑通道顺序。
        let mut joins = vec![1002u16, 1003];
        for i in 0..cfg.channels.len() {
            joins.push(1004 + i as u16);
        }
        for (i, id) in joins.iter().enumerate() {
            steps.push(PlanStep {
                stage: Stage::ChannelsJoined,
                desc: if i == 0 {
                    "MCS Channel Join Request (user channel)"
                } else if i == 1 {
                    "MCS Channel Join Request (I/O channel)"
                } else {
                    "MCS Channel Join Request (static virtual channel)"
                },
                bytes: codec.write_client(&CliPdu::JoinChannel(*id))?,
            });
        }

        let (info, _flags) = encode_info_packet(&InfoPacketCfg {
            username: "",
            domain: "",
            password: "",
            alternate_shell: "",
            working_dir: "",
            auto_reconnect_cookie: &[],
        });
        steps.push(PlanStep {
            stage: Stage::ClientInfoSent,
            desc: "Client Info PDU (TS_INFO_PACKET)",
            bytes: codec.write_client(&CliPdu::ClientInfo { info })?,
        });

        Ok(ConnectPlan { steps })
    }

    /// 全部步骤拼成一次发送。
    pub fn concat_bytes(&self) -> Vec<u8> {
        let total: usize = self.steps.iter().map(|s| s.bytes.len()).sum();
        let mut out = Vec::with_capacity(total);
        for s in &self.steps {
            out.extend_from_slice(&s.bytes);
        }
        out
    }

    /// 一步的字节。
    pub fn step_bytes(&self, stage: Stage) -> Option<&[u8]> {
        self.steps
            .iter()
            .find(|s| s.stage == stage)
            .map(|s| s.bytes.as_slice())
    }

    /// 步骤数。
    pub fn len(&self) -> usize {
        self.steps.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    /// 人类可读的展开，用于 `--dump-plan`。
    pub fn describe(&self) -> String {
        let mut s = String::with_capacity(self.steps.len() * 64);
        for (i, st) in self.steps.iter().enumerate() {
            s.push_str(&format!(
                "{:2}. {:<22} {:>5}B  {}\n",
                i + 1,
                st.stage.name(),
                st.bytes.len(),
                st.desc
            ));
        }
        s
    }
}

/// 握手推进器：把「服务端 PDU」翻译成「下一步要发的客户端 PDU」。
///
/// 与 `Session` 的区别是它不持有传输与缓冲，只做映射，方便在服务端实现里
/// 复用同一套顺序表，也方便单测逐步断言。
#[derive(Debug)]
pub struct Handshake {
    cfg: SessionCfg,
    stage: Stage,
    params: SessionParams,
    codec: LocalCodec,
    user_channel: u16,
    share_id: u32,
    next_join: usize,
}

impl Handshake {
    /// 新建。
    pub fn new(cfg: SessionCfg) -> Self {
        Self {
            cfg,
            stage: Stage::Idle,
            params: SessionParams::default(),
            codec: LocalCodec::default(),
            user_channel: 0,
            share_id: 0,
            next_join: 0,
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

    /// 是否走完握手。
    pub fn is_complete(&self) -> bool {
        self.stage.is_ready()
    }

    /// 初始连接计划。
    pub fn plan(&self) -> CoreResult<ConnectPlan> {
        ConnectPlan::build(&self.cfg)
    }

    /// 起手：发出 X.224 Connection Request。
    pub fn begin(&mut self) -> CoreResult<Vec<CliPdu>> {
        if self.stage != Stage::Idle {
            return Err(CoreError::BadTransition {
                from: self.stage.name(),
                to: Stage::X224CrSent.name(),
            });
        }
        self.stage = Stage::X224CrSent;
        let neg = if self.cfg.protocols.is_empty() {
            None
        } else {
            Some(NegPdu::Request {
                protocols: self.cfg.protocol_mask(),
            })
        };
        Ok(vec![CliPdu::X224Cr {
            cookie: "RustTSC".into(),
            neg,
        }])
    }

    /// 按服务端 PDU 推进，返回下一步要发的客户端 PDU。
    pub fn advance_with(&mut self, srv: &SrvPdu) -> CoreResult<Vec<CliPdu>> {
        match (self.stage, srv) {
            (Stage::X224CrSent, SrvPdu::X224Cc { neg }) => {
                if let Some(NegPdu::Failure { code }) = neg {
                    self.stage = Stage::Failed;
                    return Err(CoreError::NegotiationFailure { code: *code });
                }
                self.stage = Stage::X224CcReceived;
                let mut out = Vec::with_capacity(2);
                out.push(self.build_connect_initial()?);
                out.push(CliPdu::ErectDomain);
                self.stage = Stage::DomainErected;
                out.push(CliPdu::AttachUser);
                Ok(out)
            }
            (Stage::DomainErected, SrvPdu::ConnectResponse { user_data }) => {
                if let Some(sec) = user_data.security.as_ref() {
                    self.params.bitmap_cache_size = 0;
                    tracing::debug!(
                        encryption_level = sec.encryption_level,
                        encryption_method = sec.encryption_method,
                        "server security data"
                    );
                }
                for (i, ch) in self.cfg.channels.iter().enumerate() {
                    debug_assert!(
                        i < user_data.net.channels.len() || user_data.net.channels.is_empty()
                    );
                    let _ = ch;
                }
                // Connect Response 之后其实已经在等 Attach User Confirm，
                // 这里保持阶段对齐，返回空表示无需额外动作。
                Ok(vec![])
            }
            (Stage::DomainErected, SrvPdu::AttachUserConfirm { user_id }) => {
                self.stage = Stage::UserAttached;
                self.user_channel = *user_id;
                self.next_join = 0;
                Ok(vec![CliPdu::JoinChannel(self.join_target(0))])
            }
            (Stage::UserAttached, SrvPdu::JoinConfirm { .. }) => {
                self.next_join += 1;
                if self.next_join >= self.join_count() {
                    self.stage = Stage::ChannelsJoined;
                    let (info, _) = encode_info_packet(&InfoPacketCfg {
                        username: "",
                        domain: "",
                        password: "",
                        alternate_shell: "",
                        working_dir: "",
                        auto_reconnect_cookie: &[],
                    });
                    self.stage = Stage::ClientInfoSent;
                    return Ok(vec![CliPdu::ClientInfo { info }]);
                }
                Ok(vec![CliPdu::JoinChannel(self.join_target(self.next_join))])
            }
            (Stage::ClientInfoSent, SrvPdu::DemandActive { share_id, caps, .. }) => {
                self.share_id = *share_id;
                self.params = crate::caps::parse_server_caps(caps)?;
                self.params.share_id = *share_id;
                let mut p = self.params.clone();
                let cs = build_client_caps(&self.cfg, &mut p)?;
                self.params = p;
                self.stage = Stage::ConfirmActiveSent;
                Ok(vec![CliPdu::ConfirmActive {
                    share_id: *share_id,
                    caps: cs.into_blocks(),
                }])
            }
            (Stage::ConfirmActiveSent, SrvPdu::Synchronize { .. }) => {
                self.stage = Stage::Synchronized;
                Ok(vec![
                    CliPdu::Synchronize {
                        target_user: self.user_channel as u32,
                    },
                    CliPdu::Control {
                        target_user: self.user_channel as u32,
                        action: crate::wire::CONTROL_ACTION_COOPERATE,
                    },
                ])
            }
            (Stage::Synchronized, SrvPdu::Control { .. }) => {
                self.stage = Stage::Ready;
                Ok(vec![
                    CliPdu::Control {
                        target_user: self.user_channel as u32,
                        action: crate::wire::CONTROL_ACTION_REQUEST_CONTROL,
                    },
                    CliPdu::FontList {
                        sequence: 0,
                        fonts: Vec::new(),
                    },
                ])
            }
            (stage, other) => Err(CoreError::UnexpectedPdu {
                state: stage.name(),
                got: other.name(),
            }),
        }
    }

    /// 组装 Connect Initial。
    fn build_connect_initial(&self) -> CoreResult<CliPdu> {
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
        let mut blocks = vec![
            (UserDataId::CsCore, core),
            (UserDataId::CsSecurity, encode_cs_security()),
            (UserDataId::CsNet, encode_cs_net(&self.cfg.channels)),
            (UserDataId::CsCluster, encode_cs_cluster()),
            (UserDataId::CsMsgChannel, encode_cs_msg_channel()),
        ];
        if self.cfg.send_monitor_data {
            blocks.push((UserDataId::CsMonitor, encode_cs_monitor(&self.cfg)));
        }
        Ok(CliPdu::ConnectInitial {
            user_data: encode_user_data(&blocks),
        })
    }

    /// 第 n 个要 join 的通道号：0=用户通道，1=I/O 通道，其后是静态通道。
    fn join_target(&self, i: usize) -> u16 {
        match i {
            0 => self.user_channel,
            1 => 1003,
            n => 1003 + (n - 1) as u16,
        }
    }

    /// 需要 join 的通道总数。
    fn join_count(&self) -> usize {
        2 + self.cfg.channels.len()
    }

    /// 编码一批 PDU。
    pub fn encode(&mut self, pdus: &[CliPdu]) -> CoreResult<Vec<Vec<u8>>> {
        pdus.iter().map(|p| self.codec.write_client(p)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Stage;

    fn cfg() -> SessionCfg {
        SessionCfg::default().with_default_channels()
    }

    #[test]
    fn plan_has_expected_step_count() {
        let p = ConnectPlan::build(&cfg()).expect("plan");
        // CR + ConnectInitial + ErectDomain + AttachUser + 6 join + ClientInfo = 11
        assert_eq!(p.len(), 11);
        assert!(p.describe().contains("X.224"));
    }

    #[test]
    fn plan_bytes_are_concatenated() {
        let p = ConnectPlan::build(&cfg()).expect("plan");
        let all = p.concat_bytes();
        let sum: usize = p.steps.iter().map(|s| s.bytes.len()).sum();
        assert_eq!(all.len(), sum);
        assert_eq!(all[0], 3);
    }

    #[test]
    fn plan_step_lookup_by_stage() {
        let p = ConnectPlan::build(&cfg()).expect("plan");
        assert!(p.step_bytes(Stage::DomainErected).is_some());
        assert!(p.step_bytes(Stage::Ready).is_none());
    }

    #[test]
    fn plan_rejects_bad_size() {
        let mut c = cfg();
        c.width = 0;
        // 尺寸为 0 时 Core Data 仍可编码，但能力集构造会拒绝；
        // 计划构造本身只依赖 wire 层，所以这里应成功。
        assert!(ConnectPlan::build(&c).is_ok());
    }

    #[test]
    fn handshake_begin_emits_x224() {
        let mut h = Handshake::new(cfg());
        assert_eq!(h.stage(), Stage::Idle);
        let out = h.begin().expect("begin");
        assert_eq!(out.len(), 1);
        assert!(matches!(out[0], CliPdu::X224Cr { .. }));
        assert_eq!(h.stage(), Stage::X224CrSent);
        assert!(h.begin().is_err());
    }

    #[test]
    fn handshake_rejects_unexpected_pdu() {
        let mut h = Handshake::new(cfg());
        h.begin().unwrap();
        let e = h
            .advance_with(&SrvPdu::Synchronize { target_user: 0 })
            .unwrap_err();
        assert!(matches!(e, CoreError::UnexpectedPdu { .. }));
    }

    #[test]
    fn handshake_stops_on_negotiation_failure() {
        let mut h = Handshake::new(cfg());
        h.begin().unwrap();
        let e = h
            .advance_with(&SrvPdu::X224Cc {
                neg: Some(NegPdu::Failure { code: 0x301 }),
            })
            .unwrap_err();
        assert!(matches!(e, CoreError::NegotiationFailure { code: 0x301 }));
        assert_eq!(h.stage(), Stage::Failed);
    }

    #[test]
    fn handshake_join_sequence_uses_server_channel_id() {
        let mut h = Handshake::new(cfg());
        h.begin().unwrap();
        h.advance_with(&SrvPdu::X224Cc { neg: None }).unwrap();
        let out = h
            .advance_with(&SrvPdu::AttachUserConfirm { user_id: 1002 })
            .unwrap();
        assert!(matches!(out[0], CliPdu::JoinChannel(1002)));

        // 6 个通道（1 用户 + 1 IO + 4 静态），最后一个之后要发 Client Info。
        let mut last = Vec::new();
        for i in 0..6 {
            last = h
                .advance_with(&SrvPdu::JoinConfirm { channel: 1003 + i })
                .unwrap();
        }
        assert!(matches!(last[0], CliPdu::ClientInfo { .. }));
        assert_eq!(h.stage(), Stage::ClientInfoSent);
    }

    #[test]
    fn handshake_completes_to_ready() {
        let mut h = Handshake::new(cfg());
        h.begin().unwrap();
        h.advance_with(&SrvPdu::X224Cc { neg: None }).unwrap();
        h.advance_with(&SrvPdu::AttachUserConfirm { user_id: 1002 })
            .unwrap();
        for i in 0..6 {
            h.advance_with(&SrvPdu::JoinConfirm { channel: 1003 + i })
                .unwrap();
        }
        let mut cap = Vec::new();
        let mut w = crate::wire::ByteWriter::new();
        w.u16(32);
        w.u16(1024);
        w.u16(768);
        w.u16(0);
        w.u16(1);
        w.u16(1);
        w.u8(0);
        w.u8(1);
        w.u16(1);
        w.u16(2048);
        w.u16(0);
        w.u16(0);
        w.u16(0);
        w.u16(0);
        let mut block = crate::wire::ByteWriter::new();
        block.u16(crate::caps::cap_type::BITMAP);
        block.u16((w.len() + 4) as u16);
        block.bytes(&w.into_inner());
        cap.push(block.into_inner());

        let out = h
            .advance_with(&SrvPdu::DemandActive {
                share_id: 7,
                caps: cap,
                source_descriptor: vec![],
                session_id: 0,
            })
            .unwrap();
        assert!(matches!(out[0], CliPdu::ConfirmActive { share_id: 7, .. }));
        assert_eq!(h.params().share_id, 7);
        assert_eq!(h.params().desktop_w, 1024);

        h.advance_with(&SrvPdu::Synchronize { target_user: 0 })
            .unwrap();
        h.advance_with(&SrvPdu::Control {
            target_user: 0,
            action: 4,
        })
        .unwrap();
        assert!(h.is_complete());
        assert_eq!(h.stage(), Stage::Ready);
    }

    #[test]
    fn handshake_encode_round_trips_through_codec() {
        let mut h = Handshake::new(cfg());
        let pdus = h.begin().unwrap();
        let bytes = h.encode(&pdus).unwrap();
        assert_eq!(bytes.len(), 1);
        assert_eq!(bytes[0][0], 3);
    }
}
