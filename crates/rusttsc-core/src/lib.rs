//! RDP 会话状态机：连接序列、能力协商、PDU 分发、通道调度。
//!
//! 分层：`wire`（PDU 编解码，可替换）→ `caps`（能力集）→ `state`（纯状态机）
//! → `handshake`（把状态机接到发送队列）→ `channel`/`bandwidth`（会话期服务）。
//!
//! 状态机不含 IO：调用方把收到的字节喂给 `Session::on_bytes`，
//! 取回待发送的字节与事件。

pub mod bandwidth;
pub mod caps;
pub mod channel;
pub mod error;
pub mod handshake;
pub mod input;
pub mod state;
pub mod wire;
pub mod wire_types;

pub use bandwidth::{BandwidthProbe, ExperienceTier, NetMeasurement, TierPolicy};
pub use caps::{build_client_caps, parse_server_caps, CapSets, SessionParams};
pub use channel::{ChannelId, ChannelKind, ChannelRouter, DynChannelState};
pub use error::{CoreError, CoreResult};
pub use handshake::{ConnectPlan, Handshake};
pub use input::{InputBatch, InputEvent, MouseFlags};
pub use state::{Session, SessionAction, SessionEvent, Stage};
pub use wire::{CliPdu, LocalCodec, NegPdu, PduCodec, SrvPdu};
pub use wire_types::{ChannelDef, SecurityProtocol, SessionCfg};

#[cfg(test)]
mod tests {
    #[test]
    fn smoke() {}
}
