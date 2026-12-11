//! 连接指标。
//!
//! GUI 性能 HUD 与自适应码率都从这里读。全部是原子计数，读侧无锁；
//! 解码耗时由上层（rusttsc-graphics / gui）回调 [`NetMetrics::on_decode_us`] 上报。

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// 指标快照（给 HUD 用的一帧读数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MetricsSnap {
    /// 上行字节数。
    pub tx_bytes: u64,
    /// 下行字节数。
    pub rx_bytes: u64,
    /// 上行 PDU 数。
    pub tx_pdus: u64,
    /// 下行 PDU 数。
    pub rx_pdus: u64,
    /// 因背压丢弃的帧数。
    pub dropped_frames: u64,
    /// 平均解码耗时（微秒）。
    pub avg_decode_us: u64,
    /// 平均 RTT（微秒，EWMA）。
    pub avg_rtt_us: u64,
    /// 被计入解码平均值的帧数。
    pub decoded_frames: u64,
}

/// 连接指标计数器。克隆是共享同一份计数。
#[derive(Debug, Clone, Default)]
pub struct NetMetrics {
    inner: Arc<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    tx_bytes: AtomicU64,
    rx_bytes: AtomicU64,
    tx_pdus: AtomicU64,
    rx_pdus: AtomicU64,
    dropped_frames: AtomicU64,
    decode_us_sum: AtomicU64,
    decoded_frames: AtomicU64,
    /// RTT 指数滑动平均，单位微秒。
    rtt_ewma_us: AtomicU64,
    /// 已采样 RTT 次数，0 表示还没有读数。
    rtt_samples: AtomicU32,
}

impl NetMetrics {
    /// 新建一组计数器。
    pub fn new() -> Self {
        Self::default()
    }

    /// 计一次上行。
    pub fn on_tx(&self, bytes: usize) {
        self.inner
            .tx_bytes
            .fetch_add(bytes as u64, Ordering::Relaxed);
        self.inner.tx_pdus.fetch_add(1, Ordering::Relaxed);
    }

    /// 计一次下行。
    pub fn on_rx(&self, bytes: usize) {
        self.inner
            .rx_bytes
            .fetch_add(bytes as u64, Ordering::Relaxed);
        self.inner.rx_pdus.fetch_add(1, Ordering::Relaxed);
    }

    /// 计一次丢帧（背压或解码跟不上）。
    pub fn on_drop(&self) {
        self.inner.dropped_frames.fetch_add(1, Ordering::Relaxed);
    }

    /// 上报一帧的解码耗时。
    pub fn on_decode_us(&self, us: u64) {
        self.inner.decode_us_sum.fetch_add(us, Ordering::Relaxed);
        self.inner.decoded_frames.fetch_add(1, Ordering::Relaxed);
    }

    /// 上报一次 RTT 采样，EWMA 系数 1/8（与 TCP 同量级）。
    pub fn on_rtt_us(&self, us: u64) {
        let first = self.inner.rtt_samples.fetch_add(1, Ordering::Relaxed) == 0;
        if first {
            self.inner.rtt_ewma_us.store(us, Ordering::Relaxed);
            return;
        }
        let prev = self.inner.rtt_ewma_us.load(Ordering::Relaxed);
        let next = prev - prev / 8 + us / 8;
        self.inner.rtt_ewma_us.store(next, Ordering::Relaxed);
    }

    /// 平均 RTT。无采样返回 `None`。
    pub fn avg_rtt(&self) -> Option<Duration> {
        if self.inner.rtt_samples.load(Ordering::Relaxed) == 0 {
            return None;
        }
        Some(Duration::from_micros(
            self.inner.rtt_ewma_us.load(Ordering::Relaxed),
        ))
    }

    /// 平均解码耗时。无样本返回 `None`。
    pub fn avg_decode(&self) -> Option<Duration> {
        let frames = self.inner.decoded_frames.load(Ordering::Relaxed);
        if frames == 0 {
            return None;
        }
        Some(Duration::from_micros(
            self.inner.decode_us_sum.load(Ordering::Relaxed) / frames,
        ))
    }

    /// 快照。
    pub fn snap(&self) -> MetricsSnap {
        let frames = self.inner.decoded_frames.load(Ordering::Relaxed);
        let decode_sum = self.inner.decode_us_sum.load(Ordering::Relaxed);
        MetricsSnap {
            tx_bytes: self.inner.tx_bytes.load(Ordering::Relaxed),
            rx_bytes: self.inner.rx_bytes.load(Ordering::Relaxed),
            tx_pdus: self.inner.tx_pdus.load(Ordering::Relaxed),
            rx_pdus: self.inner.rx_pdus.load(Ordering::Relaxed),
            dropped_frames: self.inner.dropped_frames.load(Ordering::Relaxed),
            avg_decode_us: if frames == 0 { 0 } else { decode_sum / frames },
            avg_rtt_us: self.inner.rtt_ewma_us.load(Ordering::Relaxed),
            decoded_frames: frames,
        }
    }

    /// 清零，用于重连后重新计量。
    pub fn reset(&self) {
        self.inner.tx_bytes.store(0, Ordering::Relaxed);
        self.inner.rx_bytes.store(0, Ordering::Relaxed);
        self.inner.tx_pdus.store(0, Ordering::Relaxed);
        self.inner.rx_pdus.store(0, Ordering::Relaxed);
        self.inner.dropped_frames.store(0, Ordering::Relaxed);
        self.inner.decode_us_sum.store(0, Ordering::Relaxed);
        self.inner.decoded_frames.store(0, Ordering::Relaxed);
        self.inner.rtt_ewma_us.store(0, Ordering::Relaxed);
        self.inner.rtt_samples.store(0, Ordering::Relaxed);
    }
}

impl MetricsSnap {
    /// 上行 + 下行总字节，给 HUD 直接显示。
    pub fn total_bytes(&self) -> u64 {
        self.tx_bytes + self.rx_bytes
    }

    /// 一行文本读数，日志正文用英文。
    pub fn one_line(&self) -> String {
        format!(
            "tx={}B rx={}B pdu_tx={} pdu_rx={} drop={} rtt={}us decode={}us",
            self.tx_bytes,
            self.rx_bytes,
            self.tx_pdus,
            self.rx_pdus,
            self.dropped_frames,
            self.avg_rtt_us,
            self.avg_decode_us
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_accumulate() {
        let m = NetMetrics::new();
        m.on_tx(100);
        m.on_tx(50);
        m.on_rx(2048);
        m.on_drop();
        let s = m.snap();
        assert_eq!(s.tx_bytes, 150);
        assert_eq!(s.tx_pdus, 2);
        assert_eq!(s.rx_bytes, 2048);
        assert_eq!(s.rx_pdus, 1);
        assert_eq!(s.dropped_frames, 1);
        assert_eq!(s.total_bytes(), 2198);
    }

    #[test]
    fn decode_average_uses_all_samples() {
        let m = NetMetrics::new();
        assert_eq!(m.avg_decode(), None);
        m.on_decode_us(1000);
        m.on_decode_us(3000);
        assert_eq!(m.avg_decode(), Some(Duration::from_micros(2000)));
        assert_eq!(m.snap().avg_decode_us, 2000);
        assert_eq!(m.snap().decoded_frames, 2);
    }

    #[test]
    fn rtt_ewma_moves_toward_last_sample() {
        let m = NetMetrics::new();
        assert_eq!(m.avg_rtt(), None);
        m.on_rtt_us(100_000);
        assert_eq!(m.avg_rtt(), Some(Duration::from_micros(100_000)));
        m.on_rtt_us(20_000);
        let v = m.avg_rtt().unwrap().as_micros();
        assert!(v < 100_000 && v > 20_000, "ewma out of range: {v}");
    }

    #[test]
    fn clone_shares_counters_and_reset_clears() {
        let m = NetMetrics::new();
        let other = m.clone();
        other.on_rx(8);
        assert_eq!(m.snap().rx_bytes, 8);
        m.reset();
        assert_eq!(m.snap(), MetricsSnap::default());
    }

    #[test]
    fn one_line_reports_every_field() {
        let m = NetMetrics::new();
        m.on_tx(1);
        let line = m.snap().one_line();
        assert!(line.starts_with("tx=1B "));
        assert!(line.contains("drop=0"));
    }
}
