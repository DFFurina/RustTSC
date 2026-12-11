//! 虚拟通道路由与分片重组。
//!
//! 静态通道（MCS 通道号固定）与动态通道（DRDYNVC 协商出通道号）都走这里。
//! `CHANNEL_PDU_HEADER` 的 `length` 是本次分片的字节数，`CHANNEL_FLAG_FIRST`
//! 与 `CHANNEL_FLAG_LAST` 标出整条消息的首尾；一个消息可能跨多个分片，
//! 多个通道的分片可以交错到达，所以每个通道各有一份重组缓冲。

use crate::error::{CoreError, CoreResult};
use crate::wire::{CHANNEL_FLAG_FIRST, CHANNEL_FLAG_LAST};
use std::collections::HashMap;

/// 单个通道消息的最大长度，超过直接报错，避免被对端撑爆内存。
pub const MAX_CHANNEL_MESSAGE: usize = 16 * 1024 * 1024;

/// 未来允许在重组缓冲里同时保留的最大通道数。
pub const MAX_INFLIGHT_CHANNELS: usize = 64;

/// 通道类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelKind {
    /// 静态虚拟通道，连接时由 Client Network Data 声明。
    Static,
    /// 动态虚拟通道，DRDYNVC 运行时创建。
    Dynamic,
}

/// 通道标识。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChannelId {
    /// MCS 用户通道。
    User,
    /// MCS I/O 通道（共享数据 PDU 走这里）。
    Io,
    /// 静态通道的 MCS 通道号。
    Static(u16),
    /// 动态通道的通道号。
    Dyn(u32),
    /// 未识别的通道号。
    Unknown(u16),
}

impl ChannelId {
    /// 是否是需要路由到虚拟通道处理器的通道。
    pub const fn is_virtual(self) -> bool {
        matches!(self, ChannelId::Static(_) | ChannelId::Dyn(_))
    }
}

/// 一条重组完成的通道消息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelMessage {
    /// 通道标识。
    pub id: ChannelId,
    /// 通道名（动态通道未注册名时为空）。
    pub name: String,
    /// 完整消息负载。
    pub data: Vec<u8>,
    /// 是否带 SHOW_PROTOCOL 标志。
    pub show_protocol: bool,
}

/// 通道统计，供性能 HUD 使用。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChannelStats {
    /// 收到的分片数。
    pub fragments_in: u64,
    /// 重组完成的消息数。
    pub messages_in: u64,
    /// 因超长被丢弃的分片数。
    pub oversize_dropped: u64,
    /// 因首片缺失被丢弃的分片数。
    pub orphan_dropped: u64,
    /// 当前占用重组缓冲的通道数。
    pub inflight: usize,
}

/// 单个通道的重组缓冲。
#[derive(Debug, Default)]
struct Reassembly {
    buf: Vec<u8>,
    started: bool,
}

/// DRDYNVC 协商状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DynChannelState {
    /// 尚未开始。
    Idle,
    /// 已发送 capabilities，等对端 caps 响应。
    CapsSent,
    /// 版本协商完成，可以创建通道。
    Ready { version: u16 },
    /// 已关闭。
    Closed,
}

impl DynChannelState {
    /// 是否可以创建动态通道。
    pub const fn can_create(self) -> bool {
        matches!(self, DynChannelState::Ready { .. })
    }

    /// 处理对端 capabilities PDU。
    pub fn on_capabilities(&mut self, version: u16) -> CoreResult<()> {
        if version != 1 && version != 2 && version != 3 {
            return Err(CoreError::Channel(format!("drdynvc version {version}")));
        }
        *self = DynChannelState::Ready { version };
        Ok(())
    }
}

/// 通道路由器：维护「通道号 ↔ 名称」映射，并把分片重组成完整消息。
#[derive(Debug)]
pub struct ChannelRouter {
    statics: HashMap<String, u16>,
    dyn_names: HashMap<u32, String>,
    reassembly: HashMap<u16, Reassembly>,
    dyn_state: DynChannelState,
    show_protocol_default: bool,
    stats: ChannelStats,
}

impl Default for ChannelRouter {
    fn default() -> Self {
        Self::new()
    }
}

impl ChannelRouter {
    /// 新建空路由表。
    pub fn new() -> Self {
        Self {
            statics: HashMap::new(),
            dyn_names: HashMap::new(),
            reassembly: HashMap::new(),
            dyn_state: DynChannelState::Idle,
            show_protocol_default: false,
            stats: ChannelStats::default(),
        }
    }

    /// 注册静态通道的 MCS 通道号。
    pub fn register_static(&mut self, name: &str, mcs_id: u16) {
        self.statics.insert(name.to_string(), mcs_id);
    }

    /// 注册动态通道名。
    pub fn register_dyn(&mut self, channel: u32, name: &str) {
        self.dyn_names.insert(channel, name.to_string());
    }

    /// DRDYNVC 状态。
    pub fn dyn_state(&self) -> DynChannelState {
        self.dyn_state
    }

    /// 更新 DRDYNVC 状态。
    pub fn set_dyn_state(&mut self, s: DynChannelState) {
        self.dyn_state = s;
    }

    /// 按通道号查名字。
    pub fn name_of(&self, id: ChannelId) -> Option<&str> {
        match id {
            ChannelId::Static(n) => self
                .statics
                .iter()
                .find(|(_, v)| **v == n)
                .map(|(k, _)| k.as_str()),
            ChannelId::Dyn(n) => self.dyn_names.get(&n).map(|s| s.as_str()),
            _ => None,
        }
    }

    /// 按名字查通道标识。
    pub fn id_of(&self, name: &str) -> Option<ChannelId> {
        if let Some(n) = self.statics.get(name) {
            return Some(ChannelId::Static(*n));
        }
        self.dyn_names
            .iter()
            .find(|(_, v)| v.as_str() == name)
            .map(|(k, _)| ChannelId::Dyn(*k))
    }

    /// 统计快照。
    pub fn stats(&self) -> ChannelStats {
        let mut s = self.stats;
        s.inflight = self.reassembly.values().filter(|r| r.started).count();
        s
    }

    /// 是否使用 SHOW_PROTOCOL 标志。
    pub fn set_show_protocol_default(&mut self, v: bool) {
        self.show_protocol_default = v;
    }

    /// 处理一条 MCS Send Data Indication 里解出的通道分片。
    ///
    /// `flags` 为 `CHANNEL_FLAG_*` 位组合，`data` 是分片负载（不含 8 字节头）。
    pub fn on_fragment(
        &mut self,
        channel: u16,
        flags: u32,
        data: &[u8],
    ) -> CoreResult<Option<ChannelMessage>> {
        self.stats.fragments_in += 1;

        let first = flags & CHANNEL_FLAG_FIRST != 0;
        let last = flags & CHANNEL_FLAG_LAST != 0;
        let show_protocol =
            flags & crate::wire::CHANNEL_FLAG_SHOW_PROTOCOL != 0 || self.show_protocol_default;

        if self.reassembly.len() > MAX_INFLIGHT_CHANNELS && !self.reassembly.contains_key(&channel)
        {
            // 太多通道在重组中，直接拒绝新通道，防止内存膨胀。
            self.stats.oversize_dropped += 1;
            return Err(CoreError::Channel("too many inflight channels".into()));
        }

        let slot = self.reassembly.entry(channel).or_default();

        if first {
            slot.buf.clear();
            slot.started = true;
        } else if !slot.started {
            // 没有首片就收到后续片，丢弃。
            self.stats.orphan_dropped += 1;
            return Ok(None);
        }

        if slot.buf.len() + data.len() > MAX_CHANNEL_MESSAGE {
            slot.buf.clear();
            slot.started = false;
            self.stats.oversize_dropped += 1;
            return Err(CoreError::Channel(format!(
                "channel message exceeds {MAX_CHANNEL_MESSAGE} bytes"
            )));
        }

        slot.buf.extend_from_slice(data);

        if !last {
            return Ok(None);
        }

        // 把重组结果搬出来，先结束对 self.reassembly 的可变借用，
        // 再查通道名与记统计，避免同一次调用里借 self 两次。
        let (body, started_reset) = {
            let slot = match self.reassembly.get_mut(&channel) {
                Some(s) => s,
                None => return Ok(None),
            };
            (core::mem::take(&mut slot.buf), slot.started)
        };
        let _ = started_reset;
        if let Some(s) = self.reassembly.get_mut(&channel) {
            s.started = false;
        }

        let id = if self.statics.values().any(|v| *v == channel) {
            ChannelId::Static(channel)
        } else {
            ChannelId::Unknown(channel)
        };
        let name = self.name_of(id).unwrap_or("").to_string();
        self.stats.messages_in += 1;
        Ok(Some(ChannelMessage {
            id,
            name,
            data: body,
            show_protocol,
        }))
    }

    /// 处理动态通道分片（通道号是 u32）。
    pub fn on_dyn_fragment(
        &mut self,
        channel: u32,
        flags: u32,
        data: &[u8],
    ) -> CoreResult<Option<ChannelMessage>> {
        // 动态通道的通道号在 DRDYNVC 里是 u32，但重组按 u16 复用同一张表时
        // 会把高 16 位丢掉，所以这里直接对 u32 做一次到 u16 的折叠前先查表。
        if let Some(mut msg) = self.on_fragment(channel as u16, flags, data)? {
            msg.id = ChannelId::Dyn(channel);
            msg.name = self.dyn_names.get(&channel).cloned().unwrap_or_default();
            return Ok(Some(msg));
        }
        Ok(None)
    }

    /// 清空某通道的重组缓冲。
    pub fn reset_channel(&mut self, channel: u16) {
        if let Some(r) = self.reassembly.get_mut(&channel) {
            r.buf.clear();
            r.started = false;
        }
    }

    /// 清空全部重组缓冲。
    pub fn reset_all(&mut self) {
        self.reassembly.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{CHANNEL_FLAG_FIRST, CHANNEL_FLAG_LAST, CHANNEL_FLAG_SHOW_PROTOCOL};

    fn router() -> ChannelRouter {
        let mut r = ChannelRouter::new();
        r.register_static("rdpdr", 1004);
        r.register_static("cliprdr", 1005);
        r
    }

    #[test]
    fn single_fragment_message() {
        let mut r = router();
        let m = r
            .on_fragment(1004, CHANNEL_FLAG_FIRST | CHANNEL_FLAG_LAST, b"hi")
            .unwrap()
            .expect("message");
        assert_eq!(m.data, b"hi");
        assert_eq!(m.name, "rdpdr");
        assert_eq!(m.id, ChannelId::Static(1004));
        assert_eq!(r.stats().messages_in, 1);
    }

    #[test]
    fn two_fragments_join() {
        let mut r = router();
        assert!(r
            .on_fragment(1004, CHANNEL_FLAG_FIRST, b"ab")
            .unwrap()
            .is_none());
        let m = r
            .on_fragment(1004, CHANNEL_FLAG_LAST, b"cd")
            .unwrap()
            .expect("msg");
        assert_eq!(m.data, b"abcd");
    }

    #[test]
    fn three_fragments_middle_has_no_flags() {
        let mut r = router();
        assert!(r
            .on_fragment(1005, CHANNEL_FLAG_FIRST, b"1")
            .unwrap()
            .is_none());
        assert!(r.on_fragment(1005, 0, b"2").unwrap().is_none());
        let m = r
            .on_fragment(1005, CHANNEL_FLAG_LAST, b"3")
            .unwrap()
            .expect("msg");
        assert_eq!(m.data, b"123");
        assert_eq!(m.name, "cliprdr");
    }

    #[test]
    fn interleaved_channels_do_not_mix() {
        let mut r = router();
        assert!(r
            .on_fragment(1004, CHANNEL_FLAG_FIRST, b"A")
            .unwrap()
            .is_none());
        assert!(r
            .on_fragment(1005, CHANNEL_FLAG_FIRST, b"B")
            .unwrap()
            .is_none());
        let a = r
            .on_fragment(1004, CHANNEL_FLAG_LAST, b"a")
            .unwrap()
            .expect("a");
        let b = r
            .on_fragment(1005, CHANNEL_FLAG_LAST, b"b")
            .unwrap()
            .expect("b");
        assert_eq!(a.data, b"Aa");
        assert_eq!(b.data, b"Bb");
    }

    #[test]
    fn orphan_fragment_dropped() {
        let mut r = router();
        let out = r.on_fragment(1004, CHANNEL_FLAG_LAST, b"tail").unwrap();
        assert!(out.is_none());
        assert_eq!(r.stats().orphan_dropped, 1);
    }

    #[test]
    fn oversize_fragment_rejected() {
        let mut r = router();
        r.on_fragment(1004, CHANNEL_FLAG_FIRST, &vec![0u8; 1024])
            .unwrap();
        let big = vec![0u8; MAX_CHANNEL_MESSAGE + 1];
        let e = r.on_fragment(1004, CHANNEL_FLAG_LAST, &big).unwrap_err();
        assert!(matches!(e, CoreError::Channel(_)));
        assert_eq!(r.stats().oversize_dropped, 1);
        // 出错后该通道被重置，可以重新开始。
        assert!(r
            .on_fragment(1004, CHANNEL_FLAG_FIRST, b"x")
            .unwrap()
            .is_none());
    }

    #[test]
    fn show_protocol_flag_reported() {
        let mut r = router();
        r.set_show_protocol_default(true);
        let m = r
            .on_fragment(1004, CHANNEL_FLAG_FIRST | CHANNEL_FLAG_LAST, b"x")
            .unwrap()
            .expect("msg");
        assert!(m.show_protocol);
        r.set_show_protocol_default(false);
        let m2 = r
            .on_fragment(
                1004,
                CHANNEL_FLAG_FIRST | CHANNEL_FLAG_LAST | CHANNEL_FLAG_SHOW_PROTOCOL,
                b"x",
            )
            .unwrap()
            .expect("msg");
        assert!(m2.show_protocol);
    }

    #[test]
    fn id_and_name_lookup_both_ways() {
        let r = router();
        assert_eq!(r.id_of("rdpdr"), Some(ChannelId::Static(1004)));
        assert_eq!(r.name_of(ChannelId::Static(1005)), Some("cliprdr"));
        assert_eq!(r.id_of("nope"), None);
    }

    #[test]
    fn dyn_channel_state_machine() {
        let mut s = DynChannelState::Idle;
        assert!(!s.can_create());
        assert!(s.on_capabilities(9).is_err());
        s.on_capabilities(2).unwrap();
        assert!(s.can_create());
        assert_eq!(s, DynChannelState::Ready { version: 2 });
    }

    #[test]
    fn dyn_fragment_carries_dyn_id() {
        let mut r = router();
        r.register_dyn(7, "rdpgfx");
        let m = r
            .on_dyn_fragment(7, CHANNEL_FLAG_FIRST | CHANNEL_FLAG_LAST, b"gfx")
            .unwrap()
            .expect("msg");
        assert_eq!(m.id, ChannelId::Dyn(7));
        assert_eq!(m.name, "rdpgfx");
        assert_eq!(m.data, b"gfx");
    }

    #[test]
    fn reset_clears_reassembly() {
        let mut r = router();
        r.on_fragment(1004, CHANNEL_FLAG_FIRST, b"partial").unwrap();
        assert_eq!(r.stats().inflight, 1);
        r.reset_all();
        assert_eq!(r.stats().inflight, 0);
        assert!(r
            .on_fragment(1004, CHANNEL_FLAG_LAST, b"tail")
            .unwrap()
            .is_none());
    }

    #[test]
    fn unknown_channel_still_reassembles() {
        let mut r = router();
        let m = r
            .on_fragment(2000, CHANNEL_FLAG_FIRST | CHANNEL_FLAG_LAST, b"z")
            .unwrap()
            .expect("msg");
        assert_eq!(m.id, ChannelId::Unknown(2000));
        assert_eq!(m.name, "");
    }
}
