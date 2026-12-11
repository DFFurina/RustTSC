//! 帧与通道数据的出口。
//!
//! 图形层/UI 实现这个 trait，客户端把原始更新推给它。
//! 所有方法是同步的：热点路径上不分配。

use rusttsc_common::frame::Frame;

/// 更新出口。
pub trait FrameSink {
    /// 收到一条 FastPath 更新。
    ///
    /// `flags` 是 FastPath 头里的 action/flags，`data` 是负载（含各更新结构）。
    /// 默认实现什么都不做，方便只关心通道的实现。
    fn on_update(&mut self, flags: u8, data: &[u8]);

    /// 收到静态虚拟通道数据。默认忽略。
    fn on_channel(&mut self, _channel_id: u16, _data: &[u8]) {}

    /// 服务端要求做本地时间测量，返回要回送的响应码；返回 0 表示不响应。
    fn on_autodetect(&mut self, _sequence: u32, _request_type: u32) -> u32 {
        0
    }

    /// 有可渲染的帧就绪。默认实现不接收帧。
    fn on_frame(&mut self, _frame: &Frame) {}
}

/// 什么都不做的 sink，用于压测与只统计指标的场合。
#[derive(Debug, Default, Clone, Copy)]
pub struct NullSink;

impl FrameSink for NullSink {
    fn on_update(&mut self, _flags: u8, _data: &[u8]) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_sink_accepts_everything() {
        let mut s = NullSink;
        s.on_update(0x00, b"abc");
        s.on_channel(1004, b"x");
        assert_eq!(s.on_autodetect(1, 1), 0);
    }
}
