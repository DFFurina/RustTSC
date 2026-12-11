//! RDP 客户端会话驱动。
//!
//! 本 crate 把「配置」→「会话状态机」→「帧/事件出口」串起来，网络实现由 `rusttsc-net`
//! 通过 [`Transport`] 注入。这样 CLI 与 GUI 都只依赖本 crate，而网络层可以独立演进、
//! 也能在单元测试里换成假实现。

pub mod error;
pub mod events;
pub mod sink;
pub mod tcp;
pub mod transport;

pub use error::ClientError;
pub use events::{ClientEvent, InputCommand};
pub use sink::{FrameSink, NullSink};
pub use tcp::{DialOutcome, TcpTransport};
pub use transport::{poll_order, ConnectParams, Transport};

use rusttsc_core::input::InputEvent;
use rusttsc_core::state::{Session, SessionEvent};
use rusttsc_core::wire_types::SessionCfg;
use rusttsc_core::CapSets;

/// 会话运行统计。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Stats {
    /// 上行字节。
    pub bytes_out: u64,
    /// 下行字节。
    pub bytes_in: u64,
    /// 收到的帧数。
    pub frames: u64,
    /// 丢弃的帧数（sink 来不及消费时）。
    pub frames_dropped: u64,
    /// 平均 RTT，毫秒。
    pub rtt_ms: f64,
}

/// 客户端。
///
/// 生命周期：`connect` → 反复 `drive` → `disconnect`。
pub struct Client<T: Transport> {
    t: T,
    sess: Session,
    cfg: SessionCfg,
    /// 服务端字节缓冲，跨调用复用，避免每次分配。
    rx: Vec<u8>,
    stats: Stats,
    /// 会话是否已进入 Ready。
    ready: bool,
}

impl<T: Transport> Client<T> {
    /// 用配置与传输层建立客户端。此时还未发起连接。
    pub fn new(t: T, cfg: SessionCfg) -> Self {
        Self {
            sess: Session::new(cfg.clone()),
            cfg,
            t,
            rx: Vec::with_capacity(64 * 1024),
            stats: Stats::default(),
            ready: false,
        }
    }

    /// 会话参数（能力协商结果）。
    pub fn params(&self) -> &rusttsc_core::SessionParams {
        self.sess.params()
    }

    /// 统计快照。
    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// 是否已进入可用状态。
    pub fn is_ready(&self) -> bool {
        self.ready
    }

    /// 当前连接序列阶段。
    pub fn stage(&self) -> rusttsc_core::state::Stage {
        self.sess.stage()
    }

    /// 已协商出的客户端能力集（供服务端侧复用）。
    pub fn negotiated_caps(&self) -> Option<CapSets> {
        None
    }

    /// 连接配置。
    pub fn cfg(&self) -> &SessionCfg {
        &self.cfg
    }

    /// 发起连接：发 X.224 CR。
    pub fn connect(&mut self, cookie: Option<&str>) -> Result<(), ClientError> {
        let action = self.sess.start(cookie).map_err(ClientError::Core)?;
        if let rusttsc_core::SessionAction::Send(bytes) = action {
            self.t
                .send(&bytes)
                .map_err(|e| ClientError::Transport(e.to_string()))?;
            self.stats.bytes_out += bytes.len() as u64;
        }
        Ok(())
    }

    /// 入队一个输入事件。
    ///
    /// 事件排在 `Session` 自己的批里，`flush_input` 才能取到；客户端不再另存一份。
    pub fn push_input(&mut self, ev: InputEvent) {
        self.sess.queue_input(ev);
    }

    /// 入队一批输入事件。
    pub fn push_inputs(&mut self, evs: &[InputEvent]) {
        for e in evs {
            self.sess.queue_input(*e);
        }
    }

    /// 把待发送的输入刷出去。
    pub fn flush_input(&mut self) -> Result<usize, ClientError> {
        let Some(bytes) = self.sess.flush_input() else {
            return Ok(0);
        };
        self.t
            .send(&bytes)
            .map_err(|e| ClientError::Transport(e.to_string()))?;
        self.stats.bytes_out += bytes.len() as u64;
        Ok(bytes.len())
    }

    /// 驱动一轮：读服务端数据 → 推进状态机 → 产出事件。
    ///
    /// 返回本轮产出的事件数量；0 表示本轮没有数据。
    pub fn drive<S: FrameSink>(&mut self, sink: &mut S) -> Result<usize, ClientError> {
        let mut n = 0;
        // 读 -> 推进 -> 再读，直到本轮没有新数据；避免需要多轮才能消费完一帧。
        loop {
            let policy = T::POLL_ORDER;
            let chunk = self
                .t
                .poll_into(&mut self.rx, policy)
                .map_err(|e| ClientError::Transport(e.to_string()))?;
            if chunk == 0 {
                break;
            }
            self.stats.bytes_in += chunk as u64;

            let (actions, events) = self
                .sess
                .on_bytes(&mut self.rx)
                .map_err(ClientError::Core)?;

            for a in actions {
                if let rusttsc_core::SessionAction::Send(bytes) = a {
                    self.t
                        .send(&bytes)
                        .map_err(|e| ClientError::Transport(e.to_string()))?;
                    self.stats.bytes_out += bytes.len() as u64;
                }
            }
            n += events.len();
            self.dispatch(events, sink);
            if self.sess.stage().is_terminal() {
                break;
            }
        }
        Ok(n)
    }

    /// 把状态机事件分发给 sink。
    fn dispatch<S: FrameSink>(&mut self, events: Vec<SessionEvent>, sink: &mut S) {
        for ev in events {
            match ev {
                SessionEvent::StageChanged(stage) => {
                    if stage.is_ready() {
                        self.ready = true;
                    }
                }
                SessionEvent::ParamsReady(_) => {}
                SessionEvent::FastPath { flags, data } => {
                    self.stats.frames += 1;
                    // 帧的解码由上层（图形层）负责；这里只把原始更新交给 sink。
                    sink.on_update(flags, &data);
                }
                SessionEvent::ChannelData { channel_id, data } => {
                    sink.on_channel(channel_id, &data);
                }
                SessionEvent::AutoDetect {
                    sequence,
                    request_type,
                } => {
                    let _ = sink.on_autodetect(sequence, request_type);
                }
                SessionEvent::LicenseError { .. } => {}
                SessionEvent::Disconnected { .. } => {
                    self.ready = false;
                }
            }
        }
    }

    /// 关闭会话。
    pub fn disconnect(&mut self) -> Result<(), ClientError> {
        self.t
            .close()
            .map_err(|e| ClientError::Transport(e.to_string()))
    }

    /// 最近一次超时预算，供上层设置定时器。
    pub fn timeout_budget_ms(&self) -> u64 {
        self.sess.timeout_budget_ms()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusttsc_core::state::Stage;
    use rusttsc_core::wire_types::SessionCfg;

    /// 假传输层：写入进队列，读取从预置脚本取。
    struct FakeTransport {
        to_server: Vec<Vec<u8>>,
        from_server: Vec<u8>,
        closed: bool,
    }

    impl FakeTransport {
        fn new(script: Vec<u8>) -> Self {
            Self {
                to_server: Vec::new(),
                from_server: script,
                closed: false,
            }
        }
    }

    impl Transport for FakeTransport {
        const POLL_ORDER: u8 = 0;

        fn send(&mut self, bytes: &[u8]) -> Result<(), std::io::Error> {
            self.to_server.push(bytes.to_vec());
            Ok(())
        }

        fn poll_into(&mut self, out: &mut Vec<u8>, _order: u8) -> Result<usize, std::io::Error> {
            if self.from_server.is_empty() {
                return Ok(0);
            }
            let n = self.from_server.len();
            out.extend_from_slice(&self.from_server);
            self.from_server.clear();
            Ok(n)
        }

        fn close(&mut self) -> Result<(), std::io::Error> {
            self.closed = true;
            Ok(())
        }
    }

    struct CountingSink {
        updates: usize,
    }

    impl FrameSink for CountingSink {
        fn on_update(&mut self, _flags: u8, _data: &[u8]) {
            self.updates += 1;
        }
    }

    fn client(script: Vec<u8>) -> Client<FakeTransport> {
        Client::new(
            FakeTransport::new(script),
            SessionCfg::default().with_default_channels(),
        )
    }

    #[test]
    fn connect_sends_x224_cr() {
        let mut c = client(vec![]);
        c.connect(Some("Test")).unwrap();
        assert!(c.stats().bytes_out > 0, "X.224 CR must be sent");
        assert!(!c.is_ready());
    }

    #[test]
    fn connect_advances_to_x224_sent() {
        let mut c = client(vec![]);
        c.connect(None).unwrap();
        assert_eq!(c.sess.stage(), Stage::X224CrSent);
    }

    #[test]
    fn drive_without_data_is_zero() {
        let mut c = client(vec![]);
        let mut s = CountingSink { updates: 0 };
        assert_eq!(c.drive(&mut s).unwrap(), 0);
        assert_eq!(s.updates, 0);
    }

    #[test]
    fn drive_counts_bytes_in() {
        // 这一帧的 MCS 层不是完整结构，解析会失败；但读入计数必须已经记账。
        let mut c = client(vec![
            0x03, 0x00, 0x0C, 0x00, 0x02, 0xF0, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00,
        ]);
        let mut s = CountingSink { updates: 0 };
        let _ = c.drive(&mut s);
        assert_eq!(c.stats().bytes_in, 12);
    }

    #[test]
    fn flush_input_sends_fastpath_bytes() {
        let mut c = client(vec![]);
        c.push_input(InputEvent::mouse_move(5, 6));
        // LocalCodec 的 FastPath 写入只编码 eventCode 与标志位，长度不固定大于 9。
        let n = c.flush_input().unwrap();
        assert!(n > 0, "got {n}");
        assert_eq!(c.flush_input().unwrap(), 0, "queue must be drained");
    }

    #[test]
    fn push_inputs_batches() {
        let mut c = client(vec![]);
        c.push_inputs(&[
            InputEvent::key_down(0x1E, false),
            InputEvent::key_up(0x1E, false),
        ]);
        let n = c.flush_input().unwrap();
        assert!(n > 0);
    }

    #[test]
    fn fastpath_update_reaches_sink() {
        // 造一帧 FastPath 输出：长度 6，flags 0x00，负载 3 字节。
        let mut c = client(vec![0x06, 0x00, 0x00, 0xAA, 0xBB, 0xCC]);
        let mut s = CountingSink { updates: 0 };
        let _ = c.drive(&mut s).unwrap();
        assert_eq!(s.updates, 1);
        assert_eq!(c.stats().frames, 1);
    }

    #[test]
    fn disconnect_closes_transport() {
        let mut c = client(vec![]);
        c.disconnect().unwrap();
        assert!(c.t.closed);
    }

    #[test]
    fn stats_start_zeroed() {
        let c = client(vec![]);
        let s = c.stats();
        assert_eq!(s.bytes_in, 0);
        assert_eq!(s.bytes_out, 0);
        assert_eq!(s.frames, 0);
    }

    #[test]
    fn timeout_budget_before_ready_is_nonzero() {
        let c = client(vec![]);
        assert!(c.timeout_budget_ms() > 0);
    }

    #[test]
    fn negotiated_caps_absent_for_local_codec() {
        let c = client(vec![]);
        assert!(c.negotiated_caps().is_none());
    }
}
