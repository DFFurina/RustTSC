//! 采屏：后端抽象、脏区计算、缩放、跨会话共享的采集线程。
//!
//! 主路径 GDI（BitBlt/PrintWindow）软件采集，Desktop Duplication 只在 auto/dxgi 档尝试，
//! 探测失败自动回退并打一条 INFO。配置的采集路径连续失败到 [`SWITCH_AFTER`] 次时，
//! 由 [`grab`] 就地换成合成式全桌面采集（`gdi-composite`），打一条带 err 的 INFO，
//! 之后持续出真帧；占位帧只留给「刚连上还没抓到任何一帧」的情形。
//! 整机只有一条采集线程，所有会共享它的帧；画面不变时不出帧、不编码，输入事件会立刻唤醒
//! 采集以保证交互延迟。

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use rusttsc_common::{Frame, PixelFmt, Rect, Size};
use tokio::sync::broadcast;
use tracing::{debug, info, warn};

use crate::config::{CaptureBackend, CaptureCfg, ScaleMode};
use crate::error::Result;

/// 一帧的采集结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Captured {
    /// 后端确认画面变了（如 Desktop Duplication 给出脏区）。
    Changed,
    /// 后端确认画面没变，此时 `dst` 内容未定义。
    Unchanged,
    /// 后端不知道（GDI 每帧都要整帧取回），由调用方逐块比较。
    Unknown,
}

/// 采屏后端。
pub trait FrameSource: Send {
    /// 屏幕尺寸。
    fn size(&self) -> Size;
    /// 抓一帧写入 `dst`（尺寸必须等于 [`FrameSource::size`]）。
    fn capture(&mut self, dst: &mut Frame) -> Result<Captured>;
    /// 后端名字，用于日志。
    fn backend(&self) -> &'static str;
}

/// 按配置打开采集后端；探测失败按需回退。
pub fn open(cfg: &CaptureCfg) -> Result<Box<dyn FrameSource>> {
    open_with(cfg, probe_gpu)
}

/// 探测函数可注入，便于单测覆盖回退分支。
pub fn open_with<F>(cfg: &CaptureCfg, probe: F) -> Result<Box<dyn FrameSource>>
where
    F: FnOnce() -> Result<Box<dyn FrameSource>>,
{
    match cfg.backend {
        CaptureBackend::Gdi => open_gdi(cfg),
        CaptureBackend::Dxgi | CaptureBackend::Auto => match probe() {
            Ok(src) => Ok(src),
            Err(e) => {
                info!(reason = %e, "gpu path unavailable, falling back to gdi software path");
                open_gdi(cfg)
            }
        },
    }
}

/// GDI 软件路径。
pub fn open_gdi(cfg: &CaptureCfg) -> Result<Box<dyn FrameSource>> {
    #[cfg(windows)]
    {
        crate::win::capture_win::GdiSource::open(cfg)
    }
    #[cfg(not(windows))]
    {
        let _ = cfg;
        Err(crate::error::ServerError::Unsupported(
            "capture requires Windows".into(),
        ))
    }
}

/// 合成式全桌面采集（兜底路径）：逐窗口 PrintWindow 拼整屏，不依赖可读的屏幕表面。
pub fn open_composite(cfg: &CaptureCfg) -> Result<Box<dyn FrameSource>> {
    #[cfg(windows)]
    {
        crate::win::capture_win::CompositeSource::open(cfg)
    }
    #[cfg(not(windows))]
    {
        let _ = cfg;
        Err(crate::error::ServerError::Unsupported(
            "window composition requires Windows".into(),
        ))
    }
}

/// 连续失败多少次后切到合成式采集。
const SWITCH_AFTER: u32 = 3;
/// 切到合成式之后仍然连续失败多少次就不再重开（避免反复建 GDI 对象、反复刷日志）。
const SWITCH_GIVEUP_AFTER: u32 = 120;

/// 采集失败时的兜底切换动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchAction {
    /// 继续重试当前后端。
    Retry,
    /// 换成合成式采集。
    Switch,
    /// 合成式也一直失败，不再重开（只重试）。
    GiveUp,
}

/// 兜底切换的状态机。
///
/// 策略（可逆性说明）：只切一次，**不自动切回**原先配置的后端——在坏环境里来回切会让每帧
/// 都付一次建后端的成本。合成式自己也连续失败到 [`SWITCH_GIVEUP_AFTER`] 次后标记放弃，
/// 之后只重试、不再重建后端；两个阈值都只在「连续」失败上计数，任何一次成功都清零。
#[derive(Debug)]
pub struct CompositeSwitch {
    /// 当前后端的连续失败次数。
    streak: u32,
    /// 是否已经切到合成式。
    switched: bool,
    /// 是否已经判定合成式也不可用。
    gave_up: bool,
}

impl CompositeSwitch {
    /// 新建（未切换状态）。
    pub fn new() -> Self {
        Self {
            streak: 0,
            switched: false,
            gave_up: false,
        }
    }

    /// 是否已经切到合成式。
    pub fn switched(&self) -> bool {
        self.switched
    }

    /// 是否已经放弃重开合成式。
    pub fn gave_up(&self) -> bool {
        self.gave_up
    }

    /// 当前连续失败次数。
    pub fn streak(&self) -> u32 {
        self.streak
    }

    /// 成功一次：清零连续失败计数。
    pub fn note_ok(&mut self) {
        self.streak = 0;
    }

    /// 失败一次：累加计数并给出该做什么。
    pub fn note_err(&mut self) -> SwitchAction {
        self.streak += 1;
        if !self.switched {
            if self.streak >= SWITCH_AFTER {
                self.switched = true;
                self.streak = 0;
                return SwitchAction::Switch;
            }
            return SwitchAction::Retry;
        }
        if !self.gave_up && self.streak >= SWITCH_GIVEUP_AFTER {
            self.gave_up = true;
            return SwitchAction::GiveUp;
        }
        SwitchAction::Retry
    }

    /// 切换本身失败（合成式后端都建不起来）时的收尾：直接判定放弃。
    pub fn switch_failed(&mut self) {
        self.gave_up = true;
    }
}

impl Default for CompositeSwitch {
    fn default() -> Self {
        Self::new()
    }
}

/// 一次采集的结果。
pub struct Grab {
    /// 这一帧的结果。
    pub outcome: Result<Captured>,
    /// 本帧刚换成合成式时给出新后端名。
    pub switched_to: Option<&'static str>,
}

/// 抓一帧；连续失败到 [`SWITCH_AFTER`] 次就按 [`CompositeSwitch`] 的策略换成合成式采集。
///
/// `src` 会被就地替换成新后端，调用方用 `src.backend()` 取当前后端名（换后端时的 INFO 日志
/// 也在这里打，带上失败原因与画布尺寸）。
pub fn grab(
    src: &mut Box<dyn FrameSource>,
    cfg: &CaptureCfg,
    sw: &mut CompositeSwitch,
    dst: &mut Frame,
) -> Grab {
    grab_with(src, sw, || open_composite(cfg), dst)
}

/// [`grab`] 的实现，兜底后端的构造函数可注入，便于单测覆盖切换分支。
pub fn grab_with<F>(
    src: &mut Box<dyn FrameSource>,
    sw: &mut CompositeSwitch,
    open_fb: F,
    dst: &mut Frame,
) -> Grab
where
    F: FnOnce() -> Result<Box<dyn FrameSource>>,
{
    let outcome = match src.capture(dst) {
        Ok(o) => {
            sw.note_ok();
            return Grab {
                outcome: Ok(o),
                switched_to: None,
            };
        }
        Err(e) => e,
    };
    let streak = sw.streak() + 1;
    match sw.note_err() {
        SwitchAction::Switch => match open_fb() {
            Ok(fb) => {
                let name = fb.backend();
                info!(
                    streak,
                    error = %outcome,
                    backend = name,
                    width = fb.size().w,
                    height = fb.size().h,
                    "configured capture path kept failing, switching to window composition"
                );
                *src = fb;
                // 切换就在本帧生效：立刻用新后端再抓一次，别让客户端多等一轮。
                match src.capture(dst) {
                    Ok(o) => {
                        sw.note_ok();
                        Grab {
                            outcome: Ok(o),
                            switched_to: Some(name),
                        }
                    }
                    Err(e) => Grab {
                        outcome: Err(e),
                        switched_to: Some(name),
                    },
                }
            }
            Err(e) => {
                sw.switch_failed();
                warn!(error = %e, "window composition unavailable; retrying the configured path");
                Grab {
                    outcome: Err(outcome),
                    switched_to: None,
                }
            }
        },
        SwitchAction::GiveUp => {
            warn!(
                streak,
                error = %outcome,
                "window composition also keeps failing; no further backend switch, will keep retrying"
            );
            Grab {
                outcome: Err(outcome),
                switched_to: None,
            }
        }
        SwitchAction::Retry => Grab {
            outcome: Err(outcome),
            switched_to: None,
        },
    }
}

/// Desktop Duplication 探测。
pub fn probe_gpu() -> Result<Box<dyn FrameSource>> {
    #[cfg(windows)]
    {
        crate::win::capture_win::DxgiSource::open()
    }
    #[cfg(not(windows))]
    {
        Err(crate::error::ServerError::Unsupported(
            "dxgi requires Windows".into(),
        ))
    }
}

/// 脏区计算的复用缓冲。
///
/// 用在哪：`Pump` 每帧都要跑一次 diff + merge。`Pump` 传的块边长是 16，1080p 整屏变化
/// 时块列表是 1920/16 × ⌈1080/16⌉ = 8160 项，原来每次调用新建 3~4 个 `Vec`，也就是
/// 每帧上千次 `Rect` 拷贝加十几次扩容，和 AGENTS.md「性能关键路径不许有堆分配」冲突。
/// 这四个 `Vec` 由调用方持有、跨帧复用容量，稳态调用（同样的输入规模）一次分配都不做。
///
/// 边界：输入本来就按排序键有序时跳过排序，这是稳态零分配的前提；输入无序时仍走
/// 一次稳定排序，而 std 的稳定排序内部会申请 n/2 的临时缓冲，那次分配不在本 crate
/// 能控制的范围（见 GAPS.md 第 21 条）。
#[derive(Debug, Default)]
pub struct RectScratch {
    /// 未合并的块（[`Self::diff`] 的输出）。
    blocks: Vec<Rect>,
    /// 排序副本。
    sorted: Vec<Rect>,
    /// 同宽行带。
    rowband: Vec<Rect>,
    /// 合并结果（[`Self::merged`]）。
    out: Vec<Rect>,
}

impl RectScratch {
    /// 逐块比较两帧，结果进 [`Self::blocks`]。
    pub fn diff(&mut self, prev: &Frame, cur: &Frame, blk: u32) {
        self.blocks.clear();
        let blk = blk.max(1);
        if prev.data.len() != cur.data.len() || prev.stride != cur.stride {
            self.blocks.push(cur.bounds());
            return;
        }
        let mut y = 0u32;
        while y < cur.h {
            let rows = blk.min(cur.h - y);
            let mut x = 0u32;
            while x < cur.w {
                let cols = blk.min(cur.w - x);
                if block_differs(prev, cur, x, y, cols, rows) {
                    self.blocks.push(Rect::new(x as i32, y as i32, cols, rows));
                }
                x += blk;
            }
            y += blk;
        }
    }

    /// 把 [`Self::blocks`] 合并成行带矩形，结果进 [`Self::merged`]。
    pub fn merge(&mut self) {
        self.sorted.clear();
        self.sorted.extend_from_slice(&self.blocks);
        self.run_merge();
    }

    /// 合并任意矩形列表，结果进 [`Self::merged`]（[`merge_blocks`] 的复用版）。
    pub fn merge_from(&mut self, rects: &[Rect]) {
        self.sorted.clear();
        self.sorted.extend_from_slice(rects);
        self.run_merge();
    }

    /// 未合并的块列表。
    pub fn blocks(&self) -> &[Rect] {
        &self.blocks
    }

    /// 合并结果。
    pub fn merged(&self) -> &[Rect] {
        &self.out
    }

    /// 四个缓冲的容量，单测用它判断跨帧有没有重新分配。
    pub fn capacities(&self) -> [usize; 4] {
        [
            self.blocks.capacity(),
            self.sorted.capacity(),
            self.rowband.capacity(),
            self.out.capacity(),
        ]
    }

    /// 合并核心：按 `(y,h,x)` 排一次，同一行带内相邻的块合成一条，再按 `(y,x)` 做列向合并。
    ///
    /// 语义与上一版 `merge_blocks` 完全一致，只多做一件事：序列已经有序时不调用排序
    /// （稳定排序对已有序序列是恒等变换）。
    fn run_merge(&mut self) {
        if self.sorted.len() <= 1 {
            self.out.clear();
            self.out.extend_from_slice(&self.sorted);
            return;
        }
        if !self.sorted.is_sorted_by_key(|r| (r.y, r.h, r.x)) {
            self.sorted.sort_by_key(|r| (r.y, r.h, r.x));
        }
        self.rowband.clear();
        for i in 0..self.sorted.len() {
            let r = self.sorted[i];
            match self.rowband.iter_mut().find(|m| {
                m.y == r.y && m.h == r.h && r.x <= m.right() + 1 && m.x <= r.right() + 1
            }) {
                Some(m) => {
                    let left = m.x.min(r.x);
                    let right = m.right().max(r.right());
                    m.x = left;
                    m.w = (right - left) as u32;
                }
                None => self.rowband.push(r),
            }
        }
        if !self.rowband.is_sorted_by_key(|r| (r.y, r.x)) {
            self.rowband.sort_by_key(|r| (r.y, r.x));
        }
        self.out.clear();
        for i in 0..self.rowband.len() {
            let r = self.rowband[i];
            match self.out.last_mut() {
                Some(m) if m.x == r.x && m.w == r.w && m.y + m.h as i32 == r.y => {
                    m.h += r.h;
                }
                _ => self.out.push(r),
            }
        }
    }

    /// 取出块列表（缓冲随之作废）。
    fn take_blocks(&mut self) -> Vec<Rect> {
        std::mem::take(&mut self.blocks)
    }

    /// 取出合并结果（缓冲随之作废）。
    fn take_merged(&mut self) -> Vec<Rect> {
        std::mem::take(&mut self.out)
    }
}

/// 逐块比较两帧，返回块对齐的脏区（未合并）。
///
/// `blk` 为块边长（像素），16 是常用值：太小则矩形碎片多，太大则发送过量像素。
/// 每帧调用的热路径用 [`RectScratch::diff`] 复用缓冲，这个函数每次新建一份，留给自检与单测。
pub fn diff_blocks(prev: &Frame, cur: &Frame, blk: u32) -> Vec<Rect> {
    let mut scratch = RectScratch::default();
    scratch.diff(prev, cur, blk);
    scratch.take_blocks()
}

/// 单块比较：逐行按字节比，长度按实际块宽（不是对齐宽度）。
fn block_differs(prev: &Frame, cur: &Frame, x: u32, y: u32, cols: u32, rows: u32) -> bool {
    let bpp = cur.fmt.bpp();
    let row_bytes = cols as usize * bpp;
    let xo = x as usize * bpp;
    for r in 0..rows as usize {
        let off = (y as usize + r) * cur.stride + xo;
        let a = &prev.data[off..off + row_bytes];
        let b = &cur.data[off..off + row_bytes];
        if a != b {
            return true;
        }
    }
    false
}

/// 把块对齐的脏区合并成行带矩形：同一行带内相邻的块合成一条，再合并上下相邻行带。
///
/// 每帧调用的热路径用 [`RectScratch::merge_from`] / [`RectScratch::merge`] 复用缓冲。
pub fn merge_blocks(rects: &[Rect]) -> Vec<Rect> {
    let mut scratch = RectScratch::default();
    scratch.merge_from(rects);
    scratch.take_merged()
}

/// 缩放 BGRA 帧。尺寸相同时直接拷贝。
pub fn scale_bgra(src: &Frame, dst: &mut Frame, mode: ScaleMode) {
    debug_assert_eq!(src.fmt, dst.fmt);
    debug_assert!(src.fmt.bpp() == 4);
    if src.w == dst.w && src.h == dst.h && src.stride == dst.stride {
        dst.data.copy_from_slice(&src.data);
        return;
    }
    match mode {
        ScaleMode::Nearest => scale_nearest(src, dst),
        ScaleMode::Bilinear => scale_bilinear(src, dst),
    }
}

/// BGRA → 任意尺寸的最近邻缩放。
pub fn scale_nearest(src: &Frame, dst: &mut Frame) {
    let (dw, dh) = (dst.w as usize, dst.h as usize);
    let (sw, sh) = (src.w as usize, src.h as usize);
    for y in 0..dh {
        let sy = (y * sh / dh).min(sh - 1);
        let srow = sy * src.stride;
        let drow = y * dst.stride;
        for x in 0..dw {
            let sx = (x * sw / dw).min(sw - 1);
            let so = srow + sx * 4;
            let dofs = drow + x * 4;
            dst.data[dofs..dofs + 4].copy_from_slice(&src.data[so..so + 4]);
        }
    }
}

/// BGRA → 任意尺寸的双线性缩放（16.16 定点，纯 CPU）。
pub fn scale_bilinear(src: &Frame, dst: &mut Frame) {
    let (dw, dh) = (dst.w as usize, dst.h as usize);
    let (sw, sh) = (src.w as usize, src.h as usize);
    let xstep = ((sw << 16) / dw) as u32;
    let ystep = ((sh << 16) / dh) as u32;
    let mut yfrac = 0u32;
    for y in 0..dh {
        let sy0 = (yfrac >> 16) as usize;
        let sy1 = (sy0 + 1).min(sh - 1);
        let fy = (yfrac >> 8) & 0xff;
        let row0 = sy0 * src.stride;
        let row1 = sy1 * src.stride;
        let drow = y * dst.stride;
        let mut xfrac = 0u32;
        for x in 0..dw {
            let sx0 = (xfrac >> 16) as usize;
            let sx1 = (sx0 + 1).min(sw - 1);
            let fx = (xfrac >> 8) & 0xff;
            let o00 = row0 + sx0 * 4;
            let o01 = row0 + sx1 * 4;
            let o10 = row1 + sx0 * 4;
            let o11 = row1 + sx1 * 4;
            let d = drow + x * 4;
            for c in 0..4 {
                let p00 = u32::from(src.data[o00 + c]);
                let p01 = u32::from(src.data[o01 + c]);
                let p10 = u32::from(src.data[o10 + c]);
                let p11 = u32::from(src.data[o11 + c]);
                let top = p00 * (256 - fx) + p01 * fx;
                let bot = p10 * (256 - fx) + p11 * fx;
                let v = (top * (256 - fy) + bot * fy) >> 16;
                dst.data[d + c] = v.min(255) as u8;
            }
            xfrac += xstep;
        }
        yfrac += ystep;
    }
}

/// 采集统计。
#[derive(Debug, Default)]
pub struct HubStats {
    /// 采集次数。
    pub grabs: AtomicU64,
    /// 画面有变化并广播出去的帧数。
    pub published: AtomicU64,
    /// 采集后判定为「没变」的次数。
    pub unchanged: AtomicU64,
    /// 因缓冲被会话占用而跳过的次数。
    pub skipped: AtomicU64,
    /// 采屏耗时累计（微秒）。
    pub grab_us: AtomicU64,
    /// 客户端最小化而跳过的轮次。
    pub suppressed: AtomicU64,
}

/// 采集统计快照。
#[derive(Debug, Clone, Copy, Default)]
pub struct HubSnap {
    /// 采集次数。
    pub grabs: u64,
    /// 广播帧数。
    pub published: u64,
    /// 未变化次数。
    pub unchanged: u64,
    /// 跳过次数。
    pub skipped: u64,
    /// 采集耗时。
    pub grab_us: u64,
    /// 抑制轮次。
    pub suppressed: u64,
}

impl HubStats {
    /// 快照。
    pub fn snap(&self) -> HubSnap {
        HubSnap {
            grabs: self.grabs.load(Ordering::Relaxed),
            published: self.published.load(Ordering::Relaxed),
            unchanged: self.unchanged.load(Ordering::Relaxed),
            skipped: self.skipped.load(Ordering::Relaxed),
            grab_us: self.grab_us.load(Ordering::Relaxed),
            suppressed: self.suppressed.load(Ordering::Relaxed),
        }
    }
}

/// 采集共享体：一条采集线程 + 广播通道。
pub struct Hub {
    cfg: CaptureCfg,
    src: Mutex<Option<Box<dyn FrameSource>>>,
    running: AtomicBool,
    subs: AtomicUsize,
    stop: Mutex<bool>,
    cv: Condvar,
    tx: broadcast::Sender<Arc<Frame>>,
    suppressed: Arc<AtomicBool>,
    size: Size,
    /// 当前后端名；兜底切换后就地更新（采集线程持有 src，换源时同步改这里）。
    backend: Mutex<&'static str>,
    stats: Arc<HubStats>,
}

/// 采集数据通道容量：会话跟不上就丢旧帧，不排队。
const CHAN_CAP: usize = 4;
/// 三缓冲：采集线程持有 3 块，会话慢时跳过而不是分配新内存。
const SLOTS: usize = 3;

impl Hub {
    /// 打开后端并建共享体；此时还不启动采集线程。
    pub fn open(cfg: &CaptureCfg, suppressed: Arc<AtomicBool>) -> Result<Arc<Self>> {
        let src = open(cfg)?;
        let size = src.size();
        let backend = src.backend();
        let (tx, _rx) = broadcast::channel(CHAN_CAP);
        debug!(backend, ?size, "capture backend ready");
        Ok(Arc::new(Self {
            cfg: cfg.clone(),
            src: Mutex::new(Some(src)),
            running: AtomicBool::new(false),
            subs: AtomicUsize::new(0),
            stop: Mutex::new(false),
            cv: Condvar::new(),
            tx,
            suppressed,
            size,
            backend: Mutex::new(backend),
            stats: Arc::new(HubStats::default()),
        }))
    }

    /// 屏幕尺寸。
    pub fn size(&self) -> Size {
        self.size
    }

    /// 后端名（可能被兜底切换改过）。
    pub fn backend(&self) -> &'static str {
        match self.backend.lock() {
            Ok(g) => *g,
            Err(e) => *e.into_inner(),
        }
    }

    /// 记录当前后端名。
    fn set_backend(&self, name: &'static str) {
        match self.backend.lock() {
            Ok(mut g) => *g = name,
            Err(e) => *e.into_inner() = name,
        }
    }

    /// 统计句柄。
    pub fn stats(&self) -> Arc<HubStats> {
        Arc::clone(&self.stats)
    }

    /// 订阅帧；第一个订阅者会拉起采集线程。
    pub fn subscribe(self: &Arc<Self>) -> Subscription {
        let rx = self.tx.subscribe();
        self.subs.fetch_add(1, Ordering::SeqCst);
        self.start();
        Subscription {
            hub: Arc::clone(self),
            rx,
        }
    }

    /// 立刻唤醒采集（有输入事件时调用）。
    pub fn wake(&self) {
        if let Ok(mut g) = self.stop.lock() {
            *g = false;
        }
        self.cv.notify_all();
    }

    /// 请求停止采集线程。
    pub fn stop(&self) {
        if let Ok(mut g) = self.stop.lock() {
            *g = true;
        }
        self.cv.notify_all();
    }

    /// 当前订阅者数量。
    pub fn subscribers(&self) -> usize {
        self.subs.load(Ordering::SeqCst)
    }

    fn start(self: &Arc<Self>) {
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        let Some(src) = self.src.lock().ok().and_then(|mut g| g.take()) else {
            self.running.store(false, Ordering::SeqCst);
            return;
        };
        let me = Arc::clone(self);
        std::thread::Builder::new()
            .name("rusttsc-capture".into())
            .spawn(move || {
                let src = me.run_capture(src);
                if let Ok(mut g) = me.src.lock() {
                    *g = Some(src);
                }
                me.running.store(false, Ordering::SeqCst);
            })
            .expect("spawn capture thread");
    }

    /// 采集线程主体：返回后端，便于下次复用。
    fn run_capture(&self, mut src: Box<dyn FrameSource>) -> Box<dyn FrameSource> {
        let size = self.size;
        let mut slots: Vec<Arc<Frame>> = Vec::with_capacity(SLOTS);
        for _ in 0..SLOTS {
            match Frame::new(size.w, size.h, PixelFmt::Bgra8888) {
                Ok(f) => slots.push(Arc::new(f)),
                Err(e) => {
                    warn!(error = %e, "allocate capture slot failed");
                    return src;
                }
            }
        }
        let mut last_slot: Option<usize> = None;
        let mut last_change = Instant::now();
        let mut idle = false;
        // 采集连续失败计数与「占位帧已发」标记，避免每帧重复发。
        let mut fail_streak: u32 = 0;
        let mut placeholder_sent = false;
        // 抓到过真帧之后就不再发占位帧：占位帧只服务「刚连上还没抓到任何一帧」。
        let mut ever_ok = false;
        // 连续失败到阈值就换合成式采集（策略见 CompositeSwitch）。
        let mut sw = CompositeSwitch::new();
        loop {
            if self.subs.load(Ordering::SeqCst) == 0 {
                break;
            }
            // 三档轮询：活动期跟手，空闲期省 CPU，长时间空闲再降一档（输入会立刻唤醒）。
            let idle_for = last_change.elapsed();
            let wait = if !idle {
                self.cfg.active_poll_ms
            } else if idle_for >= Duration::from_millis(self.cfg.deep_idle_after_ms()) {
                self.cfg.deep_idle_poll_ms
            } else {
                self.cfg.idle_poll_ms
            };
            {
                let Ok(g) = self.stop.lock() else { break };
                if *g {
                    break;
                }
                let _ = self.cv.wait_timeout(g, Duration::from_millis(wait.max(1)));
            }
            if self.subs.load(Ordering::SeqCst) == 0 {
                break;
            }
            if self.suppressed.load(Ordering::Relaxed) {
                self.stats.suppressed.fetch_add(1, Ordering::Relaxed);
                idle = false;
                continue;
            }
            let Some(idx) = self.pick_slot(&slots, last_slot) else {
                self.stats.skipped.fetch_add(1, Ordering::Relaxed);
                continue;
            };
            let t0 = Instant::now();
            let grabbed = {
                let Some(f) = Arc::get_mut(&mut slots[idx]) else {
                    continue;
                };
                f.dirty.clear();
                grab(&mut src, &self.cfg, &mut sw, f)
            };
            if let Some(name) = grabbed.switched_to {
                self.set_backend(name);
            }
            let elapsed = t0.elapsed().as_micros() as u64;
            self.stats.grabs.fetch_add(1, Ordering::Relaxed);
            self.stats.grab_us.fetch_add(elapsed, Ordering::Relaxed);
            let outcome = match grabbed.outcome {
                Ok(o) => {
                    fail_streak = 0;
                    ever_ok = true;
                    if placeholder_sent {
                        placeholder_sent = false;
                        info!("capture recovered");
                    }
                    o
                }
                Err(e) => {
                    fail_streak += 1;
                    // 连续失败后只告警一次；一直刷日志既掩盖真问题又白烧 CPU。
                    if fail_streak == 1 {
                        warn!(error = %e, "capture failed; will retry");
                    } else if fail_streak % 40 == 0 {
                        warn!(error = %e, streak = fail_streak, "capture still failing");
                    }
                    // 一次真帧都没抓到过时才发一条可辨识的占位画面，否则客户端只能空等，
                    // 连"链路是通的"都验证不了。图案是斜条纹，肉眼一眼能认出不是真桌面。
                    // 抓到过真帧（含兜底切换后的合成帧）就绝不发占位：那时该出的是真画面。
                    if fail_streak >= 3 && !placeholder_sent && !ever_ok {
                        if let Some(f) = Arc::get_mut(&mut slots[idx]) {
                            placeholder_frame(f);
                            last_slot = Some(idx);
                            last_change = Instant::now();
                            idle = false;
                            let frame = Arc::clone(&slots[idx]);
                            let _ = self.tx.send(frame);
                            self.stats.published.fetch_add(1, Ordering::Relaxed);
                            placeholder_sent = true;
                            warn!(
                                "no frame captured yet; sent one placeholder frame so the client \
                                 can verify the pipeline, no further frames until real capture works"
                            );
                        }
                    }
                    std::thread::sleep(Duration::from_millis(250));
                    continue;
                }
            };
            let changed = match outcome {
                Captured::Changed => true,
                Captured::Unchanged => false,
                Captured::Unknown => match last_slot {
                    None => true,
                    Some(prev) => slots[prev].data != slots[idx].data,
                },
            };
            if changed {
                last_slot = Some(idx);
                last_change = Instant::now();
                idle = false;
                let frame = Arc::clone(&slots[idx]);
                let _ = self.tx.send(frame);
                self.stats.published.fetch_add(1, Ordering::Relaxed);
            } else {
                self.stats.unchanged.fetch_add(1, Ordering::Relaxed);
                if last_change.elapsed() >= Duration::from_millis(self.cfg.idle_after_ms) {
                    idle = true;
                }
            }
        }
        debug!("capture thread stopped");
        src
    }

    /// 三缓冲取块：只有本线程持有的块才可复用。
    fn pick_slot(&self, slots: &[Arc<Frame>], last: Option<usize>) -> Option<usize> {
        let n = slots.len();
        for i in 0..n {
            let idx = last.map_or(i, |l| (l + 1 + i) % n);
            if Arc::strong_count(&slots[idx]) == 1 {
                return Some(idx);
            }
        }
        None
    }
}

/// 会话侧订阅句柄；Drop 时退订。
pub struct Subscription {
    hub: Arc<Hub>,
    rx: broadcast::Receiver<Arc<Frame>>,
}

impl Subscription {
    /// 取下一帧；没有新帧时挂起。返回 None 表示通道已关闭。
    pub async fn next(&mut self) -> Option<Arc<Frame>> {
        loop {
            match self.rx.recv().await {
                Ok(f) => return Some(f),
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    debug!(skipped = n, "capture frames lagged");
                }
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }

    /// 所属采集体。
    pub fn hub(&self) -> &Arc<Hub> {
        &self.hub
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.hub.subs.fetch_sub(1, Ordering::SeqCst);
    }
}

/// 填一帧可辨识的占位画面：深灰底 + 斜条纹。
///
/// 用在桌面抓不到的时候，让客户端至少能验证「解码 → 上屏」这条链路是通的。
/// 条纹保证它不是纯色，肉眼一眼能认出这不是真桌面。
fn placeholder_frame(f: &mut Frame) {
    let (w, h) = (f.w as usize, f.h as usize);
    f.dirty.clear();
    f.dirty.push(Rect {
        x: 0,
        y: 0,
        w: f.w,
        h: f.h,
    });
    for y in 0..h {
        let row = y.saturating_mul(f.stride);
        for x in 0..w {
            let o = row.saturating_add(x.saturating_mul(4));
            if o + 4 > f.data.len() {
                break;
            }
            let v = if ((x + y) / 24) & 1 == 0 {
                0x2Au8
            } else {
                0x3Au8
            };
            f.data[o] = v;
            f.data[o + 1] = v;
            f.data[o + 2] = v;
            f.data[o + 3] = 0xFF;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(w: u32, h: u32, fill: u8) -> Frame {
        let mut f = Frame::new(w, h, PixelFmt::Bgra8888).expect("frame");
        f.data.fill(fill);
        f
    }

    #[test]
    fn diff_detects_changed_block() {
        let a = frame(32, 32, 0);
        let mut b = frame(32, 32, 0);
        for x in 0..4usize {
            b.data[16 * b.stride + x] = 9;
        }
        let rects = diff_blocks(&a, &b, 16);
        assert_eq!(rects, vec![Rect::new(0, 16, 16, 16)]);
        let merged = merge_blocks(&rects);
        assert_eq!(merged, vec![Rect::new(0, 16, 16, 16)]);
    }

    #[test]
    fn diff_empty_when_equal() {
        let a = frame(64, 64, 3);
        let b = frame(64, 64, 3);
        assert!(diff_blocks(&a, &b, 16).is_empty());
    }

    #[test]
    fn merge_joins_horizontal_blocks() {
        let rects = vec![
            Rect::new(0, 0, 16, 16),
            Rect::new(16, 0, 16, 16),
            Rect::new(0, 16, 16, 16),
        ];
        let merged = merge_blocks(&rects);
        assert_eq!(
            merged,
            vec![Rect::new(0, 0, 32, 16), Rect::new(0, 16, 16, 16)]
        );
    }

    /// 合并的上一版实现（每次新建 3 个 `Vec`）原样留在这里当判据：
    /// 复用版必须与它逐项相同，见 `scratch_merge_matches_the_old_implementation`。
    fn merge_blocks_reference(rects: &[Rect]) -> Vec<Rect> {
        if rects.len() <= 1 {
            return rects.to_vec();
        }
        let mut sorted: Vec<Rect> = rects.to_vec();
        sorted.sort_by_key(|r| (r.y, r.h, r.x));
        let mut rowband: Vec<Rect> = Vec::with_capacity(sorted.len());
        for r in sorted {
            match rowband
                .iter_mut()
                .find(|m| m.y == r.y && m.h == r.h && r.x <= m.right() + 1 && m.x <= r.right() + 1)
            {
                Some(m) => {
                    let left = m.x.min(r.x);
                    let right = m.right().max(r.right());
                    m.x = left;
                    m.w = (right - left) as u32;
                }
                None => rowband.push(r),
            }
        }
        rowband.sort_by_key(|r| (r.y, r.x));
        let mut out: Vec<Rect> = Vec::with_capacity(rowband.len());
        for r in rowband {
            match out.last_mut() {
                Some(m) if m.x == r.x && m.w == r.w && m.y + m.h as i32 == r.y => {
                    m.h += r.h;
                }
                _ => out.push(r),
            }
        }
        out
    }

    /// xorshift64：测试里要可复现的乱序输入。
    fn next_rand(state: &mut u64) -> u64 {
        let mut x = *state;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *state = x;
        x
    }

    #[test]
    fn scratch_merge_matches_the_old_implementation() {
        let mut scratch = RectScratch::default();
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        for case in 0..128 {
            let n = (next_rand(&mut seed) % 48) as usize;
            let mut input = Vec::with_capacity(n);
            for _ in 0..n {
                let x = ((next_rand(&mut seed) % 6) * 16) as i32;
                let y = ((next_rand(&mut seed) % 6) * 16) as i32;
                let w = 16 * (1 + (next_rand(&mut seed) % 2) as u32);
                let h = 16 * (1 + (next_rand(&mut seed) % 2) as u32);
                input.push(Rect::new(x, y, w, h));
            }
            scratch.merge_from(&input);
            assert_eq!(
                scratch.merged(),
                merge_blocks_reference(&input).as_slice(),
                "case {case} input={input:?}"
            );
        }
    }

    #[test]
    fn scratch_diff_matches_the_free_functions() {
        let a = frame(64, 64, 0);
        let mut b = frame(64, 64, 0);
        for x in 0..8usize {
            b.data[16 * b.stride + x] = 9;
            b.data[32 * b.stride + 32 + x] = 9;
        }
        let mut scratch = RectScratch::default();
        scratch.diff(&a, &b, 16);
        assert_eq!(scratch.blocks(), diff_blocks(&a, &b, 16).as_slice());
        scratch.merge();
        assert_eq!(scratch.merged(), merge_blocks(scratch.blocks()).as_slice());
    }

    #[test]
    fn merge_reuses_buffers_instead_of_allocating() {
        let mut input = Vec::new();
        for y in 0..8i32 {
            for x in 0..32i32 {
                input.push(Rect::new(x * 16, y * 16, 16, 16));
            }
        }
        let mut scratch = RectScratch::default();
        let (warm, _) = crate::test_alloc::count_allocs(|| scratch.merge_from(&input));
        let caps = scratch.capacities();
        let (again, _) = crate::test_alloc::count_allocs(|| scratch.merge_from(&input));
        assert!(warm > 0, "the counter must see the first call's allocations");
        assert_eq!(again, 0, "reusing the scratch must not allocate again");
        assert_eq!(scratch.capacities(), caps, "capacities must not grow");
        assert_eq!(scratch.merged().len(), 1);
        assert_eq!(scratch.merged()[0], Rect::new(0, 0, 512, 128));
        // 实测数字，配合 `cargo test -- --nocapture` 看。
        println!(
            "merge_reuse blocks={} first_allocs={warm} again_allocs={again} caps={caps:?}",
            input.len()
        );
    }

    #[test]
    fn full_1080p_frame_change_reuses_buffers() {
        // 真实规模：整屏变化时 diff 的输出是 16 px 块组成的 8160 项列表。
        let a = frame(1920, 1080, 0);
        let mut b = frame(1920, 1080, 0);
        b.data.fill(0x20);
        let mut scratch = RectScratch::default();
        let (first, _) = crate::test_alloc::count_allocs(|| {
            scratch.diff(&a, &b, 16);
            scratch.merge();
        });
        let caps = scratch.capacities();
        let (again, _) = crate::test_alloc::count_allocs(|| {
            scratch.diff(&a, &b, 16);
            scratch.merge();
        });
        assert_eq!(scratch.blocks().len(), 120 * 68);
        assert_eq!(scratch.merged().len(), 1);
        assert!(first > 0, "the counter must see the first full frame");
        assert_eq!(again, 0, "a warm full frame must not allocate");
        assert_eq!(scratch.capacities(), caps);
        // 实测数字，配合 `cargo test -- --nocapture` 看。
        println!(
            "full_frame_reuse blocks={} first_allocs={first} again_allocs={again} caps={caps:?}",
            scratch.blocks().len()
        );
    }

    #[test]
    fn frame_path_reuses_buffers_instead_of_allocating() {
        let a = frame(256, 256, 0);
        let mut b = frame(256, 256, 0);
        for (x, y) in [(0usize, 0usize), (64, 64), (128, 16), (240, 240)] {
            for i in 0..8usize {
                b.data[y * b.stride + x * 4 + i] = 9;
            }
        }
        let mut scratch = RectScratch::default();
        let (warm, _) = crate::test_alloc::count_allocs(|| {
            scratch.diff(&a, &b, 16);
            scratch.merge();
        });
        let caps = scratch.capacities();
        let (again, _) = crate::test_alloc::count_allocs(|| {
            scratch.diff(&a, &b, 16);
            scratch.merge();
        });
        assert!(warm > 0, "the counter must see the first frame's allocations");
        assert_eq!(again, 0, "a warm frame must not allocate");
        assert_eq!(scratch.capacities(), caps);
        assert_eq!(scratch.blocks().len(), 4);
        assert_eq!(scratch.merged().len(), 4);
        // 实测数字，配合 `cargo test -- --nocapture` 看。
        println!(
            "frame_reuse size={}x{} first_allocs={warm} again_allocs={again} caps={caps:?}",
            a.w, a.h
        );
    }

    #[test]
    fn nearest_scale_hits_corners() {
        let mut src = frame(4, 4, 0);
        src.data[0] = 10;
        src.data[3] = 20;
        let last = 3 * src.stride + 3 * 4;
        src.data[last] = 30;
        let mut dst = frame(8, 8, 0);
        scale_bgra(&src, &mut dst, ScaleMode::Nearest);
        assert_eq!(dst.data[0], 10);
        assert_eq!(dst.data[3], 20);
        let dlast = 7 * dst.stride + 7 * 4;
        assert_eq!(dst.data[dlast], 30);
    }

    #[test]
    fn bilinear_scale_is_smooth() {
        let mut src = frame(2, 2, 0);
        for p in src.data.iter_mut() {
            *p = 0;
        }
        // 左上角黑、其他全白 → 中间像素应落在两者之间。
        for y in 0..2 {
            for x in 0..2 {
                if x == 0 && y == 0 {
                    continue;
                }
                let o = y * src.stride + x * 4;
                src.data[o] = 200;
                src.data[o + 1] = 200;
                src.data[o + 2] = 200;
            }
        }
        let mut dst = frame(4, 4, 0);
        scale_bgra(&src, &mut dst, ScaleMode::Bilinear);
        let mid = dst.data[dst.stride + 4];
        assert!(mid > 0 && mid < 200, "mid={mid}");
    }

    #[test]
    fn fallback_logs_and_uses_gdi() {
        // 探测必定失败，open_with 必须走回退分支（回到 GDI 打开路径）。
        let cfg = CaptureCfg {
            backend: CaptureBackend::Auto,
            ..CaptureCfg::default()
        };
        let r = open_with(&cfg, || {
            Err(crate::error::ServerError::Unsupported(
                "probe failed".into(),
            ))
        });
        match r {
            Ok(src) => assert_eq!(src.backend(), "gdi"),
            Err(e) => {
                // 非 Windows 上 GDI 也不可用，此时错误必须来自 GDI 而不是探测。
                #[cfg(not(windows))]
                assert!(matches!(e, crate::error::ServerError::Unsupported(_)));
                #[cfg(windows)]
                panic!("gdi open failed on windows: {e}");
            }
        }
    }

    /// 单测用的假后端：`fails` 次内连续失败，之后成功。
    struct FakeSrc {
        name: &'static str,
        fails: u32,
        size: Size,
    }

    impl FrameSource for FakeSrc {
        fn size(&self) -> Size {
            self.size
        }

        fn capture(&mut self, _dst: &mut Frame) -> Result<Captured> {
            if self.fails > 0 {
                self.fails -= 1;
                return Err(crate::error::ServerError::Capture(format!(
                    "{} failed: err=6",
                    self.name
                )));
            }
            Ok(Captured::Unknown)
        }

        fn backend(&self) -> &'static str {
            self.name
        }
    }

    fn fake(name: &'static str, fails: u32) -> Box<dyn FrameSource> {
        Box::new(FakeSrc {
            name,
            fails,
            size: Size::new(8, 8),
        })
    }

    #[test]
    fn switch_policy_counts_consecutive_failures() {
        let mut sw = CompositeSwitch::new();
        for _ in 1..SWITCH_AFTER {
            assert_eq!(sw.note_err(), SwitchAction::Retry);
        }
        assert_eq!(sw.note_err(), SwitchAction::Switch);
        assert!(sw.switched());
        // 切换后重置计数：合成式自己从 0 开始数。
        assert_eq!(sw.streak(), 0);
        assert_eq!(sw.note_err(), SwitchAction::Retry);
        // 成功清零。
        sw.note_ok();
        assert_eq!(sw.streak(), 0);
        assert!(!sw.gave_up());
    }

    #[test]
    fn switch_policy_gives_up_once_after_composite_keeps_failing() {
        let mut sw = CompositeSwitch::new();
        for _ in 0..SWITCH_AFTER {
            sw.note_err();
        }
        assert!(sw.switched());
        let mut gave_up = 0;
        for _ in 0..SWITCH_GIVEUP_AFTER + 5 {
            if sw.note_err() == SwitchAction::GiveUp {
                gave_up += 1;
            }
        }
        assert_eq!(gave_up, 1, "放弃只报一次，不能每帧刷日志");
        assert!(sw.gave_up());
    }

    #[test]
    fn grab_switches_to_composite_and_keeps_producing_frames() {
        let mut src = fake("gdi", u32::MAX);
        let mut sw = CompositeSwitch::new();
        let mut f = frame(8, 8, 0);
        let mut switched_to = None;
        let mut ok = 0;
        for i in 0..SWITCH_AFTER {
            let g = grab_with(
                &mut src,
                &mut sw,
                || Ok(fake("gdi-composite", 0)),
                &mut f,
            );
            if i + 1 < SWITCH_AFTER {
                assert!(g.outcome.is_err(), "阈值前不该换后端");
                assert!(g.switched_to.is_none());
            }
            if let Some(n) = g.switched_to {
                switched_to = Some(n);
            }
            if g.outcome.is_ok() {
                ok += 1;
            }
        }
        assert_eq!(switched_to, Some("gdi-composite"));
        assert_eq!(src.backend(), "gdi-composite", "src 必须被就地换掉");
        assert_eq!(ok, 1, "切换那一帧就要出真帧，不是错一帧再等下一轮");
    }

    #[test]
    fn grab_marks_give_up_when_composition_cannot_open() {
        let mut src = fake("gdi", u32::MAX);
        let mut sw = CompositeSwitch::new();
        let mut f = frame(8, 8, 0);
        for _ in 0..SWITCH_AFTER {
            let g = grab_with(
                &mut src,
                &mut sw,
                || {
                    Err(crate::error::ServerError::Unsupported(
                        "window composition requires Windows".into(),
                    ))
                },
                &mut f,
            );
            assert!(g.switched_to.is_none());
            assert!(g.outcome.is_err());
        }
        assert!(sw.gave_up(), "建不出合成后端就直接放弃，不要每帧重开");
        assert_eq!(src.backend(), "gdi", "换不过去时必须保留原后端继续重试");
    }

    #[test]
    fn hub_starts_and_stops_with_subscribers() {
        let cfg = CaptureCfg {
            backend: CaptureBackend::Gdi,
            ..CaptureCfg::default()
        };
        let Ok(hub) = Hub::open(&cfg, Arc::new(AtomicBool::new(false))) else {
            // 无 Windows 时不测线程行为。
            return;
        };
        assert_eq!(hub.size().w, hub.size().w);
        assert_eq!(hub.backend(), "gdi");
        assert_eq!(hub.subscribers(), 0);
        {
            let _sub = hub.subscribe();
            assert_eq!(hub.subscribers(), 1);
        }
        assert_eq!(hub.subscribers(), 0);
        hub.stop();
    }
}
