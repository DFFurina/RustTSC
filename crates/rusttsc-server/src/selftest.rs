//! 自检与实测：没有客户端也能量出采屏、脏区、缩放、注入与空闲占用。
//!
//! 每条命令打印 `name=value` 形式的结果行，便于贴进 DESIGN.md 当实测数据。

use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use core::num::{NonZeroU16, NonZeroUsize};
use ironrdp::graphics::color_conversion::to_64x64_ycbcr_tile;
use ironrdp::graphics::{dwt, quantization, rlgr, subband_reconstruction};
use ironrdp::pdu::codecs::rfx::{EntropyAlgorithm, Quant};
use ironrdp_server::{BitmapUpdate, PixelFormat};
use rusttsc_common::{Frame, PixelFmt, Size};
use tracing::{info, warn};

use crate::capture::{
    diff_blocks, grab, merge_blocks, open, open_with, probe_gpu, scale_bgra, Captured,
    CompositeSwitch,
};
use crate::config::{CaptureBackend, CaptureCfg, ScaleMode};
use crate::error::{Result, ServerError};

/// 自检命令。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    /// 探测 GPU 路径并打印回退结果。
    Gpu,
    /// 枚举 adapter/output 并逐组合试 DuplicateOutput，打印每个组合的错误码。
    Dxgi,
    /// 真实采屏计时。
    Capture,
    /// 合成 1080p 帧做缩放/脏区/拷贝计时。
    Pipeline,
    /// RemoteFX 编码分项计时（复刻 ironrdp-server 的编码路径）。
    Encode,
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
            "dxgi" => Some(Self::Dxgi),
            "capture" => Some(Self::Capture),
            "pipeline" => Some(Self::Pipeline),
            "encode" => Some(Self::Encode),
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
///
/// `window` 非空时所有采屏项都改成按标题采那个窗口（走 PrintWindow）。本机桌面的
/// BitBlt 时好时坏，窗口模式是唯一每次都成功的采集路径，所以采屏相关的数字优先这样取。
pub fn run(cmd: Cmd, frames: usize, secs: u64, window: Option<&str>) -> Result<()> {
    match cmd {
        Cmd::Gpu => gpu(),
        Cmd::Dxgi => dxgi(),
        Cmd::Capture => capture(frames, window),
        Cmd::Pipeline => pipeline(frames, window),
        Cmd::Encode => encode(frames, window),
        Cmd::Input => input(),
        Cmd::Idle => idle(secs, window),
        Cmd::All => {
            gpu()?;
            dxgi()?;
            capture(frames, window)?;
            pipeline(frames, window)?;
            encode(frames, window)?;
            input()?;
            idle(secs, window)
        }
    }
}

/// 自检用的采集配置：指定标题就用窗口模式，否则整个桌面。
fn selftest_capture_cfg(window: Option<&str>) -> CaptureCfg {
    CaptureCfg {
        window_title: window.map(str::to_owned),
        ..CaptureCfg::default()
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

/// 枚举 adapter/output 并逐组合试 Desktop Duplication，打印每个组合的错误码。
///
/// 用于判定 DuplicateOutput 失败到底是调用方式还是环境：输出里能看到本机有几个
/// adapter/output、各自是什么、以及每个组合上 DuplicateOutput 的具体 HRESULT。
pub fn dxgi() -> Result<()> {
    #[cfg(windows)]
    {
        let p = crate::win::capture_win::dxgi_probe();
        println!("dxgi_adapters_outputs={}", p.env.len());
        for line in &p.env {
            println!("dxgi_env={line}");
        }
        println!("dxgi_combinations={}", p.attempts.len());
        for line in &p.attempts {
            println!("dxgi_attempt={line}");
        }
        match p.outcome {
            Ok(src) => {
                println!("dxgi_result=available");
                println!("dxgi_backend={}", src.backend());
                println!("dxgi_size={}x{}", src.size().w, src.size().h);
            }
            Err(e) => {
                println!("dxgi_result=unavailable");
                println!("dxgi_error={e}");
            }
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        Err(ServerError::Unsupported("dxgi probe requires Windows".into()))
    }
}

/// 真实采屏计时。
///
/// 与采集线程走同一条兜底策略：配置路径连续失败到阈值就换成合成式全桌面采集，所以这条
/// 命令在「屏幕 DC 抓不到画面」的机器上也应当成功，并报出 `capture_backend=gdi-composite`。
pub fn capture(frames: usize, window: Option<&str>) -> Result<()> {
    let cfg = selftest_capture_cfg(window);
    let mut src = open(&cfg)?;
    let initial = src.backend();
    let size = src.size();
    let mut f = Frame::new(size.w, size.h, PixelFmt::Bgra8888)?;
    let mut sw = CompositeSwitch::new();
    let mut total = Duration::ZERO;
    let mut min = Duration::from_secs(999);
    let mut max = Duration::ZERO;
    let mut changed = 0usize;
    let mut ok = 0usize;
    let mut fails = 0usize;
    let mut last_err = String::new();
    let mut prev: Option<Vec<u8>> = None;
    let n = frames.max(1);
    let mut series: Vec<String> = Vec::with_capacity(n);
    for _ in 0..n {
        let t = Instant::now();
        let g = grab(&mut src, &cfg, &mut sw, &mut f);
        let dt = t.elapsed();
        series.push(format!("{:.1}", dt.as_secs_f64() * 1000.0));
        match g.outcome {
            Ok(outcome) => {
                ok += 1;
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
            Err(e) => {
                fails += 1;
                last_err = e.to_string();
                if fails == 1 || fails % 5 == 0 {
                    warn!(error = %e, "capture attempt failed");
                }
            }
        }
    }
    println!("capture_backend={}", src.backend());
    if src.backend() != initial {
        println!("capture_backend_initial={initial}");
        println!("capture_switched={}", u8::from(sw.switched()));
    }
    println!("capture_size={}x{}", size.w, size.h);
    if src.size() != size {
        println!("capture_backend_size={}x{}", src.size().w, src.size().h);
    }
    println!("capture_frames={n}");
    println!("capture_ok={ok}");
    println!("capture_failures={fails}");
    if ok > 0 {
        println!(
            "capture_avg_ms={:.3}",
            total.as_secs_f64() * 1000.0 / ok as f64
        );
        println!("capture_min_ms={:.3}", min.as_secs_f64() * 1000.0);
        println!("capture_max_ms={:.3}", max.as_secs_f64() * 1000.0);
    }
    println!("capture_series_ms={}", series.join(","));
    println!("capture_changed={changed}");
    if ok == 0 {
        return Err(ServerError::Capture(format!(
            "no frame captured in {n} attempt(s): {last_err}"
        )));
    }
    Ok(())
}

/// 合成帧做流水线计时：缩放、整帧比较、脏区提取、脏区拷贝。
pub fn pipeline(iters: usize, window: Option<&str>) -> Result<()> {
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

    // 拷贝单独计时：矩形先算一次，计时里只做拼更新载荷这一件事。
    // （旧版把 diff+merge 又算进这一项，导致 diff 与 copy 两项互相包含，见 GAPS.md 第 18 条。）
    let dirty = merge_blocks(&diff_blocks(&src, &dst_same, 16));
    let t = Instant::now();
    for _ in 0..n {
        for r in &dirty {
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
    // 抓屏同样走兜底策略，否则「屏幕 DC 抓不到画面」的机器上这一整段会直接跳过。
    let chain_cfg = selftest_capture_cfg(window);
    if let Ok(mut cap) = open(&chain_cfg) {
        let size = cap.size();
        let mut raw = Frame::new(size.w, size.h, PixelFmt::Bgra8888)?;
        let mut target = Frame::new(size.w, size.h, PixelFmt::Bgra8888)?;
        let mut prev = Frame::new(size.w, size.h, PixelFmt::Bgra8888)?;
        let mut sw = CompositeSwitch::new();
        let chain = n.min(30);
        let c0 = sample_process().cpu_ms;
        let mut grabbed = 0usize;
        for _ in 0..chain {
            // 采集彻底不可用时只跳过整链测量，不影响其它项。
            if grab(&mut cap, &chain_cfg, &mut sw, &mut raw).outcome.is_err() {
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

/// 编码自检：把每帧编码成本拆开。
///
/// ironrdp-server 0.13 的 RemoteFX 编码器（`src/encoder/rfx.rs`）把矩形切成 64x64 分块，每块一次
/// YCbCr 转换加三次分量编码（DWT + 量化 + 子带重建 + RLGR 熵编码），`WARN Encoding bitmap took
/// N ms!` 计的就是这条路径的墙钟。这里用同一批 ironrdp-graphics 0.9 的函数复刻它并分项打印：
/// 串行分块（rayon 关闭时的路径，也是那条 WARN 的来源）、同一批分块按 N 线程切分的墙钟、
/// 以及原始位图（无编码器）路径的对照。内容是合成帧（渐变 + 移动方块，另加噪声最坏情况）。
pub fn encode(iters: usize, window: Option<&str>) -> Result<()> {
    let n = iters.clamp(1, 64);
    // 640x1138 是 GAPS 第 1 条里窗口模式的实测尺寸；1920x1080 是同一条的折算基准。
    encode_one(640, 1138, n, false)?;
    encode_one(1920, 1080, n, false)?;
    encode_one(640, 1138, n, true)?;
    encode_live(n, window)?;
    Ok(())
}

/// RFX 分块边长（像素）。
const RFX_SIDE: usize = 64;
/// 一个分量的系数量（64x64）。
const RFX_COEF: usize = RFX_SIDE * RFX_SIDE;
/// 一块 Y/Cb/Cr 三份输出缓冲的字节数。
const RFX_TILE_BYTES: usize = RFX_COEF * 3;

/// 编码自检内部的返回类型：错误只有一行文本，不引入新的错误类型。
type EncResult<T> = std::result::Result<T, String>;

/// 分项计时累加器（微秒）。
///
/// `rfx_encode_component` 内部就是 DWT → 量化 → 子带重建 → RLGR 熵编码四步
/// （ironrdp-graphics 0.9 的 `lib.rs`），四个函数都是公开的，所以这里按同样的顺序
/// 各调一次，把黑盒拆开计时。
#[derive(Debug, Default, Clone, Copy)]
struct EncAcc {
    /// YCbCr 转换。
    yuv_us: u64,
    /// 小波变换。
    dwt_us: u64,
    /// 标量量化。
    quant_us: u64,
    /// 子带重建。
    sub_us: u64,
    /// RLGR 熵编码。
    rlgr_us: u64,
}

impl EncAcc {
    /// 四个编码阶段合计。
    fn codec_us(&self) -> u64 {
        self.dwt_us + self.quant_us + self.sub_us + self.rlgr_us
    }
}

/// 一次编码的分项结果（微秒 / 字节）。
#[derive(Debug, Default, Clone, Copy)]
struct EncRun {
    /// 整段墙钟。
    wall_us: u64,
    /// 输出缓冲分配（对应 RemoteFxHandler::handle 里的整块 `Vec`）。
    alloc_us: u64,
    /// 分块缓冲分配（对应 RfxEncoder 的 alloc_data）。
    tile_alloc_us: u64,
    /// YCbCr 转换。
    yuv_us: u64,
    /// 三分量编码合计。
    codec_us: u64,
    /// 小波变换。
    dwt_us: u64,
    /// 标量量化。
    quant_us: u64,
    /// 子带重建。
    sub_us: u64,
    /// RLGR 熵编码。
    rlgr_us: u64,
    /// 编码输出字节数。
    bytes: usize,
}

impl EncRun {
    /// 从墙钟与累加器收尾。
    fn finish(all: Instant, alloc_us: u64, tile_alloc_us: u64, acc: EncAcc, bytes: usize) -> Self {
        Self {
            wall_us: all.elapsed().as_micros() as u64,
            alloc_us,
            tile_alloc_us,
            yuv_us: acc.yuv_us,
            codec_us: acc.codec_us(),
            dwt_us: acc.dwt_us,
            quant_us: acc.quant_us,
            sub_us: acc.sub_us,
            rlgr_us: acc.rlgr_us,
            bytes,
        }
    }
}

/// 一个尺寸的一次完整对比。
fn encode_one(w: u16, h: u16, n: usize, noise: bool) -> Result<()> {
    let algo = EntropyAlgorithm::Rlgr3; // 客户端（ironrdp-connector 0.10）广告的熵算法
    let tiles = tiles_of(w, h);
    let mut runs = Vec::with_capacity(n);
    for i in 0..n {
        let bmp = bitmap_of(w, h, content(w, h, i as u32, noise))?;
        runs.push(rfx_seq(&bmp, algo).map_err(ServerError::Proto)?);
    }
    // 首次调用是冷的（新分配 + 缺页），稳态取第二次之后。
    let skip = usize::from(runs.len() > 1);
    let steady = &runs[skip..];
    let avg = |pick: fn(&EncRun) -> u64| -> f64 { avg_us(steady, pick) };
    let last = runs.last().copied().unwrap_or_default();
    println!("enc_size={w}x{h}");
    println!("enc_content={}", if noise { "noise" } else { "desktop" });
    println!("enc_tiles={tiles}");
    println!("enc_iters={n}");
    println!("enc_seq_first_ms={:.3}", ms_of(runs[0].wall_us));
    println!("enc_seq_avg_ms={:.3}", avg(|r| r.wall_us));
    println!("enc_seq_yuv_ms={:.3}", avg(|r| r.yuv_us));
    println!("enc_seq_codec_ms={:.3}", avg(|r| r.codec_us));
    println!("enc_seq_dwt_ms={:.3}", avg(|r| r.dwt_us));
    println!("enc_seq_quant_ms={:.3}", avg(|r| r.quant_us));
    println!("enc_seq_subband_ms={:.3}", avg(|r| r.sub_us));
    println!("enc_seq_rlgr_ms={:.3}", avg(|r| r.rlgr_us));
    println!(
        "enc_seq_alloc_ms={:.3}",
        avg(|r| r.alloc_us + r.tile_alloc_us)
    );
    println!(
        "enc_seq_us_per_tile={:.1}",
        avg(|r| r.wall_us) * 1000.0 / tiles.max(1) as f64
    );
    println!("enc_seq_bytes={}", last.bytes);
    for threads in [2usize, 4, 8] {
        let bmp = bitmap_of(w, h, content(w, h, 0, noise))?;
        let r = rfx_par(&bmp, algo, threads).map_err(ServerError::Proto)?;
        println!("enc_par{threads}_ms={:.3}", ms_of(r.wall_us));
    }
    let bmp = bitmap_of(w, h, content(w, h, 0, noise))?;
    let (raw_us, raw_bytes) = raw_run(&bmp);
    println!("enc_raw_ms={:.3}", ms_of(raw_us));
    println!("enc_raw_bytes={raw_bytes}");
    Ok(())
}

/// 分块网格总数。
fn tiles_of(w: u16, h: u16) -> usize {
    usize::from(w).div_ceil(RFX_SIDE) * usize::from(h).div_ceil(RFX_SIDE)
}

/// 真实桌面内容上的编码分项。
///
/// 抓一帧真屏幕（`window` 非空时走窗口模式），按 64x64 分块跑同一条 RemoteFX 路径，
/// 并对 DWT / 量化 / 子带重建 / RLGR 四段分别计时。分块数与每块微秒由 `enc_live_*` 给出；
/// `enc_live_series_ms` 是逐帧序列，用来分辨首帧（冷分配、rayon 线程池启动）与稳态。
fn encode_live(n: usize, window: Option<&str>) -> Result<()> {
    let mut src = match open(&selftest_capture_cfg(window)) {
        Ok(s) => s,
        Err(e) => {
            println!("enc_live=unavailable ({e})");
            return Ok(());
        }
    };
    let size = src.size();
    let (Ok(w), Ok(h)) = (u16::try_from(size.w), u16::try_from(size.h)) else {
        println!("enc_live=unavailable (screen does not fit u16)");
        return Ok(());
    };
    let mut f = Frame::new(size.w, size.h, PixelFmt::Bgra8888)?;
    if let Err(e) = src.capture(&mut f) {
        println!("enc_live=unavailable ({e})");
        return Ok(());
    }
    let bmp = bitmap_of(w, h, f.data.to_vec())?;
    let algo = EntropyAlgorithm::Rlgr3;
    let tiles = tiles_of(w, h);
    let mut runs = Vec::with_capacity(n);
    for _ in 0..n {
        runs.push(rfx_seq(&bmp, algo).map_err(ServerError::Proto)?);
    }
    let skip = usize::from(runs.len() > 1);
    let steady = &runs[skip..];
    let avg = |pick: fn(&EncRun) -> u64| -> f64 { avg_us(steady, pick) };
    let series: Vec<String> = runs
        .iter()
        .map(|r| format!("{:.1}", ms_of(r.wall_us)))
        .collect();
    let last = runs.last().copied().unwrap_or_default();
    let (raw_us, raw_bytes) = raw_run(&bmp);
    println!("enc_live_backend={}", src.backend());
    println!("enc_live_size={w}x{h}");
    println!("enc_live_tiles={tiles}");
    println!("enc_live_iters={}", runs.len());
    println!("enc_live_series_ms={}", series.join(","));
    println!("enc_live_first_ms={:.3}", ms_of(runs[0].wall_us));
    println!("enc_live_steady_ms={:.3}", avg(|r| r.wall_us));
    println!(
        "enc_live_us_per_tile={:.1}",
        avg(|r| r.wall_us) * 1000.0 / tiles.max(1) as f64
    );
    println!("enc_live_yuv_ms={:.3}", avg(|r| r.yuv_us));
    println!("enc_live_dwt_ms={:.3}", avg(|r| r.dwt_us));
    println!("enc_live_quant_ms={:.3}", avg(|r| r.quant_us));
    println!("enc_live_subband_ms={:.3}", avg(|r| r.sub_us));
    println!("enc_live_rlgr_ms={:.3}", avg(|r| r.rlgr_us));
    println!(
        "enc_live_alloc_ms={:.3}",
        avg(|r| r.alloc_us + r.tile_alloc_us)
    );
    println!("enc_live_bytes={}", last.bytes);
    println!("enc_live_raw_ms={:.3}", ms_of(raw_us));
    println!("enc_live_raw_bytes={raw_bytes}");
    Ok(())
}

/// 微秒平均值；列表为空时返回 0。
fn avg_us(runs: &[EncRun], pick: fn(&EncRun) -> u64) -> f64 {
    if runs.is_empty() {
        return 0.0;
    }
    runs.iter().map(pick).sum::<u64>() as f64 / runs.len() as f64
}

/// 微秒 → 毫秒。
fn ms_of(us: u64) -> f64 {
    us as f64 / 1000.0
}

/// 复刻 ironrdp-server 0.13 `RemoteFxHandler::handle`：整块输出缓冲 + 分块缓冲 + 串行分块循环。
fn rfx_seq(bitmap: &BitmapUpdate, algo: EntropyAlgorithm) -> EncResult<EncRun> {
    let all = Instant::now();

    let t = Instant::now();
    let mut out = vec![0u8; bitmap.data.len()];
    let alloc_us = t.elapsed().as_micros() as u64;

    let tiles_x = usize::from(bitmap.width.get()).div_ceil(RFX_SIDE);
    let total = tiles_x * usize::from(bitmap.height.get()).div_ceil(RFX_SIDE);
    let t = Instant::now();
    let mut tdata = vec![0u8; RFX_TILE_BYTES * total];
    let tile_alloc_us = t.elapsed().as_micros() as u64;

    let mut acc = EncAcc::default();
    let mut bytes = 0usize;
    for i in 0..total {
        let tile = &mut tdata[i * RFX_TILE_BYTES..(i + 1) * RFX_TILE_BYTES];
        bytes += enc_tile(bitmap, algo, i % tiles_x, i / tiles_x, tile, &mut acc)?;
    }
    out.truncate(bytes.min(out.len()));
    std::hint::black_box(&out);
    Ok(EncRun::finish(all, alloc_us, tile_alloc_us, acc, bytes))
}

/// 与 [`rfx_seq`] 同一批分块，按 `threads` 段切给多个线程（对应开着 rayon 的分块并行）。
fn rfx_par(bitmap: &BitmapUpdate, algo: EntropyAlgorithm, threads: usize) -> EncResult<EncRun> {
    let all = Instant::now();

    let t = Instant::now();
    let mut out = vec![0u8; bitmap.data.len()];
    let alloc_us = t.elapsed().as_micros() as u64;

    let tiles_x = usize::from(bitmap.width.get()).div_ceil(RFX_SIDE);
    let total = tiles_x * usize::from(bitmap.height.get()).div_ceil(RFX_SIDE);
    let t = Instant::now();
    let mut tdata = vec![0u8; RFX_TILE_BYTES * total];
    let tile_alloc_us = t.elapsed().as_micros() as u64;

    let per = total.div_ceil(threads.max(1));
    let bytes = std::thread::scope(|scope| -> EncResult<usize> {
        let mut handles = Vec::new();
        for (seg, chunk) in tdata.chunks_mut(per * RFX_TILE_BYTES).enumerate() {
            let first = seg * per;
            handles.push(scope.spawn(move || -> EncResult<usize> {
                let mut acc = EncAcc::default();
                let mut sum = 0usize;
                for (i, tile) in chunk.chunks_mut(RFX_TILE_BYTES).enumerate() {
                    let idx = first + i;
                    sum += enc_tile(bitmap, algo, idx % tiles_x, idx / tiles_x, tile, &mut acc)?;
                }
                Ok(sum)
            }));
        }
        let mut sum = 0usize;
        for h in handles {
            let got = h.join().map_err(|_| "encode thread failed".to_string())??;
            sum += got;
        }
        Ok(sum)
    })?;
    out.truncate(bytes.min(out.len()));
    std::hint::black_box(&out);
    // 分项在并行路径上跨线程，这里不汇总（要分项看 enc_seq_* 与 enc_live_*）。
    Ok(EncRun::finish(all, alloc_us, tile_alloc_us, EncAcc::default(), bytes))
}

/// 复刻 ironrdp-server 0.13 `encoder/rfx.rs::UpdateEncoder::encode_tile` 加数据消息装帧，
/// 返回这块 Y/Cb/Cr 的编码长度合计（装帧用的 `TileSetPdu` 只多一次压缩数据拷贝，量级可忽略）。
fn enc_tile(
    bitmap: &BitmapUpdate,
    algo: EntropyAlgorithm,
    tile_x: usize,
    tile_y: usize,
    buf: &mut [u8],
    acc: &mut EncAcc,
) -> EncResult<usize> {
    let bpp = usize::from(bitmap.format.bytes_per_pixel());
    let width = usize::from(bitmap.width.get());
    let height = usize::from(bitmap.height.get());
    let x = tile_x * RFX_SIDE;
    let y = tile_y * RFX_SIDE;
    let tw = u32::try_from((width - x).min(RFX_SIDE)).map_err(|e| e.to_string())?;
    let th = u32::try_from((height - y).min(RFX_SIDE)).map_err(|e| e.to_string())?;
    let stride = bitmap.stride.get();
    let Some(src) = bitmap.data.get(y * stride + x * bpp..) else {
        return Err("tile origin out of bitmap".to_string());
    };
    let s = u32::try_from(stride).map_err(|e| e.to_string())?;

    let mut ys = [0i16; RFX_COEF];
    let mut cbs = [0i16; RFX_COEF];
    let mut crs = [0i16; RFX_COEF];
    let mut tmp = [0i16; RFX_COEF];
    let t = Instant::now();
    to_64x64_ycbcr_tile(src, tw, th, s, bitmap.format, &mut ys, &mut cbs, &mut crs)
        .map_err(|e| e.to_string())?;
    acc.yuv_us += t.elapsed().as_micros() as u64;

    let (yd, rest) = buf.split_at_mut(RFX_COEF);
    let (cbd, crd) = rest.split_at_mut(RFX_COEF);
    let quant = Quant::default();

    let t = Instant::now();
    dwt::encode(&mut ys, &mut tmp);
    dwt::encode(&mut cbs, &mut tmp);
    dwt::encode(&mut crs, &mut tmp);
    acc.dwt_us += t.elapsed().as_micros() as u64;

    let t = Instant::now();
    quantization::encode(&mut ys, &quant);
    quantization::encode(&mut cbs, &quant);
    quantization::encode(&mut crs, &quant);
    acc.quant_us += t.elapsed().as_micros() as u64;

    let t = Instant::now();
    subband_reconstruction::encode(&mut ys[4032..]);
    subband_reconstruction::encode(&mut cbs[4032..]);
    subband_reconstruction::encode(&mut crs[4032..]);
    acc.sub_us += t.elapsed().as_micros() as u64;

    let t = Instant::now();
    let ly = rlgr::encode(algo, &ys, yd).map_err(|e| e.to_string())?;
    let lcb = rlgr::encode(algo, &cbs, cbd).map_err(|e| e.to_string())?;
    let lcr = rlgr::encode(algo, &crs, crd).map_err(|e| e.to_string())?;
    acc.rlgr_us += t.elapsed().as_micros() as u64;
    Ok(ly + lcb + lcr)
}

/// 复刻 ironrdp-server 0.13 `NoneHandler::handle`（原始位图：按行倒序拷贝出来）。
fn raw_run(bitmap: &BitmapUpdate) -> (u64, usize) {
    let t = Instant::now();
    let stride = usize::from(bitmap.format.bytes_per_pixel()) * usize::from(bitmap.width.get());
    let mut data = Vec::with_capacity(stride * usize::from(bitmap.height.get()));
    for row in bitmap.data.chunks(bitmap.stride.get()).rev() {
        let Some(keep) = row.get(..stride) else {
            continue;
        };
        data.extend_from_slice(keep);
    }
    std::hint::black_box(&data);
    (t.elapsed().as_micros() as u64, data.len())
}

/// 造一块已知内容：渐变 + 一个随帧移动的方块；`noise` 时换成伪随机图案（RLGR 最坏情况）。
fn content(w: u16, h: u16, step: u32, noise: bool) -> Vec<u8> {
    let (w, h) = (usize::from(w), usize::from(h));
    let mut buf = vec![0u8; w * h * 4];
    let mut rnd = 0x2545_f491_4f6c_dd1du64;
    for y in 0..h {
        for x in 0..w {
            let o = (y * w + x) * 4;
            let (r, g, b) = if noise {
                rnd ^= rnd << 13;
                rnd ^= rnd >> 7;
                rnd ^= rnd << 17;
                let v = (rnd >> 24) as u8;
                (v, v.wrapping_mul(3), v.wrapping_mul(5))
            } else {
                ((x & 0xff) as u8, (y & 0xff) as u8, ((x + y) & 0xff) as u8)
            };
            // BgrX32 的内存序是 B、G、R、X。
            buf[o] = b;
            buf[o + 1] = g;
            buf[o + 2] = r;
            buf[o + 3] = 0xff;
        }
    }
    let bx = (step as usize * 7) % w;
    for y in 0..h.min(RFX_SIDE) {
        for x in bx..(bx + RFX_SIDE).min(w) {
            let o = (y * w + x) * 4;
            buf[o] = 0x20;
            buf[o + 1] = 0x80;
            buf[o + 2] = 0xff;
        }
    }
    buf
}

/// 组一个整帧 BitmapUpdate：BgrX32、stride = w*4，和会话里下发的格式一致。
fn bitmap_of(w: u16, h: u16, data: Vec<u8>) -> Result<BitmapUpdate> {
    let width = NonZeroU16::new(w).ok_or_else(|| ServerError::cfg("bad encode size"))?;
    let height = NonZeroU16::new(h).ok_or_else(|| ServerError::cfg("bad encode size"))?;
    let stride =
        NonZeroUsize::new(usize::from(w) * 4).ok_or_else(|| ServerError::cfg("bad encode size"))?;
    Ok(BitmapUpdate {
        x: 0,
        y: 0,
        width,
        height,
        format: PixelFormat::BgrX32,
        data: Bytes::from(data),
        stride,
    })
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
pub fn idle(secs: u64, window: Option<&str>) -> Result<()> {
    let cfg = selftest_capture_cfg(window);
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
        assert_eq!(Cmd::parse("dxgi"), Some(Cmd::Dxgi));
        assert_eq!(Cmd::parse("pipeline"), Some(Cmd::Pipeline));
        assert_eq!(Cmd::parse("encode"), Some(Cmd::Encode));
        assert_eq!(Cmd::parse("nope"), None);
    }

    #[test]
    fn pipeline_runs_on_any_platform() {
        pipeline(1, None).expect("pipeline");
    }

    #[test]
    fn encode_runs_on_any_platform() {
        encode(1, None).expect("encode");
    }
}
