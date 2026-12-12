#![allow(unsafe_code)]
//! 原因：GDI / DXGI 采屏入口在 windows crate 里都是 unsafe fn（裸句柄、裸指针缓冲），
//! 这里集中封装句柄生命周期、DIB 缓冲与 COM 对象，业务层只拿 `Frame`。
//!
//! GDI 路径：BitBlt 桌面向内存 DC → GetDIBits 取 BGRA；窗口模式用 PrintWindow。
//! 合成路径：没有可读屏幕表面时（无真实显示适配器、会话 0、锁屏）逐窗口 PrintWindow 拼整屏。
//! DXGI 路径：Desktop Duplication，只做可选加速，构造期任一步失败都返回 Err 交给上层回退。

use std::ffi::c_void;

use rusttsc_common::{Frame, Size};
use tracing::{debug, warn};
use windows::core::{Interface, BOOL};
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput1, IDXGIResource, DXGI_ADAPTER_FLAG_SOFTWARE,
    DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CombineRgn, CreateCompatibleBitmap, CreateCompatibleDC, CreateRectRgn, DeleteDC,
    DeleteObject, GetDC, GetDIBits, GetWindowDC, PatBlt, ReleaseDC, SelectObject, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLACKNESS, CAPTUREBLT, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
    RGN_DIFF, SRCCOPY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetSystemMetrics, GetWindowLongW, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, IsWindowVisible, GWL_EXSTYLE, PW_RENDERFULLCONTENT, SM_CXSCREEN, SM_CYSCREEN,
    WS_EX_TOOLWINDOW,
};

use crate::capture::{Captured, FrameSource};
use crate::config::CaptureCfg;
use crate::error::{Result, ServerError};

// PrintWindow 在 windows 0.101 里被归到 Win32::Storage::Xps，这里直接声明 user32 的符号。
windows::core::link!("user32.dll" "system" fn PrintWindow(hwnd: HWND, hdc: HDC, flags: u32) -> i32);

/// GDI 句柄只在采集线程内使用；句柄本身是进程级资源，跨线程传递是安全的，
/// 但 windows crate 把 HDC 表示成裸指针，需要显式声明。
unsafe impl Send for GdiSource {}

/// 主显示器尺寸。
pub fn primary_size() -> Size {
    unsafe {
        let w = GetSystemMetrics(SM_CXSCREEN);
        let h = GetSystemMetrics(SM_CYSCREEN);
        Size::new(w.max(1) as u32, h.max(1) as u32)
    }
}

/// 按标题找第一个可见窗口。
pub fn find_window(title: &str) -> Option<HWND> {
    struct Ctx<'a> {
        want: &'a str,
        found: Option<HWND>,
    }
    unsafe extern "system" fn cb(hwnd: HWND, l: LPARAM) -> BOOL {
        let ctx = unsafe { &mut *(l.0 as *mut Ctx<'_>) };
        if !unsafe { IsWindowVisible(hwnd).as_bool() } {
            return BOOL(1);
        }
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        if len <= 0 {
            return BOOL(1);
        }
        let mut buf = vec![0u16; len as usize + 1];
        let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
        if n <= 0 {
            return BOOL(1);
        }
        let text = String::from_utf16_lossy(&buf[..n as usize]);
        if text.contains(ctx.want) {
            ctx.found = Some(hwnd);
            return BOOL(0);
        }
        BOOL(1)
    }

    let mut ctx = Ctx {
        want: title,
        found: None,
    };
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM((&raw mut ctx) as isize));
    }
    ctx.found
}

/// 窗口外框尺寸。
fn window_size(hwnd: HWND) -> Option<Size> {
    let mut r = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut r).ok()? };
    let w = (r.right - r.left).max(1) as u32;
    let h = (r.bottom - r.top).max(1) as u32;
    Some(Size::new(w, h))
}

/// 桌面 BitBlt：先带 CAPTUREBLT，失败再退回纯 SRCCOPY。
///
/// CAPTUREBLT 会把分层窗口一起抓进来，但它要求额外的桌面访问权限；在会话重连过
/// 的桌面上实测会返回 ERROR_ACCESS_DENIED(5)。退回 SRCCOPY 后普通桌面内容仍可采集，
/// 只是拿不到分层窗口（悬浮层/部分覆盖层）。
fn desktop_blit(mem: HDC, src: HDC, w: i32, h: i32) -> bool {
    // SAFETY: 两个 DC 都由调用方持有且在使用期间有效，坐标全为 0。
    unsafe {
        if BitBlt(mem, 0, 0, w, h, Some(src), 0, 0, SRCCOPY | CAPTUREBLT).is_ok() {
            return true;
        }
        let e = windows::Win32::Foundation::GetLastError().0;
        if e != 5 {
            return false;
        }
        BitBlt(mem, 0, 0, w, h, Some(src), 0, 0, SRCCOPY).is_ok()
    }
}

/// GDI 软件采集。
///
/// 虚拟显示器/远程会话的分辨率会中途变化，所以内部缓冲按「当前屏幕尺寸」维护，
/// 采集时若尺寸与广告尺寸不一致就重建并按重叠区域裁剪，客户端继续看到原尺寸桌面。
///
/// 每帧必做一次整屏 BitBlt + GetDIBits，不做任何「先探测有没有变」的取巧：
/// 本机实测（2026-12-12）单次 BitBlt 31.040 ms、1/8 的 StretchBlt 30.500 ms、
/// 单条 64 行带 29.776 ms —— 成本是「每次取屏调用」而非面积，探测本身就要再花一次
/// 整屏调用，反而让有变化的帧翻倍。测量明细见 GAPS.md 第 15 条。
pub struct GdiSource {
    screen: HDC,
    target_dc: HDC,
    mem: HDC,
    bmp: windows::Win32::Graphics::Gdi::HBITMAP,
    old_bmp: windows::Win32::Graphics::Gdi::HGDIOBJ,
    size: Size,
    buf_size: Size,
    scratch: Vec<u8>,
    window: Option<HWND>,
    print_full: bool,
    resize_logged: bool,
}

impl GdiSource {
    /// 打开 GDI 采集：桌面模式或按标题的窗口模式。
    pub fn open(cfg: &CaptureCfg) -> Result<Box<dyn FrameSource>> {
        let window = cfg
            .window_title
            .as_deref()
            .filter(|t| !t.is_empty())
            .and_then(find_window);
        let size = match window {
            Some(h) => window_size(h).unwrap_or_else(primary_size),
            None => primary_size(),
        };
        unsafe {
            let screen = GetDC(None);
            if screen.is_invalid() {
                return Err(ServerError::Capture("GetDC(desktop) failed".into()));
            }
            let mem = CreateCompatibleDC(Some(screen));
            if mem.is_invalid() {
                ReleaseDC(None, screen);
                return Err(ServerError::Capture("CreateCompatibleDC failed".into()));
            }
            let bmp = CreateCompatibleBitmap(screen, size.w as i32, size.h as i32);
            if bmp.is_invalid() {
                let _ = DeleteDC(mem);
                ReleaseDC(None, screen);
                return Err(ServerError::Capture("CreateCompatibleBitmap failed".into()));
            }
            let old_bmp = SelectObject(mem, bmp.into());
            debug!(?size, window = window.is_some(), "gdi capture ready");
            let src = Self {
                screen,
                target_dc: HDC::default(),
                mem,
                bmp,
                old_bmp,
                size,
                buf_size: size,
                scratch: vec![0u8; size.w as usize * 4 * size.h as usize],
                window,
                print_full: cfg.print_full_content,
                resize_logged: false,
            };
            Ok(Box::new(src))
        }
    }

    /// 按当前屏幕尺寸重建内存位图与暂存缓冲。
    fn retarget(&mut self, cur: Size) -> Result<()> {
        unsafe {
            if !self.old_bmp.is_invalid() {
                SelectObject(self.mem, self.old_bmp);
                self.old_bmp = windows::Win32::Graphics::Gdi::HGDIOBJ::default();
            }
            if !self.bmp.is_invalid() {
                let _ = DeleteObject(self.bmp.into());
            }
            let bmp = CreateCompatibleBitmap(self.screen, cur.w as i32, cur.h as i32);
            if bmp.is_invalid() {
                return Err(ServerError::Capture("CreateCompatibleBitmap failed".into()));
            }
            self.bmp = bmp;
            self.old_bmp = SelectObject(self.mem, bmp.into());
            self.buf_size = cur;
            self.scratch.clear();
            self.scratch.resize(cur.w as usize * 4 * cur.h as usize, 0);
        }
        Ok(())
    }
}

impl FrameSource for GdiSource {
    fn size(&self) -> Size {
        self.size
    }

    fn capture(&mut self, dst: &mut Frame) -> Result<Captured> {
        if dst.w != self.size.w || dst.h != self.size.h {
            return Err(ServerError::Capture(format!(
                "frame size mismatch: {}x{} != {}x{}",
                dst.w, dst.h, self.size.w, self.size.h
            )));
        }
        // 分辨率可能中途变过：先把内部缓冲对齐到当前屏幕尺寸。
        let cur = match self.window {
            Some(h) => window_size(h).unwrap_or_else(primary_size),
            None => primary_size(),
        };
        if cur != self.buf_size {
            if !self.resize_logged {
                warn!(
                    from = format!("{}x{}", self.buf_size.w, self.buf_size.h),
                    to = format!("{}x{}", cur.w, cur.h),
                    "display size changed, retargeting capture buffer"
                );
                self.resize_logged = true;
            }
            self.retarget(cur)?;
        }
        // 画面有没有变由调用方（Hub）比一次整帧决定，这里每帧都整帧取回：
        // 取屏成本按次计，任何"先便宜地看一眼"的探测都要再花一次整屏调用。
        let (bw, bh) = (self.buf_size.w as i32, self.buf_size.h as i32);
        unsafe {
            let blit_ok = match self.window {
                Some(hwnd) => {
                    let flags = if self.print_full {
                        PW_RENDERFULLCONTENT
                    } else {
                        0
                    };
                    if PrintWindow(hwnd, self.mem, flags) != 0 {
                        true
                    } else {
                        // 有些窗口不支持 PrintWindow，退回窗口 DC 的 BitBlt。
                        if self.target_dc.is_invalid() {
                            self.target_dc = GetWindowDC(Some(hwnd));
                        }
                        if self.target_dc.is_invalid() {
                            false
                        } else {
                            BitBlt(
                                self.mem,
                                0,
                                0,
                                bw,
                                bh,
                                Some(self.target_dc),
                                0,
                                0,
                                SRCCOPY | CAPTUREBLT,
                            )
                            .is_ok()
                        }
                    }
                }
                None => desktop_blit(self.mem, self.screen, bw, bh),
            };
            if !blit_ok {
                // GetLastError 与画布尺寸一起报出来，否则只能看到笼统的 failed。
                let e = windows::Win32::Foundation::GetLastError();
                return Err(ServerError::Capture(format!(
                    "bitblt/printwindow failed: err={} adv={}x{} buf={}x{} mem_valid={} src_valid={} window={}",
                    e.0,
                    self.size.w,
                    self.size.h,
                    self.buf_size.w,
                    self.buf_size.h,
                    !self.mem.is_invalid(),
                    !self.screen.is_invalid(),
                    self.window.is_some(),
                )));
            }

            let mut bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: bw,
                    biHeight: -bh,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let lines = GetDIBits(
                self.mem,
                self.bmp,
                0,
                bh as u32,
                Some(self.scratch.as_mut_ptr().cast::<c_void>()),
                &mut bi,
                DIB_RGB_COLORS,
            );
            if lines == 0 {
                return Err(ServerError::Capture("GetDIBits failed".into()));
            }
        }
        // 当前尺寸与广告尺寸不同时，把重叠区域裁进 dst，其余留上一帧内容。
        if self.buf_size != self.size {
            let copy_w = self.size.w.min(self.buf_size.w) as usize * 4;
            let rows = self.size.h.min(self.buf_size.h) as usize;
            for y in 0..rows {
                let so = y * self.buf_size.w as usize * 4;
                let dofs = y * self.size.w as usize * 4;
                dst.data[dofs..dofs + copy_w].copy_from_slice(&self.scratch[so..so + copy_w]);
            }
        } else {
            dst.data.copy_from_slice(&self.scratch);
        }
        Ok(Captured::Unknown)
    }

    fn backend(&self) -> &'static str {
        "gdi"
    }
}

impl Drop for GdiSource {
    fn drop(&mut self) {
        unsafe {
            if !self.old_bmp.is_invalid() {
                SelectObject(self.mem, self.old_bmp);
            }
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.mem);
            ReleaseDC(None, self.screen);
            if !self.target_dc.is_invalid() {
                ReleaseDC(self.window, self.target_dc);
            }
        }
    }
}

/// Desktop Duplication 采集。
pub struct DxgiSource {
    /// 持有设备以保住 context / staging / duplication 的 COM 生命周期。
    #[allow(dead_code)]
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    dupl: windows::Win32::Graphics::Dxgi::IDXGIOutputDuplication,
    staging: ID3D11Texture2D,
    size: Size,
}

/// 一次 Desktop Duplication 探测的完整结果。
pub struct DxgiProbe {
    /// 探测时看到的本机 adapter/output 描述行。
    pub env: Vec<String>,
    /// 每个 adapter/output 组合的 DuplicateOutput 结果。
    pub attempts: Vec<String>,
    /// 成功时是采集源，失败时是「已带枚举信息」的错误（可直接塞进日志）。
    pub outcome: std::result::Result<Box<dyn crate::capture::FrameSource>, String>,
}

/// 枚举体上限，防止驱动异常时死循环。
const MAX_ADAPTERS: u32 = 16;
/// 同上，adapter 下的 output 上限。
const MAX_OUTPUTS: u32 = 16;

/// UTF-16 定长字段转字符串，按第一个 NUL 截断。
fn utf16_str(v: &[u16]) -> String {
    let n = v.iter().position(|c| *c == 0).unwrap_or(v.len());
    String::from_utf16_lossy(&v[..n])
}

/// adapter 描述：Microsoft Basic Render Driver, VendorId=0x1414, Flags=0x2。
fn describe_adapter(idx: u32, d: &windows::Win32::Graphics::Dxgi::DXGI_ADAPTER_DESC1) -> String {
    let sw = if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
        " DXGI_ADAPTER_FLAG_SOFTWARE"
    } else {
        ""
    };
    format!(
        "adapter {idx} ({}, VendorId=0x{:04X}, DeviceId=0x{:04X}, Flags=0x{:X}{sw})",
        utf16_str(&d.Description),
        d.VendorId,
        d.DeviceId,
        d.Flags
    )
}

/// output 描述：output 0 (\\.\DISPLAY1, 540x1170, AttachedToDesktop=true)。
fn describe_output(idx: u32, d: &windows::Win32::Graphics::Dxgi::DXGI_OUTPUT_DESC) -> String {
    let w = (d.DesktopCoordinates.right - d.DesktopCoordinates.left).max(1);
    let h = (d.DesktopCoordinates.bottom - d.DesktopCoordinates.top).max(1);
    format!(
        "output {idx} ({}, {w}x{h}, AttachedToDesktop={})",
        utf16_str(&d.DeviceName),
        d.AttachedToDesktop.as_bool()
    )
}

/// 枚举所有 adapter 与 output，逐组合试 DuplicateOutput；不留下任何 COM 对象。
///
/// 只取一个 D3D11 设备（HARDWARE 档）复用给所有组合：设备与 output 同属一个 adapter 时
/// DuplicateOutput 才可能成功，而这两条路在坏环境下的错误码一致，无需为统计造多个设备。
pub fn dxgi_probe() -> DxgiProbe {
    let mut env = Vec::new();
    let mut attempts = Vec::new();
    unsafe {
        let factory: IDXGIFactory1 = match CreateDXGIFactory1() {
            Ok(f) => f,
            Err(e) => {
                return DxgiProbe {
                    env,
                    attempts,
                    outcome: Err(format!("dxgi factory: {e}")),
                }
            }
        };

        let mut dev: Option<ID3D11Device> = None;
        if let Err(e) = D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            windows::Win32::Foundation::HMODULE(std::ptr::null_mut()),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut dev),
            None,
            None,
        ) {
            return DxgiProbe {
                env,
                attempts,
                outcome: Err(format!("d3d11 device: {e}")),
            };
        }
        let device = match dev {
            Some(d) => d,
            None => {
                return DxgiProbe {
                    env,
                    attempts,
                    outcome: Err("d3d11 device missing".into()),
                }
            }
        };

        for ai in 0..MAX_ADAPTERS {
            let Ok(ad) = factory.EnumAdapters1(ai) else {
                break;
            };
            let adesc = ad.GetDesc1().map_or_else(
                |_| format!("adapter {ai} (description unavailable)"),
                |d| describe_adapter(ai, &d),
            );
            env.push(adesc.clone());
            for oi in 0..MAX_OUTPUTS {
                let Ok(output) = ad.EnumOutputs(oi) else {
                    break;
                };
                let odesc = output.GetDesc().map_or_else(
                    |_| format!("output {oi} (description unavailable)"),
                    |d| describe_output(oi, &d),
                );
                env.push(format!("{adesc} / {odesc}"));
                // 先按仓库原本的调用方式试（HARDWARE 档 + NULL adapter）；
                // 再按 DXGI 规范对指定 adapter 的做法试一次（adapter + UNKNOWN 档）。
                for as_is in [true, false] {
                    let mut d2: Option<ID3D11Device> = None;
                    let created = if as_is {
                        D3D11CreateDevice(
                            None,
                            D3D_DRIVER_TYPE_HARDWARE,
                            windows::Win32::Foundation::HMODULE(std::ptr::null_mut()),
                            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                            Some(&[D3D_FEATURE_LEVEL_11_0]),
                            D3D11_SDK_VERSION,
                            Some(&mut d2),
                            None,
                            None,
                        )
                    } else {
                        // 规范写法：指定 adapter 时必须配 D3D_DRIVER_TYPE_UNKNOWN。
                        //
                        // 这里要用 `QueryInterface` 拿 `IDXGIAdapter`，**不能裸转指针**：原来写的是
                        // `&*(ad.as_raw() as *const IDXGIAdapter)`，那是凭空造一个引用、不增引用
                        // 计数、也不查 IID。`IDXGIAdapter1` 与 `IDXGIAdapter` 只共享 IUnknown 的
                        // 三个方法，vtable 索引一旦对不上调用就是 UB——本机实测这个测试在 debug
                        // 下 3/3 稳定 STATUS_ACCESS_VIOLATION。
                        let Ok(ad_ref) = ad.cast::<windows::Win32::Graphics::Dxgi::IDXGIAdapter>()
                        else {
                            attempts.push(format!("{adesc} / {odesc}: adapter QueryInterface failed"));
                            continue;
                        };
                        D3D11CreateDevice(
                            Some(&ad_ref),
                            windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
                            windows::Win32::Foundation::HMODULE(std::ptr::null_mut()),
                            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                            Some(&[D3D_FEATURE_LEVEL_11_0]),
                            D3D11_SDK_VERSION,
                            Some(&mut d2),
                            None,
                            None,
                        )
                    };
                    let probe_dev = match (created, d2) {
                        (Ok(()), Some(d)) => d,
                        (Err(e), _) => {
                            attempts.push(format!("{adesc} / {odesc}: d3d11 device -> {e}"));
                            continue;
                        }
                        (Ok(()), None) => continue,
                    };
                    let r = output.cast::<IDXGIOutput1>().and_then(|o1| {
                        o1.DuplicateOutput(&probe_dev)
                            .map_err(|e| windows::core::Error::from(e.code()))
                    });
                    match r {
                        Ok(dupl) => {
                            let ctx = device.GetImmediateContext().ok();
                            let size = output
                                .GetDesc()
                                .map(|d| {
                                    Size::new(
                                        (d.DesktopCoordinates.right - d.DesktopCoordinates.left)
                                            .max(1) as u32,
                                        (d.DesktopCoordinates.bottom - d.DesktopCoordinates.top)
                                            .max(1) as u32,
                                    )
                                })
                                .unwrap_or(Size::new(1, 1));
                            let mut staging: Option<ID3D11Texture2D> = None;
                            let td = D3D11_TEXTURE2D_DESC {
                                Width: size.w,
                                Height: size.h,
                                MipLevels: 1,
                                ArraySize: 1,
                                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                                SampleDesc:
                                    windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                                        Count: 1,
                                        Quality: 0,
                                    },
                                Usage: D3D11_USAGE_STAGING,
                                BindFlags: 0,
                                CPUAccessFlags:
                                    windows::Win32::Graphics::Direct3D11::D3D11_CPU_ACCESS_READ.0
                                        as u32,
                                MiscFlags: 0,
                            };
                            if device
                                .CreateTexture2D(&raw const td, None, Some(&mut staging))
                                .is_err()
                            {
                                attempts.push(format!(
                                    "{adesc} / {odesc}: DuplicateOutput ok, staging texture failed"
                                ));
                                return DxgiProbe {
                                    env,
                                    attempts,
                                    outcome: Err(format!(
                                        "staging texture failed on {adesc} / {odesc}; all outputs failed"
                                    )),
                                };
                            }
                            let Some(staging) = staging else {
                                return DxgiProbe {
                                    env,
                                    attempts,
                                    outcome: Err(format!(
                                        "staging texture missing on {adesc} / {odesc}"
                                    )),
                                };
                            };
                            let Some(context) = ctx else {
                                return DxgiProbe {
                                    env,
                                    attempts,
                                    outcome: Err(format!("d3d11 context missing on {adesc}")),
                                };
                            };
                            attempts.push(format!("{adesc} / {odesc}: DuplicateOutput ok"));
                            debug!(adapter = ai, output = oi, width = size.w, height = size.h, "dxgi duplication ready");
                            return DxgiProbe {
                                env,
                                attempts,
                                outcome: Ok(Box::new(DxgiSource {
                                    device,
                                    context,
                                    dupl,
                                    staging,
                                    size,
                                })),
                            };
                        }
                        Err(e) => {
                            attempts.push(format!(
                                "{adesc} / {odesc}: DuplicateOutput -> {} (0x{:08X})",
                                e.message(),
                                e.code().0 as u32
                            ));
                        }
                    }
                }
            }
        }

        if attempts.is_empty() {
            env.push("no adapter/output pair enumerated".to_string());
        }
        let total = attempts.len();
        let mut msg = format!(
            "no desktop duplication on this machine: {total} adapter/output combination(s) tried, all failed. \
             first: {}. enumerated: {}",
            attempts.first().map(String::as_str).unwrap_or("none"),
            env.join("; ")
        );
        if total > 1 {
            msg.push_str(&format!("; further: {}", attempts[1..].join("; ")));
        }
        DxgiProbe {
            env,
            attempts,
            outcome: Err(msg),
        }
    }
}

impl DxgiSource {
    /// 打开 Desktop Duplication；无 GPU / 无交互桌面 / 无输出时返回 Err 交给上层回退。
    pub fn open() -> Result<Box<dyn FrameSource>> {
        match dxgi_probe().outcome {
            Ok(src) => Ok(src),
            Err(msg) => Err(ServerError::Unsupported(msg)),
        }
    }
}

impl FrameSource for DxgiSource {
    fn size(&self) -> Size {
        self.size
    }

    fn capture(&mut self, dst: &mut Frame) -> Result<Captured> {
        if dst.w != self.size.w || dst.h != self.size.h {
            return Err(ServerError::Capture("dxgi frame size mismatch".into()));
        }
        unsafe {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res: Option<IDXGIResource> = None;
            match self.dupl.AcquireNextFrame(16, &mut info, &mut res) {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => return Ok(Captured::Unchanged),
                Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                    return Err(ServerError::Capture("dxgi access lost".into()));
                }
                Err(e) => return Err(ServerError::Capture(format!("acquire frame: {e}"))),
            }
            let res = res
                .ok_or_else(|| ServerError::Capture("acquire frame returned no resource".into()))?;
            let tex: ID3D11Texture2D = res
                .cast()
                .map_err(|e| ServerError::Capture(format!("cast texture: {e}")))?;
            self.context.CopyResource(&self.staging, &tex);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&self.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|e| ServerError::Capture(format!("map staging: {e}")))?;
            let row = self.size.w as usize * 4;
            for y in 0..self.size.h as usize {
                let src = (mapped.pData as *const u8).add(y * mapped.RowPitch as usize);
                let s = std::slice::from_raw_parts(src, row);
                dst.data[y * dst.stride..y * dst.stride + row].copy_from_slice(s);
            }
            self.context.Unmap(&self.staging, 0);
            let _ = self.dupl.ReleaseFrame();
        }
        Ok(Captured::Changed)
    }

    fn backend(&self) -> &'static str {
        "dxgi"
    }
}

/// 合成式全桌面采集。
///
/// 用在「屏幕 DC 当 BitBlt 源」注定失败的机器上：没有真实显示适配器（只有
/// `Microsoft Basic Render Driver`）、会话 0、锁屏这些环境取不到屏幕表面，但内存位图之间
/// 与 PrintWindow 都仍然可用（2026-12-13 本机 ctypes 实测：BitBlt 自建 DIB → 自建 DIB 成功、
/// `PrintWindow(Progman)` ret=1、`BitBlt screen DC` err=6）。
///
/// 做法：按 z-order 逐窗口 PrintWindow 到同一块整屏画布，后画的盖住先画的（对非透明窗口
/// 成立，这是能拼出正确画面的前提）。EnumWindows 返回的顺序是 z-order **从顶到底**，所以
/// 绘制列表存成**反序**（底 → 顶），这个顺序不能改。
///
/// 列表缓存在结构体里：每帧只做一次「只列句柄」的廉价枚举比对，句柄序列变了立刻重建，
/// 另外每 [`COMP_REBUILD_EVERY`] 帧强制重建，兜住移动/改大小这类不改变句柄的变化；
/// 窗口标题、扩展样式、cloaked 只在重建时各取一次。
///
/// 成本上限：单帧最多画 [`COMP_MAX_DRAW`] 个窗口、跳过面积小于画布 [`COMP_MIN_PERMILLE`]
/// 千分之二的窗口（依据见这两个常量的注释），并跳过完全被更高层窗口盖住的窗口
/// （见 [`mark_covered`]，这一类本来就不该出现在画面上，跳过它省一次 PrintWindow）。
///
/// 边界：单个窗口挂死会拖住整帧（PrintWindow 内部走 SendMessage，没有超时参数）。
pub struct CompositeSource {
    /// 兼容 DC 来源，只用来创建内存位图。**不要**拿它当 BitBlt 的源：本机就是它取不到画面。
    screen: HDC,
    /// 整屏画布。
    frame_dc: HDC,
    frame_bmp: HBITMAP,
    frame_old: HGDIOBJ,
    /// 单窗口暂存画布：PrintWindow 画在它的 (0,0)，再 BitBlt 到目标位置。
    win_dc: HDC,
    win_bmp: HBITMAP,
    win_old: HGDIOBJ,
    /// win_bmp 的当前尺寸，只增不减（大小窗口交替时不要反复重建位图）。
    win_cap: Size,
    /// 画布尺寸 = 主显示器尺寸。
    size: Size,
    /// 整屏回读缓冲（BGRA）。
    scratch: Vec<u8>,
    /// 绘制列表，顺序是底 → 顶。
    entries: Vec<WinEntry>,
    /// 每帧的句柄序列，容量跨帧复用。
    seen: Vec<HWND>,
    /// 上次重建时的句柄序列签名。
    sig: u64,
    /// 距上次重建的帧数。
    tick: u32,
    /// 配置里的 PrintWindow 整窗标志。
    print_full: bool,
}

/// GDI 句柄只在采集线程内使用，跨线程传递是安全的（同 [`GdiSource`]）。
unsafe impl Send for CompositeSource {}

/// 强制重建窗口列表的帧间隔（帧）。移动/改大小不改变句柄序列，只能靠定时兜住。
const COMP_REBUILD_EVERY: u32 = 60;
/// 单帧最多画的窗口数。PrintWindow 单窗实测 27~54 ms（GAPS.md 第 1 条），24 个窗口就是
/// 接近 1 秒/帧的上限，再多只会把会话拖死；超出的是面积排序的尾部（都是小窗口），
/// 丢掉的信息量最小。
const COMP_MAX_DRAW: usize = 24;
/// 小于画布千分之二的窗口直接跳过：1080p 上约 4100 px（64x64 量级），肉眼几乎看不见。
/// 对照：任务栏约占 3%、普通对话框 ≥1%，所以这个阈值只吃掉装饰性小窗。
const COMP_MIN_PERMILLE: u64 = 2;

/// 绘制列表里的一条窗口。
struct WinEntry {
    /// 窗口句柄。
    hwnd: HWND,
    /// 重建时的落点（绘制时按当前矩形重算，覆盖判断用重建时这一份）。
    put: PutRect,
    /// 重建时的夹紧面积，用来决定单帧上限内优先画谁。
    area: u64,
    /// 底 → 顶的原始序号，按面积排序后用它还原绘制顺序。
    z: usize,
    /// 是否落在单帧上限内。
    in_cap: bool,
    /// 是否完全被更高层的窗口盖住（盖住就不画，省一次 PrintWindow）。
    covered: bool,
    /// 当前可用的 PrintWindow 标志（配置值失败后退到 0）。
    flags: u32,
    /// 上一帧没画出来，本帧跳过；下一次列表重建时重置。
    dead: bool,
}

/// 一条窗口在画布上的落点。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PutRect {
    /// 画布上的目标左上角。
    dx: i32,
    /// 同上。
    dy: i32,
    /// 目标宽高（已夹紧到画布内）。
    w: i32,
    /// 同上。
    h: i32,
    /// 从窗口位图取像素的源偏移（窗口在屏幕外时非 0）。
    sx: i32,
    /// 同上。
    sy: i32,
    /// 窗口外框尺寸 = PrintWindow 需要画满的区域。
    fw: i32,
    /// 同上。
    fh: i32,
}

/// 把窗口外框矩形夹紧到画布，算出目标矩形与源偏移；完全在画布外或尺寸非法时返回 None。
///
/// 尺寸为 0/负、被最小化到 (-32000,-32000) 的窗口都在这里自然被滤掉。
fn clip_put(wr: RECT, size: Size) -> Option<PutRect> {
    let fw = wr.right - wr.left;
    let fh = wr.bottom - wr.top;
    if fw <= 0 || fh <= 0 {
        return None;
    }
    let dx = wr.left.max(0);
    let dy = wr.top.max(0);
    let w = wr.right.min(size.w as i32) - dx;
    let h = wr.bottom.min(size.h as i32) - dy;
    if w <= 0 || h <= 0 {
        return None;
    }
    Some(PutRect {
        dx,
        dy,
        w,
        h,
        sx: dx - wr.left,
        sy: dy - wr.top,
        fw,
        fh,
    })
}

/// 取窗口外框并算出落点。
///
/// 为什么不用 DWM 扩展边框（`DWMWA_EXTENDED_FRAME_BOUNDS`）：PrintWindow 的绘制原点就是
/// `GetWindowRect` 外框的左上角（仓库现有的窗口采集正是按 `GetWindowRect` 建的位图，实测内容
/// 对齐），而扩展边框是内缩后的可见框，拿它定位会让内容整体错开几个像素。所以定位与
/// PrintWindow 统一用 `GetWindowRect`；DWM 属性只用来过滤 cloaked 窗口。
fn put_rect(hwnd: HWND, size: Size) -> Option<PutRect> {
    let mut wr = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut wr).ok()? };
    clip_put(wr, size)
}

/// 是否纳入合成：可见、有标题、非工具窗口、没有被 DWM 隐藏。
///
/// 空标题的窗口一律跳过（既定规则：空标题多半是不可见辅助窗口或系统覆盖层），
/// 代价是任务栏（Shell_TrayWnd，标题为空）不会出现在合成画面里，见 GAPS.md 第 23 条。
fn keep_window(hwnd: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return false;
        }
        if GetWindowTextLengthW(hwnd) <= 0 {
            return false;
        }
        if GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0 {
            return false;
        }
        // cloaked 的窗口（UWP 挂起、虚拟桌面切走）画出来是黑块，会把底下的真内容盖掉。
        let mut cloaked = 0u32;
        if DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4).is_ok() {
            return cloaked == 0;
        }
        true
    }
}

/// EnumWindows 回调：只收句柄，不取标题（每帧都要跑一次，必须便宜）。
unsafe extern "system" fn collect_cb(hwnd: HWND, l: LPARAM) -> BOOL {
    let v = unsafe { &mut *(l.0 as *mut Vec<HWND>) };
    v.push(hwnd);
    BOOL(1)
}

/// 句柄序列签名：数量 + 逐句柄混合。只比句柄，不比标题与位置（那些每帧都可能变）。
fn handles_sig(v: &[HWND]) -> u64 {
    let mut h = v.len() as u64 ^ 0x9E37_79B9_7F4A_7C15;
    for w in v {
        h = (h ^ w.0 as usize as u64).wrapping_mul(0x0000_0100_0000_01B3);
        h ^= h >> 29;
    }
    h
}

/// 标出「完全被更高层窗口盖住」的窗口：这种窗口画上去对画面没有任何贡献，直接跳过。
///
/// 用 GDI 区域做矩形差集（`CreateRectRgn` + `RGN_DIFF`），差集为空就是被盖住。
/// 收益很大：一个满屏窗口（最大化浏览器/编辑器）盖住一切时，单帧只 PrintWindow 1 个窗口，
/// 而不是逐个打印全部可见窗口。判断只在列表重建时做一次，不在每帧的热路径上。
///
/// 边界：被上限排除（`in_cap = false`）的窗口本来就不画，不算覆盖；某个覆盖者之后
/// 被标成 dead 时本窗口已经跳过，这一帧会露出背景——与单帧上限同类的取舍。
fn mark_covered(entries: &mut [WinEntry]) {
    let n = entries.len();
    for i in 0..n {
        if !entries[i].in_cap || entries[i].covered {
            continue;
        }
        let r = entries[i].put;
        // SAFETY: 区域句柄都由本函数创建并在同一作用域内释放。
        unsafe {
            let reg = CreateRectRgn(r.dx, r.dy, r.dx + r.w, r.dy + r.h);
            if reg.is_invalid() {
                continue;
            }
            let mut dead = false;
            for j in (i + 1)..n {
                if !entries[j].in_cap {
                    continue;
                }
                let o = entries[j].put;
                let cut = CreateRectRgn(o.dx, o.dy, o.dx + o.w, o.dy + o.h);
                if cut.is_invalid() {
                    continue;
                }
                let left = CombineRgn(Some(reg), Some(reg), Some(cut), RGN_DIFF);
                let _ = DeleteObject(HGDIOBJ(cut.0));
                // NULLREGION = 1：没有剩下任何像素，说明已被上面那些窗口盖满。
                if left.0 == 1 {
                    dead = true;
                    break;
                }
            }
            let _ = DeleteObject(HGDIOBJ(reg.0));
            if dead {
                entries[i].covered = true;
            }
        }
    }
}

impl CompositeSource {
    /// 打开合成式采集。屏幕 DC 只用来创建兼容位图（本机实测它在，只是取不到画面）。
    pub fn open(cfg: &CaptureCfg) -> Result<Box<dyn FrameSource>> {
        let size = primary_size();
        debug!(width = size.w, height = size.h, "window composition capture opening");
        unsafe {
            let screen = GetDC(None);
            if screen.is_invalid() {
                return Err(ServerError::Capture(
                    "window composition: GetDC(desktop) failed".into(),
                ));
            }
            let frame_dc = CreateCompatibleDC(Some(screen));
            if frame_dc.is_invalid() {
                ReleaseDC(None, screen);
                return Err(ServerError::Capture(
                    "window composition: CreateCompatibleDC failed".into(),
                ));
            }
            let frame_bmp = CreateCompatibleBitmap(screen, size.w as i32, size.h as i32);
            if frame_bmp.is_invalid() {
                let _ = DeleteDC(frame_dc);
                ReleaseDC(None, screen);
                return Err(ServerError::Capture(format!(
                    "window composition: CreateCompatibleBitmap failed at {}x{}",
                    size.w, size.h
                )));
            }
            let frame_old = SelectObject(frame_dc, frame_bmp.into());
            let win_dc = CreateCompatibleDC(Some(screen));
            if win_dc.is_invalid() {
                let _ = DeleteObject(frame_bmp.into());
                let _ = DeleteDC(frame_dc);
                ReleaseDC(None, screen);
                return Err(ServerError::Capture(
                    "window composition: CreateCompatibleDC(scratch) failed".into(),
                ));
            }
            Ok(Box::new(Self {
                screen,
                frame_dc,
                frame_bmp,
                frame_old,
                win_dc,
                win_bmp: HBITMAP::default(),
                win_old: HGDIOBJ::default(),
                win_cap: Size::new(0, 0),
                size,
                scratch: vec![0u8; size.w as usize * 4 * size.h as usize],
                entries: Vec::new(),
                seen: Vec::new(),
                sig: 0,
                // 首帧就重建，不用等定时器。
                tick: COMP_REBUILD_EVERY,
                print_full: cfg.print_full_content,
            }))
        }
    }

    /// 每帧一次的廉价枚举比对：只列句柄。返回 true 表示该重建列表。
    fn scan_changed(&mut self) -> bool {
        self.seen.clear();
        // SAFETY: seen 是 Vec<HWND>，回调按 LPARAM 拿到它的裸指针，只在这次调用期间写入。
        unsafe {
            let _ = EnumWindows(Some(collect_cb), LPARAM((&raw mut self.seen) as isize));
        }
        handles_sig(&self.seen) != self.sig || self.tick >= COMP_REBUILD_EVERY
    }

    /// 重建绘制列表。调用前 `self.seen` 必须是本帧刚枚举出来的句柄序列。
    fn rebuild(&mut self) {
        self.tick = 0;
        self.sig = handles_sig(&self.seen);
        self.entries.clear();
        let min_area = (self.size.w as u64) * (self.size.h as u64) * COMP_MIN_PERMILLE / 1000;
        // 反序遍历：EnumWindows 给的是顶 → 底，画的时候必须底 → 顶。
        for &hwnd in self.seen.iter().rev() {
            if !keep_window(hwnd) {
                continue;
            }
            let Some(r) = put_rect(hwnd, self.size) else {
                continue;
            };
            let area = r.w as u64 * r.h as u64;
            if area < min_area {
                continue;
            }
            let z = self.entries.len();
            self.entries.push(WinEntry {
                hwnd,
                put: r,
                area,
                z,
                in_cap: true,
                covered: false,
                flags: if self.print_full {
                    PW_RENDERFULLCONTENT
                } else {
                    0
                },
                dead: false,
            });
        }
        if self.entries.len() > COMP_MAX_DRAW {
            // 只把面积最大的 COMP_MAX_DRAW 个留在单帧内；绘制顺序不变，跳过的都在尾部。
            self.entries
                .sort_unstable_by_key(|e| core::cmp::Reverse(e.area));
            for e in self.entries.iter_mut().skip(COMP_MAX_DRAW) {
                e.in_cap = false;
            }
            self.entries.sort_unstable_by_key(|e| e.z);
        }
        mark_covered(&mut self.entries);
        debug!(
            windows = self.entries.len(),
            capped = self.entries.iter().filter(|e| !e.in_cap).count(),
            covered = self.entries.iter().filter(|e| e.covered).count(),
            "window composition list rebuilt"
        );
    }

    /// 保证单窗口暂存位图不小于 `fw x fh`；只在需要变大时重建，成功返回 true。
    fn ensure_win_cap(&mut self, fw: i32, fh: i32) -> bool {
        let (fw, fh) = (fw.max(1) as u32, fh.max(1) as u32);
        if !self.win_bmp.is_invalid() && self.win_cap.w >= fw && self.win_cap.h >= fh {
            return true;
        }
        let w = self.win_cap.w.max(fw);
        let h = self.win_cap.h.max(fh);
        unsafe {
            if !self.win_old.is_invalid() {
                SelectObject(self.win_dc, self.win_old);
                self.win_old = HGDIOBJ::default();
            }
            if !self.win_bmp.is_invalid() {
                let _ = DeleteObject(self.win_bmp.into());
                self.win_bmp = HBITMAP::default();
            }
            let bmp = CreateCompatibleBitmap(self.screen, w as i32, h as i32);
            if bmp.is_invalid() {
                return false;
            }
            self.win_bmp = bmp;
            self.win_old = SelectObject(self.win_dc, bmp.into());
            self.win_cap = Size::new(w, h);
        }
        debug!(w, h, "window composition scratch bitmap resized");
        true
    }
}

impl FrameSource for CompositeSource {
    fn size(&self) -> Size {
        self.size
    }

    fn capture(&mut self, dst: &mut Frame) -> Result<Captured> {
        if self.scan_changed() {
            self.rebuild();
        }
        self.tick += 1;
        let (cw, ch) = (self.size.w as i32, self.size.h as i32);
        // 黑底：Progman 正常会给壁纸，但它不在时不要把上一帧的残留留在画布上。
        unsafe {
            let _ = PatBlt(self.frame_dc, 0, 0, cw, ch, BLACKNESS);
        }
        let mut drawn = 0usize;
        let mut dead = 0usize;
        for i in 0..self.entries.len() {
            let (hwnd, flags, in_cap, is_dead, covered) = {
                let e = &self.entries[i];
                (e.hwnd, e.flags, e.in_cap, e.dead, e.covered)
            };
            if is_dead || covered || !in_cap {
                continue;
            }
            let Some(r) = put_rect(hwnd, self.size) else {
                continue;
            };
            if !self.ensure_win_cap(r.fw, r.fh) {
                self.entries[i].dead = true;
                dead += 1;
                continue;
            }
            // SAFETY: win_dc 由本结构体持有并保持选中一块不小于 r.fw x r.fh 的位图。
            let mut ok = unsafe { PrintWindow(hwnd, self.win_dc, flags) } != 0;
            if !ok && flags != 0 {
                // 有些窗口不吃 PW_RENDERFULLCONTENT，退到 0 再试一次；结果记进条目，下帧直接用。
                ok = unsafe { PrintWindow(hwnd, self.win_dc, 0) } != 0;
                if ok {
                    self.entries[i].flags = 0;
                }
            }
            if !ok {
                self.entries[i].dead = true;
                dead += 1;
                debug!(
                    hwnd = hwnd.0 as usize,
                    w = r.fw,
                    h = r.fh,
                    "window composition: PrintWindow returned 0, skipping this window"
                );
                continue;
            }
            // 裁剪区域拷贝：源偏移让开窗口在屏幕外的那部分。
            // SAFETY: 两个 DC 均为内存 DC，坐标已按 clip_put 夹紧到画布与窗口位图范围内。
            let put = unsafe {
                BitBlt(
                    self.frame_dc,
                    r.dx,
                    r.dy,
                    r.w,
                    r.h,
                    Some(self.win_dc),
                    r.sx,
                    r.sy,
                    SRCCOPY,
                )
            };
            if put.is_ok() {
                drawn += 1;
            } else {
                dead += 1;
            }
        }
        if drawn == 0 {
            return Err(ServerError::Capture(format!(
                "window composition drew 0 of {} window(s) (covered={} dead={dead}) canvas={}x{}",
                self.entries.len(),
                self.entries.iter().filter(|e| e.covered).count(),
                self.size.w,
                self.size.h
            )));
        }
        // 整屏回读，与 GDI 路径同一套 DIB 参数。
        let mut bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: cw,
                biHeight: -ch,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let lines = unsafe {
            GetDIBits(
                self.frame_dc,
                self.frame_bmp,
                0,
                ch as u32,
                Some(self.scratch.as_mut_ptr().cast::<c_void>()),
                &mut bi,
                DIB_RGB_COLORS,
            )
        };
        if lines == 0 {
            return Err(ServerError::Capture(format!(
                "window composition GetDIBits failed at {cw}x{ch}"
            )));
        }
        // 会话帧比画布小（例如原配置按窗口采集）时按左上角裁剪，不要整帧失败。
        let row = (dst.w.min(self.size.w) as usize) * 4;
        let rows = dst.h.min(self.size.h) as usize;
        for y in 0..rows {
            let so = y * self.size.w as usize * 4;
            let dofs = y * dst.stride;
            dst.data[dofs..dofs + row].copy_from_slice(&self.scratch[so..so + row]);
        }
        Ok(Captured::Unknown)
    }

    fn backend(&self) -> &'static str {
        "gdi-composite"
    }
}

impl Drop for CompositeSource {
    fn drop(&mut self) {
        unsafe {
            if !self.win_old.is_invalid() {
                SelectObject(self.win_dc, self.win_old);
            }
            if !self.win_bmp.is_invalid() {
                let _ = DeleteObject(self.win_bmp.into());
            }
            let _ = DeleteDC(self.win_dc);
            if !self.frame_old.is_invalid() {
                SelectObject(self.frame_dc, self.frame_old);
            }
            let _ = DeleteObject(self.frame_bmp.into());
            let _ = DeleteDC(self.frame_dc);
            ReleaseDC(None, self.screen);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 夹紧：部分出屏的窗口只画画布内的部分，源偏移让开外面的部分。
    #[test]
    fn clip_put_keeps_the_visible_part() {
        let size = Size::new(100, 80);
        // 左上出屏。
        let r = clip_put(
            RECT {
                left: -10,
                top: -5,
                right: 30,
                bottom: 20,
            },
            size,
        )
        .expect("rect");
        assert_eq!(
            r,
            PutRect {
                dx: 0,
                dy: 0,
                w: 30,
                h: 20,
                sx: 10,
                sy: 5,
                fw: 40,
                fh: 25
            }
        );
        // 右下出屏。
        let r = clip_put(
            RECT {
                left: 90,
                top: 70,
                right: 200,
                bottom: 300,
            },
            size,
        )
        .expect("rect");
        assert_eq!(
            r,
            PutRect {
                dx: 90,
                dy: 70,
                w: 10,
                h: 10,
                sx: 0,
                sy: 0,
                fw: 110,
                fh: 230
            }
        );
    }

    /// 完全在画布外、零尺寸、以及被最小化到 (-32000,-32000) 的窗口都返回 None。
    #[test]
    fn clip_put_drops_offscreen_windows() {
        let size = Size::new(100, 80);
        let off = RECT {
            left: 200,
            top: 0,
            right: 300,
            bottom: 100,
        };
        assert_eq!(clip_put(off, size), None);
        let zero = RECT {
            left: 10,
            top: 10,
            right: 10,
            bottom: 40,
        };
        assert_eq!(clip_put(zero, size), None);
        let minimized = RECT {
            left: -32000,
            top: -32000,
            right: -31840,
            bottom: -31970,
        };
        assert_eq!(clip_put(minimized, size), None);
    }

    /// 句柄序列签名：数量变了、句柄变了都要变；同序列必须相同（否则每帧都重建）。
    #[test]
    fn handles_sig_tracks_the_sequence() {
        // 三个互不相同的假句柄：对齐值 1 / 2 / 4。
        let h8 = core::ptr::dangling_mut::<u8>() as *mut c_void;
        let h16 = core::ptr::dangling_mut::<u16>() as *mut c_void;
        let h32 = core::ptr::dangling_mut::<u32>() as *mut c_void;
        let a = [HWND(h8), HWND(h16)];
        let b = [HWND(h8), HWND(h32)];
        let c = [HWND(h8)];
        assert_eq!(handles_sig(&a), handles_sig(&a));
        assert_ne!(handles_sig(&a), handles_sig(&b));
        assert_ne!(handles_sig(&a), handles_sig(&c));
    }

    /// 合成路径在真机上要能出画面：至少画出一个窗口，且像素不是纯黑。
    /// 环境里没有可见窗口（headless）时跳过，与 `gdi_capture_matches_screen_size` 同一口径。
    ///
    /// 设了 `RUSTTSC_CAPTURE_DUMP` 时把这一帧写成 BMP，供人工看图核对合成结果。
    #[test]
    fn composite_capture_draws_windows() {
        let _g = crate::test_support::lock();
        let cfg = CaptureCfg::default();
        let Ok(mut src) = CompositeSource::open(&cfg) else {
            eprintln!("skip: composition source unavailable");
            return;
        };
        let size = src.size();
        let mut f = Frame::new(size.w, size.h, rusttsc_common::PixelFmt::Bgra8888).expect("frame");
        if let Err(e) = src.capture(&mut f) {
            eprintln!("skip: {e}");
            return;
        }
        let lit = f
            .data
            .chunks_exact(4)
            .filter(|p| u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2]) > 24)
            .count();
        println!(
            "composite_probe size={}x{} lit_px={lit} backend={}",
            size.w,
            size.h,
            src.backend()
        );
        if let Some(dir) = std::env::var_os("RUSTTSC_CAPTURE_DUMP") {
            let path = std::path::Path::new(&dir).join("composite_probe.bmp");
            if let Err(e) = dump_bmp(&path, &f) {
                eprintln!("dump failed: {e}");
            } else {
                println!("composite_probe dumped to {}", path.display());
            }
        }
        assert!(lit > 0, "composite frame has no lit pixel");
    }

    /// 把一帧写成 32 位 BMP（人工核对用，正数高度 = 自下而上）。
    fn dump_bmp(path: &std::path::Path, f: &Frame) -> std::io::Result<()> {
        use std::io::Write;
        let (w, h) = (f.w, f.h);
        let pix = w * h * 4;
        let mut out = Vec::with_capacity(54 + pix as usize);
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&(54 + pix).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&54u32.to_le_bytes());
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&(w as i32).to_le_bytes());
        out.extend_from_slice(&(h as i32).to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&pix.to_le_bytes());
        out.extend_from_slice(&2835u32.to_le_bytes());
        out.extend_from_slice(&2835u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        for y in (0..h as usize).rev() {
            let row = y * f.stride;
            out.extend_from_slice(&f.data[row..row + w as usize * 4]);
        }
        std::fs::File::create(path)?.write_all(&out)
    }

    /// 探测要么给出采集源，要么给出带 adapter/output 信息的错误：报错必须可诊断。
    #[test]
    fn dxgi_probe_error_names_the_adapter() {
        let _g = crate::test_support::lock();
        let p = dxgi_probe();
        match p.outcome {
            Ok(src) => assert_eq!(src.backend(), "dxgi"),
            Err(e) => {
                eprintln!("dxgi unavailable: {e}");
                assert!(e.contains("adapter"), "error must name the adapter: {e}");
            }
        }
    }

    #[test]
    fn gdi_capture_matches_screen_size() {
        let _g = crate::test_support::lock();
        let cfg = CaptureCfg::default();
        let mut src = match GdiSource::open(&cfg) {
            Ok(s) => s,
            Err(e) => {
                // 无桌面会话时打不开，不视为失败。
                eprintln!("skip: {e}");
                return;
            }
        };
        let size = src.size();
        let mut f = Frame::new(size.w, size.h, rusttsc_common::PixelFmt::Bgra8888).expect("frame");
        let r = match src.capture(&mut f) {
            Ok(r) => r,
            Err(e) => {
                // 会话断开（Disc）时桌面不可访问，BitBlt 会失败；这属于环境状态，不是代码缺陷。
                eprintln!("skip: {e}");
                return;
            }
        };
        assert_eq!(r, Captured::Unknown);
        assert_eq!(f.data.len(), size.w as usize * 4 * size.h as usize);
    }
}
