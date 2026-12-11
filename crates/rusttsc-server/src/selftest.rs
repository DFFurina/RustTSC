//! 自检与实测：没有客户端也能量出采屏、脏区、缩放、注入与空闲占用。
//!
//! 每条命令打印 `name=value` 形式的结果行，便于贴进 DESIGN.md 当实测数据。

use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rusttsc_common::{Frame, PixelFmt, Size};
use tracing::{info, warn};

use crate::capture::{diff_blocks, merge_blocks, open, open_with, probe_gpu, scale_bgra, Captured};
use crate::config::{CaptureBackend, CaptureCfg, ScaleMode};
use crate::error::Result;

/// 自检命令。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    /// 探测 GPU 路径并打印回退结果。
    Gpu,
    /// 真实采屏计时。
    Capture,
    /// 合成 1080p 帧做缩放/脏区/拷贝计时。
    Pipeline,
    /// 输入注入往返验证。
    Input,
    /// 空闲采样进程 CPU 与内存。
    Idle,
    /// 全部跑一遍。
    All,
}

impl Cmd {
    /// 解析命令名。
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "gpu" => Some(Self::Gpu),
            "capture" => Some(Self::Capture),
            "pipeline" => Some(Self::Pipeline),
            "input" => Some(Self::Input),
            "idle" => Some(Self::Idle),
            "all" => Some(Self::All),
            _ => None,
        }
    }
}

/// 进程占用的采样结果。
#[derive(Debug, Clone, Copy, Default)]
pub struct ProcSample {
    /// CPU 时间（毫秒）。
    pub cpu_ms: u64,
    /// 工作集（字节）。
    pub ws: usize,
}

/// 采一次进程占用。
pub fn sample_process() -> ProcSample {
    #[cfg(windows)]
    {
        ProcSample {
            cpu_ms: crate::win::sys_win::cpu_time_ms(),
            ws: crate::win::sys_win::working_set(),
        }
    }
    #[cfg(not(windows))]
    {
        ProcSample { cpu_ms: 0, ws: 0 }
    }
}

/// 跑一条自检命令。
pub fn run(cmd: Cmd, frames: usize, secs: u64) -> Result<()> {
    match cmd {
        Cmd::Gpu => gpu(),
        Cmd::Capture => capture(frames),
        Cmd::Pipeline => pipeline(frames),
        Cmd::Input => input(),
        Cmd::Idle => idle(secs),
        Cmd::All => {
            gpu()?;
            capture(frames)?;
            pipeline(frames)?;
            input()?;
            idle(secs)
        }
    }
}

/// 探测 Desktop Duplication，并打印回退结果。
pub fn gpu() -> Result<()> {
    let cfg = CaptureCfg {
        backend: CaptureBackend::Auto,
        ..CaptureCfg::default()
    };
    let src = open(&cfg)?;
    println!(
        "gpu_probe={}",
        if src.backend() == "gdi" {
            "fallback"
        } else {
            "available"
        }
    );
    println!("capture_backend={}", src.backend());
    println!("screen={}x{}", src.size().w, src.size().h);
    match probe_gpu() {
        Ok(s) => println!("dxgi_source={}", s.backend()),
        Err(e) => println!("dxgi_source=unavailable ({e})"),
    }
    // 强制走一次回退分支：本机探测可能成功，但规定日志与回退行为必须可复现。
    let forced = open_with(&cfg, || {
        Err(crate::error::ServerError::Unsupported(
            "forced probe failure".into(),
        ))
    });
    match forced {
        Ok(s) => println!("forced_fallback_backend={}", s.backend()),
        Err(e) => println!("forced_fallback_error={e}"),
    }
    Ok(())
}

/// 真实采屏计时。
pub fn capture(frames: usize) -> Result<()> {
    let cfg = CaptureCfg::default();
    let mut src = open(&cfg)?;
    let size = src.size();
    let mut f = Frame::new(size.w, size.h, PixelFmt::Bgra8888)?;
    let mut total = Duration::ZERO;
    let mut min = Duration::from_secs(999);
    let mut max = Duration::ZERO;
    let mut changed = 0usize;
    let mut prev: Option<Vec<u8>> = None;
    let n = frames.max(1);
    for _ in 0..n {
        let t = Instant::now();
        let outcome = src.capture(&mut f)?;
        let dt = t.elapsed();
        total += dt;
        min = min.min(dt);
        max = max.max(dt);
        match outcome {
            Captured::Changed => changed += 1,
            Captured::Unchanged => {}
            Captured::Unknown => {
                let same = prev.as_ref().map(|p| p == &f.data[..]).unwrap_or(false);
                if !same {
                    changed += 1;
                }
                prev = Some(f.data.to_vec());
            }
        }
    }
    println!("capture_backend={}", src.backend());
    println!("capture_size={}x{}", size.w, size.h);
    println!("capture_frames={n}");
    println!(
        "capture_avg_ms={:.3}",
        total.as_secs_f64() * 1000.0 / n as f64
    );
    println!("capture_min_ms={:.3}", min.as_secs_f64() * 1000.0);
    println!("capture_max_ms={:.3}", max.as_secs_f64() * 1000.0);
    println!("capture_changed={changed}");
    Ok(())
}

/// 合成帧做流水线计时：缩放、整帧比较、脏区提取、脏区拷贝。
pub fn pipeline(iters: usize) -> Result<()> {
    let n = iters.max(1);
    let mut src = Frame::new(1920, 1080, PixelFmt::Bgra8888)?;
    fill_gradient(&mut src);
    let mut dst_same = Frame::new(1920, 1080, PixelFmt::Bgra8888)?;
    let mut dst_up = Frame::new(1920, 1080, PixelFmt::Bgra8888)?;
    let small = Frame::new(540, 1170, PixelFmt::Bgra8888)?;

    let t = Instant::now();
    for _ in 0..n {
        scale_bgra(&src, &mut dst_same, ScaleMode::Bilinear);
    }
    println!("pipe_scale_same_1080p_avg_ms={:.3}", ms_per(t.elapsed(), n));

    let t = Instant::now();
    for _ in 0..n {
        scale_bgra(&small, &mut dst_up, ScaleMode::Bilinear);
    }
    println!("pipe_scale_up_avg_ms={:.3}", ms_per(t.elapsed(), n));

    let t = Instant::now();
    for _ in 0..n {
        let same =
            std::hint::black_box(dst_same.data.as_ref()) == std::hint::black_box(src.data.as_ref());
        std::hint::black_box(same);
    }
    println!(
        "pipe_full_compare_1080p_avg_ms={:.3}",
        ms_per(t.elapsed(), n)
    );

    // 只改左上角 400x300，模拟真实的局部改动。
    for x in 0..400usize {
        for y in 0..300usize {
            let o = y * dst_same.stride + x * 4;
            dst_same.data[o] = dst_same.data[o].wrapping_add(1);
        }
    }
    let t = Instant::now();
    let mut rects = 0usize;
    for _ in 0..n {
        let blocks = diff_blocks(&src, &dst_same, 16);
        rects = merge_blocks(&blocks).len();
    }
    println!("pipe_dirty_diff_avg_ms={:.3}", ms_per(t.elapsed(), n));
    println!("pipe_dirty_rects={rects}");

    let t = Instant::now();
    for _ in 0..n {
        let blocks = diff_blocks(&src, &dst_same, 16);
        for r in merge_blocks(&blocks) {
            let x = r.x.max(0) as usize;
            let y = r.y.max(0) as usize;
            let w = r.w as usize;
            let h = r.h as usize;
            let mut buf = Vec::with_capacity(w * h * 4);
            for row in 0..h {
                let off = (y + row) * dst_same.stride + x * 4;
                buf.extend_from_slice(&dst_same.data[off..off + w * 4]);
            }
        }
    }
    println!("pipe_dirty_copy_avg_ms={:.3}", ms_per(t.elapsed(), n));

    // 整链 CPU 折算：抓屏 + 缩放 + 脏区 + 拷贝，按 CPU 时间算（wall 时间会被阻塞等待污染）。
    if let Ok(mut cap) = open(&CaptureCfg::default()) {
        let size = cap.size();
        let mut raw = Frame::new(size.w, size.h, PixelFmt::Bgra8888)?;
        let mut target = Frame::new(size.w, size.h, PixelFmt::Bgra8888)?;
        let mut prev = Frame::new(size.w, size.h, PixelFmt::Bgra8888)?;
        let chain = n.min(30);
        let c0 = sample_process().cpu_ms;
        let mut grabbed = 0usize;
        for _ in 0..chain {
            // 会话断开时桌面不可访问，这里只跳过整链测量，不影响其它项。
            if cap.capture(&mut raw).is_err() {
                eprintln!("skip chain: desktop not accessible");
                break;
            }
            grabbed += 1;
            scale_bgra(&raw, &mut target, ScaleMode::Nearest);
            let blocks = diff_blocks(&prev, &target, 16);
            for r in merge_blocks(&blocks) {
                let x = r.x.max(0) as usize;
                let y = r.y.max(0) as usize;
                let w = r.w as usize;
                let h = r.h as usize;
                let mut buf = Vec::with_capacity(w * h * 4);
                for row in 0..h {
                    let off = (y + row) * target.stride + x * 4;
                    buf.extend_from_slice(&target.data[off..off + w * 4]);
                }
                std::hint::black_box(&buf);
            }
            std::mem::swap(&mut prev, &mut target);
        }
        let cpu = sample_process().cpu_ms.saturating_sub(c0);
        println!("chain_frames={grabbed}");
        println!("chain_cpu_ms_total={cpu}");
        if grabbed > 0 {
            println!("chain_cpu_ms_per_frame={:.2}", cpu as f64 / grabbed as f64);
        }
    }

    let set = crate::codec::FrameSet::new(Size::new(1920, 1080), Size::new(1920, 1080));
    for _ in 0..n {
        let f = set.take_src()?;
        set.give_src(f);
    }
    println!("pipe_pool={:?}", set.pool_stats());
    Ok(())
}

/// 输入注入往返：把光标移到一个坐标再读回来。
pub fn input() -> Result<()> {
    #[cfg(windows)]
    {
        let before = crate::win::sys_win::cursor_pos();
        crate::input::inject_mouse(&ironrdp_server::MouseEvent::Move { x: 120, y: 120 })?;
        std::thread::sleep(Duration::from_millis(60));
        let after = crate::win::sys_win::cursor_pos();
        println!("input_before={before:?}");
        println!("input_after={after:?}");
        crate::win::input_win::send_keyboard(&ironrdp_server::KeyboardEvent::Pressed {
            code: 0x2a,
            extended: false,
        })?;
        crate::win::input_win::send_keyboard(&ironrdp_server::KeyboardEvent::Released {
            code: 0x2a,
            extended: false,
        })?;
        println!("input_keyboard=ok");
        Ok(())
    }
    #[cfg(not(windows))]
    {
        Err(crate::error::ServerError::Unsupported(
            "input selftest requires Windows".into(),
        ))
    }
}

/// 空闲采样：只开采集共享体不接会话，看进程占用是否接近 0。
pub fn idle(secs: u64) -> Result<()> {
    let cfg = CaptureCfg::default();
    let hub = crate::capture::Hub::open(&cfg, Arc::new(AtomicBool::new(false)))?;
    let before = sample_process();
    let t = Instant::now();
    {
        let _sub = hub.subscribe();
        std::thread::sleep(Duration::from_secs(secs.max(1)));
    }
    let after = sample_process();
    let wall = t.elapsed().as_millis() as u64;
    let cpu = after.cpu_ms.saturating_sub(before.cpu_ms);
    let snap = hub.stats().snap();
    hub.stop();
    println!("idle_secs={secs}");
    println!("idle_wall_ms={wall}");
    println!("idle_cpu_ms={cpu}");
    println!(
        "idle_cpu_pct_of_core={:.2}",
        cpu as f64 * 100.0 / wall.max(1) as f64
    );
    println!(
        "idle_working_set_mb={:.1}",
        after.ws as f64 / (1024.0 * 1024.0)
    );
    println!("idle_grabs={}", snap.grabs);
    println!("idle_unchanged={}", snap.unchanged);
    println!("idle_published={}", snap.published);
    println!("idle_grab_us_total={}", snap.grab_us);
    if snap.grabs > 0 {
        println!(
            "idle_grab_avg_ms={:.3}",
            snap.grab_us as f64 / snap.grabs as f64 / 1000.0
        );
    }
    info!(cpu_ms = cpu, wall_ms = wall, "idle sample done");
    if snap.published > 0 {
        warn!(
            published = snap.published,
            "screen changed during idle sample"
        );
    }
    Ok(())
}

fn ms_per(d: Duration, n: usize) -> f64 {
    d.as_secs_f64() * 1000.0 / n as f64
}

/// 灌一个渐变，避免全零帧被压成极端值。
fn fill_gradient(f: &mut Frame) {
    let (w, h) = (f.w as usize, f.h as usize);
    for y in 0..h {
        for x in 0..w {
            let o = y * f.stride + x * 4;
            f.data[o] = (x & 0xff) as u8;
            f.data[o + 1] = (y & 0xff) as u8;
            f.data[o + 2] = ((x + y) & 0xff) as u8;
            f.data[o + 3] = 0xff;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmd_parsing() {
        assert_eq!(Cmd::parse("gpu"), Some(Cmd::Gpu));
        assert_eq!(Cmd::parse("pipeline"), Some(Cmd::Pipeline));
        assert_eq!(Cmd::parse("nope"), None);
    }

    #[test]
    fn pipeline_runs_on_any_platform() {
        pipeline(1).expect("pipeline");
    }
}
