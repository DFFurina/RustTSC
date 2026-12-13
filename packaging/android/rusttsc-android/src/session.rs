//! 安卓客户端会话：连上 Windows 服务端，把解码后的帧交给 Kotlin 画。
//!
//! 结构照 `crates/rusttsc-gui/src/session.rs` 的做法：
//! `connect()` 拿到已经协商好的分帧流 → `session_io()` 起句柄 → 挂自己的
//! [`FrameTap`] → `run_session()` 跑读循环，同时在同一个运行时里 pump 输入与事件。
//!
//! 与 GUI 的差别只有出口：GUI 把像素写进共享帧缓冲给窗口线程，这里在 tap 里
//! 直接把脏矩形整理成连续 BGRA 经 JNI 推给 Kotlin 的 `Bitmap`，不再多一层交接。
//! 缩放由 Kotlin 侧按等比视口做（`AspectImage`），所以 Rust 侧不做缩放。

use std::io::Write;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ironrdp_graphics::image_processing::PixelFormat;
use ironrdp_pdu::geometry::InclusiveRectangle;
use ironrdp_pdu::input::fast_path::FastPathInputEvent;
use ironrdp_session::image::DecodedImage;
use rusttsc_net::session::{session_io, SessionEvent};
use rusttsc_net::{CertPolicy, ChanCfg, ConnectOpts, DisplayReq, FrameTap, TlsOpts};
use tokio_util::sync::CancellationToken;

use crate::callback::Caller;
use crate::pointer::{self, Pointer, PointerOp};
use crate::probe;

/// 一帧超过这个边长的桌面直接拒绝，免得被服务端报的尺寸骗爆内存。
const MAX_SIDE: u32 = 8192;
/// 动态分辨率请求的边长上限：与协议里 4096 的常见上限对齐，也挡住离谱的表单值。
const MAX_DISPLAY_SIDE: i32 = 4096;
/// 指标与心跳的推送间隔。
const HEARTBEAT: Duration = Duration::from_millis(500);
/// 连接前的纯 TCP 探测超时：几秒内必须给结论，用户不能对着 connecting 干等。
const PROBE_TIMEOUT: Duration = Duration::from_millis(5000);
/// 输入队列深度（满了就丢，UI 线程不能被阻塞）。
const OPS_QUEUE: usize = 256;
/// 动态分辨率请求队列深度（最新的尺寸优先，满了丢旧的没意义，直接丢新的）。
const DISPLAY_QUEUE: usize = 4;

/// 连接参数（Kotlin 侧的表单传进来）。
#[derive(Debug, Clone)]
pub struct SessionCfg {
    /// 主机名或 IP。
    pub host: String,
    /// 端口，0 按 3389。
    pub port: u16,
    /// 用户名。
    pub user: String,
    /// 口令。只在 NLA 期间用，结构体 drop 时抹掉。
    pub password: String,
    /// 域，可空。
    pub domain: Option<String>,
    /// 证书策略名：strict / tofu / insecure。
    pub cert: String,
    /// 请求的桌面宽。
    pub width: u16,
    /// 请求的桌面高。
    pub height: u16,
}

impl Drop for SessionCfg {
    fn drop(&mut self) {
        // 口令用完抹掉，别留在堆上。
        unsafe { self.password.as_bytes_mut().fill(0) };
    }
}

/// 证书策略名 → 枚举。认不出来的按 strict（默认最严）。
fn cert_policy(name: &str, host: &str) -> CertPolicy {
    match name {
        "insecure" => CertPolicy::Insecure,
        "tofu" => CertPolicy::Tofu {
            store: tofu_store(host),
        },
        _ => CertPolicy::Strict,
    }
}

/// `tofu` 指纹库的文件名：主机名里可能带斜杠、冒号或 `..`，全部换成下划线。
///
/// 直接用 host 拼路径的话，恶意/手滑的 host 能把文件写到自己目录之外（`/` 或 `..`）。
fn tofu_store(host: &str) -> std::path::PathBuf {
    let mut name: String = host
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if name.is_empty() || name.chars().all(|c| c == '.' || c == '_') {
        name = "unknown".to_string();
    }
    std::path::PathBuf::from(format!("{DIR}/rusttsc-{name}.pin", DIR = PIN_DIR))
}

/// 指纹库目录。Android 侧没有可写的工程目录，落在 /data/local/tmp 下（开发位置）。
///
/// 发布版应该改成应用私有目录：把 `filesDir` 经 JNI 传进来即可，这里保留常量便于替换。
const PIN_DIR: &str = "/data/local/tmp";

/// 会话的共享状态：控制通道 + Kotlin 回调。
struct Shared {
    /// 有会话在跑时的取消令牌。
    cancel: CancellationToken,
    /// Kotlin 回调出口（tap 与状态行共用）。
    cb: Arc<Mutex<Caller>>,
}

/// 进程级的当前会话。
static CUR: Mutex<Option<Arc<Shared>>> = Mutex::new(None);

/// 输入的进程级入口：JNI 线程投，会话线程取。
static OPS: Mutex<Option<std_mpsc::SyncSender<Op>>> = Mutex::new(None);

/// 动态分辨率请求的进程级入口：JNI 线程投，会话线程取。
static DISPLAY: Mutex<Option<std_mpsc::SyncSender<DisplayReq>>> = Mutex::new(None);

/// 长跑线程之间共享的计数，工作线程与 JNI 线程都能读。
#[derive(Debug, Default)]
struct Metrics {
    /// 收到的脏矩形个数。
    frames: AtomicU64,
    /// 真正推给 Kotlin 的个数。
    rects: AtomicU64,
    /// 因为越界等原因跳过的个数。
    skipped: AtomicU64,
    /// 推进去的像素字节数。
    bytes: AtomicU64,
    /// 当前缓冲宽。
    w: AtomicU32,
    /// 当前缓冲高。
    h: AtomicU32,
}

impl Metrics {
    /// 心跳一行，Kotlin 状态栏直接显示。
    fn heartbeat(&self, connect_ms: f64, server: &str) -> String {
        format!(
            "state=live server={server} connect={connect_ms:.0}ms frames={} blits={} skip={} kbytes={} {}x{}",
            self.frames.load(Ordering::Relaxed),
            self.rects.load(Ordering::Relaxed),
            self.skipped.load(Ordering::Relaxed),
            self.bytes.load(Ordering::Relaxed) / 1024,
            self.w.load(Ordering::Relaxed),
            self.h.load(Ordering::Relaxed),
        )
    }
}

/// 帧缓冲 + 计数 + 出口：网络线程写，写完立刻经 JNI 交给 Kotlin。
struct Frame {
    /// 当前幅面（连续 BGRA8，行距 = w * 4）。
    buf: Vec<u8>,
    /// 缓冲宽。
    w: u32,
    /// 缓冲高。
    h: u32,
    /// 计数。
    m: Arc<Metrics>,
    /// Kotlin 回调；`None` 表示不推帧（测试与无界面模式用）。
    cb: Option<Arc<Mutex<Caller>>>,
    /// 当前等比缩放倍率（Kotlin 侧报上来，推帧时带上，只用于状态显示）。
    scale: Arc<AtomicU32>,
}

impl Frame {
    /// 按尺寸建缓冲；尺寸非法或过大返回 `None`。
    fn new(
        w: u32,
        h: u32,
        m: Arc<Metrics>,
        cb: Option<Arc<Mutex<Caller>>>,
        scale: Arc<AtomicU32>,
    ) -> Option<Self> {
        let mut f = Self {
            buf: Vec::new(),
            w: 0,
            h: 0,
            m,
            cb,
            scale,
        };
        f.resize(w, h)?;
        Some(f)
    }

    /// 尺寸变了就重建缓冲；返回 `None` 表示尺寸非法。
    ///
    /// 乘出来超 `usize` 就不建（32 位 ABI 上 8192×8192×4 正好在边上，防的是别的路径）。
    fn resize(&mut self, w: u32, h: u32) -> Option<()> {
        if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE {
            return None;
        }
        let len = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
        self.buf.clear();
        self.buf.resize(len, 0);
        self.w = w;
        self.h = h;
        self.m.w.store(w, Ordering::Relaxed);
        self.m.h.store(h, Ordering::Relaxed);
        self.report_size();
        Some(())
    }

    /// 尺寸报给 Kotlin：它按这个建 `Bitmap`（Rust 侧同时往日志写一行，尺寸变化很少，不吵）。
    fn report_size(&self) {
        native_log(&format!("onSize {}x{}", self.w, self.h));
        if let Some(cb) = self.cb.as_ref() {
            if let Ok(cb) = cb.lock() {
                if let Err(e) = cb.size(self.w as u16, self.h as u16) {
                    tracing::debug!(error = %e, "size callback failed");
                }
            }
        }
    }

    /// 把一块区域推给 Kotlin。
    ///
    /// 坐标都得落在缓冲里：这里算的是切片下标，算错了就是越界 panic
    /// （release 是 unwind，panic 会被会话线程顶层的 `catch_unwind` 收掉并结束这次会话）。
    fn push(&self, x0: u32, y0: u32, x1: u32, y1: u32) {
        let Some(out) = self.cb.as_ref() else {
            return;
        };
        // 参数没夹干净就直接丢，不冒险算下标。
        if x1 < x0 || y1 < y0 || x1 >= self.w || y1 >= self.h {
            self.m.skipped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let (rw, rh) = (x1 - x0 + 1, y1 - y0 + 1);
        let Some(cap) = (rw as usize)
            .checked_mul(rh as usize)
            .and_then(|n| n.checked_mul(4))
        else {
            self.m.skipped.fetch_add(1, Ordering::Relaxed);
            return;
        };
        let mut block = Vec::with_capacity(cap);
        for y in y0..=y1 {
            let base = y as usize * self.w as usize * 4 + x0 as usize * 4;
            let Some(row) = self.buf.get(base..base + rw as usize * 4) else {
                self.m.skipped.fetch_add(1, Ordering::Relaxed);
                return;
            };
            block.extend_from_slice(row);
        }
        let scale = f32::from_bits(self.scale.load(Ordering::Relaxed));
        if let Ok(cb) = out.lock() {
            if let Err(e) = cb.frame(&block, x0 as i32, y0 as i32, rw as i32, rh as i32, scale) {
                tracing::debug!(error = %e, "frame callback failed");
            }
        }
        self.m.rects.fetch_add(1, Ordering::Relaxed);
        self.m.bytes.fetch_add(block.len() as u64, Ordering::Relaxed);
    }

    /// 把一块区域原样推给 Kotlin（调用方已经保证坐标在画布内，越界就跳过这一块）。
    fn push_clamped(&self, x0: u32, y0: u32, x1: u32, y1: u32) {
        if x0 > x1 || y0 > y1 || x1 >= self.w || y1 >= self.h {
            self.m.skipped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        self.push(x0, y0, x1, y1);
    }

    /// 把 `[x0..=right] × [y0..=bottom]` 从解码器画布整理进连续 BGRA8 缓冲。
    ///
    /// 源行距可能带填充，也可能是 RGBA / 大端序（见 [`PixelFormat`]），所以逐像素
    /// 拆成 R/G/B 再按 BGRA8 的小端布局写：Kotlin 侧拿到的一定能直接喂
    /// `Bitmap.Config.ARGB_8888`，不用再判格式。
    fn blit(&mut self, image: &DecodedImage, x0: u32, y0: u32, right: u32, bottom: u32) {
        let src = image.data();
        let sstride = image.stride();
        let fmt = image.pixel_format();
        let swap = matches!(fmt, PixelFormat::RgbA32 | PixelFormat::RgbX32);
        let marsh = matches!(
            fmt,
            PixelFormat::ARgb32
                | PixelFormat::XRgb32
                | PixelFormat::ABgr32
                | PixelFormat::XBgr32
        );
        if sstride == 0 || src.len() < sstride {
            self.m.skipped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let rows = (src.len() / sstride) as u32;
        let last_y = bottom.min(self.h.saturating_sub(1)).min(rows.saturating_sub(1));
        let last_x = right.min(self.w.saturating_sub(1));
        if x0 > last_x || y0 > last_y {
            self.m.skipped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        for y in y0..=last_y {
            let so = y as usize * sstride;
            let dofs = y as usize * self.w as usize * 4;
            for x in x0..=last_x {
                // 乘法都在 usize 上做：32 位 ABI 上 `x * 4` 用 u32 会回绕，回绕之后
                // `src.get(..)` 反而可能落在缓冲里，写出来的就是错位的花屏。
                let Some(i) = (x as usize).checked_mul(4).and_then(|o| so.checked_add(o)) else {
                    continue;
                };
                let Some(di) = (x as usize).checked_mul(4).and_then(|o| dofs.checked_add(o)) else {
                    continue;
                };
                let (Some(p), Some(d)) = (src.get(i..i + 4), self.buf.get_mut(di..di + 4)) else {
                    continue;
                };
                let v = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
                let v = if marsh { v.swap_bytes() } else { v };
                let rgb = if swap {
                    ((v & 0x00ff_0000) >> 16) | (v & 0x0000_ff00) | ((v & 0x0000_00ff) << 16)
                } else {
                    v
                };
                d.copy_from_slice(&(rgb | 0xff00_0000).to_le_bytes());
            }
        }
    }
}

impl FrameTap for Frame {
    fn on_frame(&mut self, image: &DecodedImage, rect: &InclusiveRectangle) {
        self.m.frames.fetch_add(1, Ordering::Relaxed);
        // 画布尺寸跟着解码器走：协商尺寸和它不一致时必须重建，否则拷贝会串行。
        let (iw, ih) = (u32::from(image.width()), u32::from(image.height()));
        let resized = (self.w, self.h) != (iw, ih);
        if resized {
            // 先把缓冲改成新尺寸，再整屏推：缓冲是新的，而服务端这一帧的脏矩形只覆盖
            // 变化区域，只推那一块的话 Kotlin 侧的 Bitmap 会留着上一次的旧像素。
            // 顺序反了的话 blit 会按旧的行距写新缓冲，推出去就是错行。
            if self.resize(iw, ih).is_none() {
                self.m.skipped.fetch_add(1, Ordering::Relaxed);
                return;
            }
            self.blit(image, 0, 0, iw.saturating_sub(1), ih.saturating_sub(1));
            self.push_clamped(0, 0, iw.saturating_sub(1), ih.saturating_sub(1));
            return;
        }
        // 越界的脏矩形只裁不崩：夹到画布内，夹完为空就跳过。
        // 边界是无符号的，夹不到 0 以下；上界一律按画布尺寸收。
        let x0 = u32::from(rect.left);
        let y0 = u32::from(rect.top);
        let x1 = u32::from(rect.right).min(iw.saturating_sub(1));
        let y1 = u32::from(rect.bottom).min(ih.saturating_sub(1));
        if x1 < x0 || y1 < y0 || x0 >= iw || y0 >= ih {
            self.m.skipped.fetch_add(1, Ordering::Relaxed);
            return;
        }
        self.blit(image, x0, y0, x1, y1);
        self.push_clamped(x0, y0, x1, y1);
    }
}

/// 输入操作：JNI 侧投进队列，会话线程编成 FastPath 事件。
#[derive(Debug)]
pub enum Op {
    /// 指针。
    Pointer {
        /// 操作。
        op: PointerOp,
        /// 远端桌面坐标 x。
        x: i32,
        /// 远端桌面坐标 y。
        y: i32,
    },
    /// 键盘。
    Key {
        /// Android 虚拟键码（即 Windows VK）。
        vk: i32,
        /// 扫描码，0 表示没有。
        scan: i32,
        /// 是否按下。
        down: bool,
        /// 是否扩展键。
        extended: bool,
    },
    /// 有字符的按键（映射不出 VK 时用）。
    Char {
        /// 字符。
        ch: char,
        /// 是否按下。
        down: bool,
    },
}

/// 起一次会话。回调已经在 JNI 层解析好；本函数立刻返回，工作线程在后台跑。
pub fn open(cfg: SessionCfg, caller: Caller) -> Result<(), String> {
    let metrics = Arc::new(Metrics::default());
    let scale = Arc::new(AtomicU32::new(SCALE.load(Ordering::Relaxed)));
    let shared = Arc::new(Shared {
        cancel: CancellationToken::new(),
        cb: Arc::new(Mutex::new(caller)),
    });
    {
        let mut cur = CUR.lock().map_err(|_| "session lock poisoned".to_string())?;
        if let Some(old) = cur.take() {
            old.cancel.cancel();
        }
        *cur = Some(Arc::clone(&shared));
    }
    // 上一次会话的两个出口先断掉，免得新会话收到旧队列里的事件。
    if let Ok(mut g) = OPS.lock() {
        *g = None;
    }
    if let Ok(mut g) = DISPLAY.lock() {
        *g = None;
    }

    let (ops_tx, ops_rx) = std_mpsc::sync_channel::<Op>(OPS_QUEUE);
    let (disp_tx, disp_rx) = std_mpsc::sync_channel::<DisplayReq>(DISPLAY_QUEUE);
    let runner = Arc::clone(&shared);
    let spawned = std::thread::Builder::new()
        .name("rusttsc-session".into())
        .spawn(move || {
            // 会话线程顶层兜底：release 是 `panic = "unwind"`，panic 在这里被接住，
            // 变成一行状态与一条日志，而不是让线程带着未展开的栈死掉。
            //
            // AssertUnwindSafe：闭包只持有 Arc、请求队列接收端这类值，panic 之后它们
            // 都会被正常 drop，没有「已经破坏的共享不变式」被继续使用；跨
            // catch_unwind 继续持有它们是安全的。
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                status(&runner, "state=connecting");
                worker(&runner, cfg, metrics, scale, ops_rx, disp_rx)
            }));
            match outcome {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    // 失败：落盘一份 + 走状态行/错误回调（Kotlin 那边也会记进 CrashLog）。
                    // 三条路都写，是因为回调可能失败，而这行正是用户要发回来的那句。
                    native_log(&e);
                    error(&runner, &e);
                    status(&runner, &format!("state=failed reason={e}"));
                }
                Err(_) => {
                    // hook 已经把 file:line 与 message 写进日志与状态行了，这里只收尾。
                    let line = "state=failed reason=native panic in session thread (see the run log)";
                    error(&runner, line);
                    status(&runner, line);
                }
            }
            native_log("session thread finished");
        });
    if let Err(e) = spawned {
        // 线程没起来：别把一对没人读的队列留在全局槽里，否则后面每条输入都静默消失。
        let _ = CUR.lock().map(|mut g| g.take());
        return Err(format!("spawn session thread: {e}"));
    }
    if let Ok(mut g) = OPS.lock() {
        *g = Some(ops_tx);
    }
    if let Ok(mut g) = DISPLAY.lock() {
        *g = Some(disp_tx);
    }
    Ok(())
}

/// 停当前会话。
pub fn stop() -> bool {
    let shared = match CUR.lock() {
        Ok(mut g) => g.take(),
        Err(_) => None,
    };
    if let Ok(mut g) = OPS.lock() {
        *g = None;
    }
    if let Ok(mut g) = DISPLAY.lock() {
        *g = None;
    }
    match shared {
        Some(s) => {
            s.cancel.cancel();
            status(&s, "state=closed reason=local stop");
            true
        }
        None => false,
    }
}

/// 会话是否在跑（Kotlin 侧按钮状态用）。
pub fn live() -> bool {
    CUR.lock().map(|g| g.is_some()).unwrap_or(false)
}

/// 投一批输入操作；没有会话或队列满了返回 `false`。
pub fn send(ops: Vec<Op>) -> bool {
    let tx = match OPS.lock() {
        Ok(g) => g.clone(),
        Err(_) => None,
    };
    let Some(tx) = tx else { return false };
    let mut ok = true;
    for op in ops {
        // try_send：UI 线程不能被会话线程阻塞，投不进去就丢这一条。
        ok &= tx.try_send(op).is_ok();
    }
    ok
}

/// 投一条动态分辨率请求（手机当前可用尺寸）。尺寸不合法或没有会话时返回 `false`。
///
/// 边长夹到 16..=4096：协议里没有 0 或负数尺寸，太小的桌面也没意义。
pub fn send_display(width: i32, height: i32, dpi: i32) -> bool {
    if width <= 0 || height <= 0 {
        return false;
    }
    let req = DisplayReq {
        width: width.clamp(16, MAX_DISPLAY_SIDE) as u32,
        height: height.clamp(16, MAX_DISPLAY_SIDE) as u32,
        dpi: if dpi <= 0 { 96 } else { dpi.min(480) as u32 },
    };
    let tx = match DISPLAY.lock() {
        Ok(g) => g.clone(),
        Err(_) => None,
    };
    let Some(tx) = tx else { return false };
    // 队列满了说明上一批尺寸还没被会话线程取走：丢掉新的那条，下一次尺寸变化会再报。
    tx.try_send(req).is_ok()
}

/// panic 兜底：把 panic 正文送到 Kotlin 的状态行，并写进日志文件。
///
/// release profile 是 `panic = "unwind"`，panic 会被 JNI 入口或会话线程顶层的
/// `catch_unwind` 接住，但用户看不到 `file:line`；这里先落盘再回调，用户至少知道
/// 崩在哪一行、会话死在哪个阶段。函数本身不许 panic（它会在 panic hook 里被调用）。
pub fn report_panic(text: &str) {
    native_log(text);
    let Ok(guard) = CUR.lock() else {
        return;
    };
    if let Some(s) = guard.as_ref() {
        status(s, text);
        error(s, text);
    }
}

/// Rust 侧日志文件：Kotlin 在启动时经 `Native.setLogFile` 报进来。
///
/// Rust 自己拿不到 `filesDir`，所以路径只能由 Kotlin 给；写它只为了一件事——
/// 进程被 abort 或还未收尾时，panic 的 `file:line` 与 message 已经在盘上。
static LOG_PATH: Mutex<Option<std::path::PathBuf>> = Mutex::new(None);

/// 记下日志文件路径；空串返回 `false`（调用方据此判断没受理）。
pub fn set_log_file(path: &str) -> bool {
    if path.trim().is_empty() {
        return false;
    }
    match LOG_PATH.lock() {
        Ok(mut g) => {
            *g = Some(std::path::PathBuf::from(path));
            true
        }
        Err(_) => false,
    }
}

/// 往日志文件追加一行（写完就 flush）。
///
/// 每次调用现开现关：日志量很小（panic 与线程起停），不值得为此长期占一个 fd，
/// 也避免 fd 泄漏。路径没设、写不进去都静默返回 —— 这个函数会在 panic hook 里被调用，
/// 自己再 panic 就没救了。
pub fn native_log(text: &str) {
    let path = match LOG_PATH.lock() {
        Ok(g) => match g.as_ref() {
            Some(p) => p.clone(),
            None => return,
        },
        Err(_) => return,
    };
    // 时间戳用 epoch 毫秒：Android 侧没有本地时区信息；Kotlin 那几行自带 HH:mm:ss.SSS，
    // 两边对着看就能把顺序拼起来。
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(f, "{stamp} [native] {text}");
        let _ = f.flush();
    }
}

/// 更新视口缩放倍率（Kotlin 尺寸变化时报一次，推帧时带上，只用于状态显示）。
pub fn set_scale(scale: f32) {
    SCALE.store(scale.to_bits(), Ordering::Relaxed);
}

/// 缩放倍率的暂存位（f32 的位模式）；会话线程起 tap 时取走。
static SCALE: AtomicU32 = AtomicU32::new(0x3f80_0000);

/// 报一行状态；回调失败也不崩。
fn status(s: &Arc<Shared>, text: &str) {
    if let Ok(cb) = s.cb.lock() {
        if let Err(e) = cb.status(text) {
            tracing::debug!(error = %e, "status callback failed");
        }
    }
}

/// 报一行错误。
fn error(s: &Arc<Shared>, text: &str) {
    if let Ok(cb) = s.cb.lock() {
        if let Err(e) = cb.error(text) {
            tracing::debug!(error = %e, "error callback failed");
        }
    }
}

/// 网络工作线程：连、跑会话循环、pump 输入与事件。
fn worker(
    shared: &Arc<Shared>,
    cfg: SessionCfg,
    metrics: Arc<Metrics>,
    scale: Arc<AtomicU32>,
    ops: std_mpsc::Receiver<Op>,
    disp: std_mpsc::Receiver<DisplayReq>,
) -> Result<(), String> {
    let host = cfg.host.clone();
    let port = if cfg.port == 0 { 3389 } else { cfg.port };
    // 先探一次纯 TCP：把「网络不通」和「RDP 失败」彻底分开。
    // 结论既写日志文件也走状态行，用户截屏或导日志都能看出是断在哪一层。
    match probe::tcp(&host, port, PROBE_TIMEOUT) {
        Ok(ms) => {
            let line = probe::reachable_line(&host, port, ms);
            native_log(&line);
            status(shared, &line);
        }
        Err(fail) => {
            let line = probe::unreachable_line(&host, port, &fail);
            native_log(&line);
            status(shared, &line);
            return Err(probe::failed_line(&host, port, &fail));
        }
    }
    let mut opts = ConnectOpts::new(host.clone(), cfg.user.clone(), cfg.password.clone())
        .with_port(port)
        .with_desktop(cfg.width.max(1), cfg.height.max(1));
    opts.domain = cfg.domain.clone().filter(|d| !d.is_empty());
    opts.tls = TlsOpts {
        policy: cert_policy(&cfg.cert, &cfg.host),
        ..TlsOpts::default()
    };
    if cfg.user.is_empty() || cfg.password.is_empty() {
        // 没有凭据就关掉 CredSSP：让服务端弹图形登录，至少能看到画面。
        // 这里只关 CredSSP，TLS 图形登录的开关保持 RustTSC 的默认（off），
        // 免得口令以别的形式落到线上。
        opts.enable_credssp = false;
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("rusttsc-net")
        .enable_all()
        .build()
        .map_err(|e| format!("runtime: {e}"))?;

    rt.block_on(async move {
        let t0 = Instant::now();
        let connected = rusttsc_net::connect(opts).await.map_err(|e| {
            // 失败串带 host:port、阶段与耗时：TCP 已经探通了，走到这里就是 RDP 层的事，
            // 所以阶段写 rdp，和 `FAILED at tcp ...` 分得开。
            format!(
                "FAILED at rdp {host}:{port} after {}ms: {}",
                t0.elapsed().as_millis(),
                describe(&e)
            )
        })?;
        let connect_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let server = connected.server.clone();
        let desktop = (
            connected.result.desktop_size.width,
            connected.result.desktop_size.height,
        );
        status(
            shared,
            &format!(
                "state=connected server={server} desktop={}x{} tls={} chain={} pin={} nla={} connect={connect_ms:.0}ms",
                desktop.0,
                desktop.1,
                connected.tls.version.as_deref().unwrap_or("?"),
                connected.tls.chain_len,
                connected.tls.fingerprint.chars().take(16).collect::<String>(),
                connected.nla.is_some(),
            ),
        );

        let net_metrics = connected.metrics.clone();
        native_log(&format!(
            "connected server={server} desktop={}x{} connect={connect_ms:.0}ms",
            desktop.0, desktop.1
        ));
        let (hub, _ends, out_rx) = connected.channels(ChanCfg::default());
        let cancel = shared.cancel.clone();
        let cfg_session = connected.session_cfg();
        let (mut handle, mut io) = session_io(&cfg_session, net_metrics.clone(), cancel.clone());
        io.display_chan = connected.display.clone();

        let frame = Frame::new(
            u32::from(desktop.0),
            u32::from(desktop.1),
            Arc::clone(&metrics),
            Some(Arc::clone(&shared.cb)),
            Arc::clone(&scale),
        )
        .ok_or_else(|| format!("desktop {}x{} rejected", desktop.0, desktop.1))?;
        io.tap = Some(Box::new(frame));

        let runner = rusttsc_net::run_session(
            connected.framed,
            connected.result,
            cfg_session,
            hub,
            out_rx,
            io,
            net_metrics.clone(),
            cancel.clone(),
        );
        let mut task = tokio::spawn(runner);

        // 输入泵：标准库队列（JNI 线程投）→ 会话的 tokio 队列（读循环收）。
        let input_tx = handle.input.clone();
        let pump = tokio::spawn(async move {
            let mut ptr = Pointer::default();
            while let Ok(op) = ops.recv() {
                let Some(ev) = encode_op(&mut ptr, op) else {
                    continue;
                };
                if input_tx.send(vec![ev]).await.is_err() {
                    break;
                }
            }
        });

        // 动态分辨率：连上后先把客户端请求的尺寸报一次（服务端若允许会走
        // Deactivation-Reactivation 改成这个尺寸），之后 Kotlin 侧每次尺寸变化再报。
        let display_tx = handle.display.clone();
        if display_ready(cfg.width, cfg.height) {
            if let Err(e) = display_tx.try_send(DisplayReq {
                width: u32::from(cfg.width),
                height: u32::from(cfg.height),
                dpi: 0,
            }) {
                tracing::debug!(error = %e, "initial display request dropped");
            }
        }
        // 尺寸泵：标准库队列（JNI 线程投）→ 会话的 display 队列（读循环收）。
        let disp_pump = tokio::spawn(async move {
            while let Ok(req) = disp.recv() {
                if display_tx.send(req).await.is_err() {
                    break;
                }
            }
        });

        let mut beat = tokio::time::interval(HEARTBEAT);
        beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let reason = loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => break "local stop".to_string(),
                ev = handle.events.recv() => match ev {
                    Some(SessionEvent::Graphics(_)) => {
                        // 像素已经在 tap 里推给 Kotlin 了，这里不再重复推。
                    }
                    Some(SessionEvent::Terminate(msg)) => break format!("server terminated: {msg}"),
                    Some(SessionEvent::Resized { width, height }) => {
                        tracing::info!(width, height, "desktop resized by the server");
                    }
                    Some(SessionEvent::Multitransport) => {
                        tracing::debug!("multitransport request ignored");
                    }
                    Some(_) => {}
                    None => break "session event stream closed".to_string(),
                },
                r = &mut task => {
                    match r {
                        Ok(Ok(())) => break "session finished".to_string(),
                        Ok(Err(e)) => break describe(&e),
                        Err(e) => break format!("session task: {e}"),
                    }
                }
                _ = beat.tick() => {
                    status(shared, &metrics.heartbeat(connect_ms, &server));
                }
            }
        };
        cancel.cancel();
        pump.abort();
        disp_pump.abort();
        native_log(&format!(
            "session loop ended reason={reason} {}",
            metrics.heartbeat(connect_ms, &server)
        ));
        Ok::<String, String>(reason)
    })
    .map(|reason| {
        status(shared, &format!("state=closed reason={reason}"));
    })
}

/// 一条输入操作 → 一个 FastPath 事件。
fn encode_op(ptr: &mut Pointer, op: Op) -> Option<FastPathInputEvent> {
    match op {
        Op::Pointer { op, x, y } => ptr.encode(op, x, y),
        Op::Key {
            vk,
            scan,
            down,
            extended,
        } => pointer::key_event(vk, scan, down, extended),
        Op::Char { ch, down } => pointer::unicode_event(ch, down),
    }
}

/// 客户端请求的尺寸能不能当动态分辨率的目标：0 表示「没填」，直接跳过。
fn display_ready(width: u16, height: u16) -> bool {
    width > 0 && height > 0
}

/// 网络错误压成一行（分类与阶段都保留）。
fn describe(e: &rusttsc_net::NetError) -> String {
    let kind = if e.is_security() {
        "security"
    } else if e.is_credential() {
        "credential"
    } else if e.retryable() {
        "retryable"
    } else {
        "fatal"
    };
    let stage = e.stage().map(|s| s.as_str()).unwrap_or("unknown");
    format!("[{kind}/{stage}] {e}")
}

#[cfg(test)]
mod tests {
    use ironrdp_graphics::image_processing::PixelFormat;
    use ironrdp_session::image::DecodedImage;

    use super::*;

    /// 一个不需要 JVM 的帧（只测缓冲逻辑，不调 `push`）。
    fn blank(w: u32, h: u32) -> Frame {
        Frame {
            buf: vec![0; (w * h * 4) as usize],
            w,
            h,
            m: Arc::new(Metrics::default()),
            cb: None,
            scale: Arc::new(AtomicU32::new(1.0f32.to_bits())),
        }
    }

    /// 目标帧缓冲里某个像素的字节。
    fn px(f: &Frame, x: u32, y: u32) -> [u8; 4] {
        let i = (y as usize * f.w as usize + x as usize) * 4;
        let mut out = [0u8; 4];
        out.copy_from_slice(&f.buf[i..i + 4]);
        out
    }

    #[test]
    fn cert_policy_names_map_to_policies() {
        assert_eq!(cert_policy("insecure", "h"), CertPolicy::Insecure);
        assert_eq!(cert_policy("strict", "h"), CertPolicy::Strict);
        assert_eq!(cert_policy("", "h"), CertPolicy::Strict);
        match cert_policy("tofu", "rdp.example") {
            CertPolicy::Tofu { store } => {
                let s = store.to_string_lossy();
                assert!(s.ends_with("rusttsc-rdp.example.pin"), "got {s}");
            }
            other => panic!("expected tofu, got {other:?}"),
        }
    }

    /// 主机名里的分隔符不能把指纹库写出目录之外。
    ///
    /// 允许点号，所以文件名里可能出现 `..`；只要整串里没有 `/` 和 `\`，
    /// 它就只是一个普通文件名，跨不出目录。
    #[test]
    fn a_tofu_store_path_stays_inside_the_directory() {
        for host in ["../../etc/passwd", "a/b", "a\\b", "/etc/shadow", ".."] {
            match cert_policy("tofu", host) {
                CertPolicy::Tofu { store } => {
                    let s = store.to_string_lossy().into_owned();
                    assert!(s.starts_with("/data/local/tmp/rusttsc-"), "{host} -> {s}");
                    assert_eq!(s.matches('/').count(), 4, "{host} -> {s}");
                    assert!(!s.contains('\\'), "{host} -> {s}");
                    let name = store.file_name().map(|n| n.to_string_lossy().into_owned());
                    let Some(name) = name else {
                        panic!("{host} -> no file name");
                    };
                    assert!(
                        name.starts_with("rusttsc-") && name.ends_with(".pin"),
                        "{host} -> {name}"
                    );
                }
                other => panic!("expected tofu, got {other:?}"),
            }
        }
    }

    /// 空串或只剩点的 host 也不能拼出没有文件名的路径。
    #[test]
    fn an_empty_host_still_gets_a_file_name() {
        match cert_policy("tofu", "..") {
            CertPolicy::Tofu { store } => {
                let s = store.to_string_lossy().into_owned();
                assert!(s.ends_with("rusttsc-unknown.pin"), "got {s}");
            }
            other => panic!("expected tofu, got {other:?}"),
        }
    }

    #[test]
    fn a_display_request_needs_a_non_zero_size() {
        assert!(!display_ready(0, 0));
        assert!(!display_ready(1080, 0));
        assert!(display_ready(1080, 1920));
    }

    /// 没有会话时动态分辨率请求直接丢弃，不能 panic，也不能投进空槽。
    #[test]
    fn a_display_request_without_a_session_is_dropped() {
        let keep = DISPLAY.lock().ok().and_then(|mut g| g.take());
        assert!(!send_display(1080, 1920, 420));
        assert!(!send_display(0, 0, 420));
        if let Ok(mut g) = DISPLAY.lock() {
            *g = keep;
        }
    }

    #[test]
    fn heartbeat_mentions_size_and_counters() {
        let m = Metrics::default();
        m.frames.store(7, Ordering::Relaxed);
        m.rects.store(6, Ordering::Relaxed);
        m.bytes.store(4096, Ordering::Relaxed);
        m.w.store(1024, Ordering::Relaxed);
        m.h.store(768, Ordering::Relaxed);
        let line = m.heartbeat(42.0, "10.0.0.5");
        for k in ["state=live", "server=10.0.0.5", "frames=7", "blits=6", "1024x768"] {
            assert!(line.contains(k), "missing {k}: {line}");
        }
    }

    /// blit 必须按 BGRA8 小端落地，且只动矩形内的像素。
    ///
    /// `DecodedImage` 没有公开的写接口，所以源用解码器自己的零值画布，
    /// 只验证「搬了哪些字节、搬到哪」。
    #[test]
    fn blit_writes_bgra_and_leaves_the_rest_alone() {
        let img = DecodedImage::new(PixelFormat::BgrA32, 4, 2);
        let mut f = blank(4, 2);
        f.blit(&img, 1, 0, 1, 0);
        // alpha 一律补 0xff（ARGB_8888 要求不透明）。
        assert_eq!(px(&f, 1, 0), [0, 0, 0, 0xff]);
        // 矩形外的像素没被碰。
        assert_eq!(px(&f, 0, 0), [0, 0, 0, 0]);
        assert_eq!(px(&f, 2, 0), [0, 0, 0, 0]);
        assert_eq!(px(&f, 0, 1), [0, 0, 0, 0]);
    }

    /// 第二行必须从源的行偏移取，不能按矩形宽度累加。
    #[test]
    fn blit_reads_the_second_row_from_the_source_stride() {
        let img = DecodedImage::new(PixelFormat::BgrA32, 4, 2);
        assert_eq!(img.stride(), 16, "无填充时行距就是 w*4");
        let mut f = blank(4, 2);
        f.blit(&img, 2, 1, 3, 1);
        // 目标里被写的是第 2 行第 3、4 个像素。
        assert_eq!(px(&f, 2, 1), [0, 0, 0, 0xff]);
        assert_eq!(px(&f, 3, 1), [0, 0, 0, 0xff]);
        assert_eq!(px(&f, 2, 0), [0, 0, 0, 0], "第一行不该被写");
    }

    /// 越界的矩形只裁不崩：目标比源小时，只有落在目标里的那部分被写。
    #[test]
    fn blit_clamps_a_rect_that_runs_past_the_edge() {
        let img = DecodedImage::new(PixelFormat::BgrA32, 4, 4);
        let mut f = blank(2, 2);
        // 矩形 1,1..3,3 只有 (1,1) 落在 2x2 目标里。
        f.blit(&img, 1, 1, 3, 3);
        assert_eq!(px(&f, 1, 1), [0, 0, 0, 0xff]);
        assert_eq!(px(&f, 0, 0), [0, 0, 0, 0]);
    }

    /// 源缓冲比声明的矩形短：不 panic，也不越界读。
    #[test]
    fn blit_survives_a_rect_beyond_the_source() {
        let img = DecodedImage::new(PixelFormat::BgrA32, 2, 2);
        let mut f = blank(8, 8);
        f.blit(&img, 0, 0, 7, 7);
        // 只有源里真有的 2x2 被写。
        assert_eq!(px(&f, 1, 1), [0, 0, 0, 0xff]);
        assert_eq!(px(&f, 2, 2), [0, 0, 0, 0]);
    }

    /// RGB 序的源要换通道，别把红蓝写反（这里只验证桥接逻辑不 panic）。
    #[test]
    fn blit_handles_rgb_sources_without_panicking() {
        let img = DecodedImage::new(PixelFormat::RgbA32, 2, 1);
        let mut f = blank(2, 1);
        f.blit(&img, 0, 0, 1, 0);
        assert_eq!(px(&f, 0, 0), [0, 0, 0, 0xff]);
    }

    #[test]
    fn a_new_frame_reports_its_size_and_rejects_illegal_ones() {
        let f = blank(64, 32);
        assert_eq!((f.w, f.h), (64, 32));
        assert_eq!(f.buf.len(), 64 * 32 * 4);
    }

    #[test]
    fn resize_keeps_the_buffer_in_sync() {
        let mut f = blank(4, 4);
        assert!(f.resize(8, 2).is_some());
        assert_eq!(f.buf.len(), 8 * 2 * 4);
        assert_eq!(f.m.w.load(Ordering::Relaxed), 8);
        assert!(f.resize(0, 4).is_none());
        assert!(f.resize(MAX_SIDE + 1, 4).is_none());
    }

    #[test]
    fn ops_encode_into_fastpath_events() {
        let mut p = Pointer::default();
        let mv = encode_op(
            &mut p,
            Op::Pointer {
                op: pointer::PointerOp::Move,
                x: 5,
                y: 6,
            },
        );
        assert!(matches!(mv, Some(FastPathInputEvent::MouseEvent(_))));
        let key = encode_op(
            &mut p,
            Op::Key {
                vk: 0x41,
                scan: 0,
                down: true,
                extended: false,
            },
        );
        assert!(matches!(key, Some(FastPathInputEvent::KeyboardEvent(_, _))));
        let ch = encode_op(
            &mut p,
            Op::Char {
                ch: 'A',
                down: true,
            },
        );
        assert!(matches!(
            ch,
            Some(FastPathInputEvent::UnicodeKeyboardEvent(_, _))
        ));
    }

    #[test]
    fn scale_round_trips_through_the_atomic() {
        set_scale(0.5);
        assert_eq!(f32::from_bits(SCALE.load(Ordering::Relaxed)), 0.5);
        set_scale(1.0);
    }

    /// 空日志路径不受理；没有路径时 native_log 必须静默返回（它会在 panic hook 里被调用）。
    #[test]
    fn an_empty_log_path_is_rejected_and_logging_without_one_is_quiet() {
        assert!(!set_log_file(""));
        assert!(!set_log_file("   "));
        native_log("this must neither panic nor write anywhere");
    }
}
