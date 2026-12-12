//! 编码策略与缓冲池：全 CPU 路径。
//!
//! 编码器本身由 ironrdp-server 按客户端能力协商结果挑选（RemoteFX → NSCodec → 位图 RLE），
//! 这里负责三件事：
//! 1. 档位换算：把 rusttsc-core 的经验档位换成帧率上限、脏区合并窗口、单次更新上限；
//! 2. 缓冲复用：采集帧、缩放目标帧用池子，稳态不分配；
//! 3. 统计与降级：按实际发送字节数决定要不要降档（省流优先）。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use bytes::BytesMut;
use rusttsc_common::{Frame, FramePool, PixelFmt, Size};
use rusttsc_core::{ExperienceTier, NetMeasurement, TierPolicy};

use crate::config::CodecCfg;

/// 一次会话使用的编码参数。
#[derive(Debug, Clone, Copy)]
pub struct EncoderProfile {
    /// 经验档位。
    pub tier: ExperienceTier,
    /// 档位对应的开关集合。
    pub policy: TierPolicy,
    /// 帧率上限。
    pub max_fps: u16,
    /// 脏区合并窗口。
    pub dirty_merge_ms: u64,
    /// 单次更新载荷上限（字节）。
    pub max_update_bytes: usize,
}

impl EncoderProfile {
    /// 帧间隔。
    pub fn frame_interval(&self) -> Duration {
        Duration::from_millis(1000 / u64::from(self.max_fps.max(1)))
    }

    /// 两次发帧之间的最小间隔：脏区合并窗口与帧率上限取更慢的那个。
    ///
    /// 用在哪：`Pump` 的 `min_gap`。只用合并窗口的话 `codec.max_fps` 不生效
    /// （见 GAPS.md 第 16 条）。
    pub fn send_gap(&self) -> Duration {
        self.frame_interval()
            .max(Duration::from_millis(self.dirty_merge_ms.max(1)))
    }
}

/// 由配置与网络测量结果算出编码参数。
pub fn profile(cfg: &CodecCfg, net: &NetMeasurement) -> EncoderProfile {
    let tier = parse_tier(&cfg.tier);
    let (tier, mut policy) = match tier {
        ExperienceTier::Auto => rusttsc_core::TierPolicy::auto_for(net),
        fixed => (fixed, TierPolicy::for_tier(fixed)),
    };
    // 服务端只借档位的这三项：帧率、脏区合并、压缩。桌面体验开关属于客户端。
    let max_fps = if cfg.max_fps == 0 {
        policy.target_fps
    } else {
        cfg.max_fps.min(policy.target_fps)
    };
    let merge = if policy.dirty_merge_ms == 0 {
        20
    } else {
        u64::from(policy.dirty_merge_ms)
    };
    policy.compression = true;
    EncoderProfile {
        tier,
        policy,
        max_fps: max_fps.max(1),
        dirty_merge_ms: merge,
        max_update_bytes: (cfg.max_update_kb as usize).max(16) * 1024,
    }
}

/// 解析档位字符串。
pub fn parse_tier(s: &str) -> ExperienceTier {
    match s.trim().to_ascii_lowercase().as_str() {
        "modem" | "1" => ExperienceTier::Modem,
        "low" | "lowspeed" | "2" => ExperienceTier::LowSpeed,
        "satellite" | "3" => ExperienceTier::Satellite,
        "high-latency" | "broadbandhighlatency" | "4" => ExperienceTier::BroadbandHighLatency,
        "broadband" | "5" => ExperienceTier::Broadband,
        "wan" | "6" => ExperienceTier::Wan,
        "lan" | "7" => ExperienceTier::Lan,
        _ => ExperienceTier::Auto,
    }
}

/// 会话编码统计。
#[derive(Debug, Default)]
pub struct CodecStats {
    /// 发出的帧数。
    pub frames: AtomicU64,
    /// 发出的字节数。
    pub bytes: AtomicU64,
    /// 单个更新块数（大于帧数说明发生了分片）。
    pub blocks: AtomicU64,
    /// 脏区矩形总数。
    pub rects: AtomicU64,
    /// 编码+发送累计耗时（微秒）。
    pub send_us: AtomicU64,
    /// 因带宽降级被合并/丢弃的帧数。
    pub merged: AtomicU64,
}

/// 统计快照。
#[derive(Debug, Clone, Copy, Default)]
pub struct CodecSnap {
    /// 帧数。
    pub frames: u64,
    /// 字节数。
    pub bytes: u64,
    /// 块数。
    pub blocks: u64,
    /// 脏区数。
    pub rects: u64,
    /// 发送耗时。
    pub send_us: u64,
    /// 合并帧数。
    pub merged: u64,
}

impl CodecStats {
    /// 记一帧。
    pub fn on_frame(&self, bytes: u64, blocks: u64, rects: u64, send_us: u64) {
        self.frames.fetch_add(1, Ordering::Relaxed);
        self.bytes.fetch_add(bytes, Ordering::Relaxed);
        self.blocks.fetch_add(blocks, Ordering::Relaxed);
        self.rects.fetch_add(rects, Ordering::Relaxed);
        self.send_us.fetch_add(send_us, Ordering::Relaxed);
    }

    /// 记一次合并。
    pub fn on_merge(&self) {
        self.merged.fetch_add(1, Ordering::Relaxed);
    }

    /// 快照。
    pub fn snap(&self) -> CodecSnap {
        CodecSnap {
            frames: self.frames.load(Ordering::Relaxed),
            bytes: self.bytes.load(Ordering::Relaxed),
            blocks: self.blocks.load(Ordering::Relaxed),
            rects: self.rects.load(Ordering::Relaxed),
            send_us: self.send_us.load(Ordering::Relaxed),
            merged: self.merged.load(Ordering::Relaxed),
        }
    }

    /// 平均每帧字节数。
    pub fn avg_frame_bytes(&self) -> u64 {
        let s = self.snap();
        s.bytes.checked_div(s.frames).unwrap_or(0)
    }
}

/// 字节缓冲池：按固定容量复用，池满则丢弃。
pub struct BytePool {
    cap: usize,
    free: Mutex<Vec<BytesMut>>,
    reused: AtomicU64,
    allocated: AtomicU64,
}

impl BytePool {
    /// 建池，cap 为缓存的缓冲块数。
    pub fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            free: Mutex::new(Vec::new()),
            reused: AtomicU64::new(0),
            allocated: AtomicU64::new(0),
        }
    }

    /// 取一块至少 `len` 字节的缓冲。
    pub fn take(&self, len: usize) -> BytesMut {
        if let Ok(mut g) = self.free.lock() {
            if let Some(idx) = g.iter().position(|b| b.capacity() >= len) {
                let mut b = g.swap_remove(idx);
                b.resize(len, 0);
                b.truncate(len);
                self.reused.fetch_add(1, Ordering::Relaxed);
                return b;
            }
        }
        self.allocated.fetch_add(1, Ordering::Relaxed);
        BytesMut::zeroed(len)
    }

    /// 归还一块缓冲。
    pub fn give(&self, buf: BytesMut) {
        if let Ok(mut g) = self.free.lock() {
            if g.len() < self.cap {
                g.push(buf);
            }
        }
    }

    /// (复用次数, 新分配次数)。
    pub fn stats(&self) -> (u64, u64) {
        (
            self.reused.load(Ordering::Relaxed),
            self.allocated.load(Ordering::Relaxed),
        )
    }
}

/// 会话帧资源：源尺寸帧池 + 缩放目标池 + 字节池。
pub struct FrameSet {
    src: FramePool,
    dst: FramePool,
    bytes: BytePool,
}

impl FrameSet {
    /// 按源尺寸与目标尺寸建池。
    pub fn new(src: Size, dst: Size) -> Self {
        Self {
            src: FramePool::new(src.w, src.h, PixelFmt::Bgra8888, 2),
            dst: FramePool::new(dst.w, dst.h, PixelFmt::Bgra8888, 2),
            bytes: BytePool::new(4),
        }
    }

    /// 源帧（采集目标）。
    pub fn take_src(&self) -> rusttsc_common::Result<Frame> {
        self.src.take()
    }

    /// 目标帧（缩放输出）。
    pub fn take_dst(&self) -> rusttsc_common::Result<Frame> {
        self.dst.take()
    }

    /// 归还源帧。
    pub fn give_src(&self, f: Frame) {
        self.src.give(f.data);
    }

    /// 归还目标帧。
    pub fn give_dst(&self, f: Frame) {
        self.dst.give(f.data);
    }

    /// 字节池。
    pub fn bytes(&self) -> &BytePool {
        &self.bytes
    }

    /// 源池与目标池的 (复用, 新分配) 次数。
    pub fn pool_stats(&self) -> ((u64, u64), (u64, u64)) {
        let (r1, a1, _) = self.src.stats().snap();
        let (r2, a2, _) = self.dst.stats().snap();
        ((r1, a1), (r2, a2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tier_parsing() {
        assert_eq!(parse_tier("auto"), ExperienceTier::Auto);
        assert_eq!(parse_tier("LAN"), ExperienceTier::Lan);
        assert_eq!(parse_tier("7"), ExperienceTier::Lan);
        assert_eq!(parse_tier("nonsense"), ExperienceTier::Auto);
    }

    #[test]
    fn profile_clamps_fps_to_tier() {
        let mut cfg = CodecCfg::default();
        cfg.tier = "modem".into();
        let p = profile(&cfg, &NetMeasurement::default());
        assert_eq!(p.tier, ExperienceTier::Modem);
        assert_eq!(p.max_fps, 8);
        cfg.max_fps = 4;
        let p = profile(&cfg, &NetMeasurement::default());
        assert_eq!(p.max_fps, 4);
    }

    #[test]
    fn byte_pool_reuses() {
        let pool = BytePool::new(2);
        let a = pool.take(1024);
        pool.give(a);
        let b = pool.take(512);
        assert!(b.capacity() >= 512);
        let (reused, allocated) = pool.stats();
        assert_eq!(reused, 1);
        assert_eq!(allocated, 1);
        pool.give(b);
        let (reused, _) = pool.stats();
        assert_eq!(reused, 1);
    }

    #[test]
    fn frame_set_reuses_buffers() {
        let set = FrameSet::new(Size::new(64, 48), Size::new(32, 24));
        let a = set.take_src().expect("frame");
        set.give_src(a);
        let b = set.take_src().expect("frame");
        assert_eq!(b.w, 64);
        set.give_src(b);
        let (reused, _, _) = set.src.stats().snap();
        assert!(reused >= 1);
    }

    #[test]
    fn stats_accumulate() {
        let s = CodecStats::default();
        s.on_frame(100, 1, 2, 10);
        s.on_frame(300, 2, 1, 20);
        s.on_merge();
        let snap = s.snap();
        assert_eq!(snap.frames, 2);
        assert_eq!(snap.bytes, 400);
        assert_eq!(snap.merged, 1);
        assert_eq!(s.avg_frame_bytes(), 200);
    }
}
