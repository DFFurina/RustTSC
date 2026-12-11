#![allow(unsafe_code)]
//! 原因：GDI / DXGI 采屏入口在 windows crate 里都是 unsafe fn（裸句柄、裸指针缓冲），
//! 这里集中封装句柄生命周期、DIB 缓冲与 COM 对象，业务层只拿 `Frame`。
//!
//! GDI 路径：BitBlt 桌面向内存 DC → GetDIBits 取 BGRA；窗口模式用 PrintWindow。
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
    CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput1, IDXGIResource, DXGI_ERROR_ACCESS_LOST,
    DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    StretchBlt,
    GetWindowDC, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT,
    DIB_RGB_COLORS, HDC, SRCCOPY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetSystemMetrics, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    IsWindowVisible, PW_RENDERFULLCONTENT, SM_CXSCREEN, SM_CYSCREEN,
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
    /// 变化探测：缩小到 1/8 的内存位图。
    ///
    /// 整帧 `GetDIBits` 在 1080p 上要 ~21 ms CPU，静止画面下纯属白干。先在 1/8
    /// 的画面上比一次（数据量 1/64，约 13 万字节），没变化就直接返回
    /// `Captured::Unchanged`，整帧回读整段省掉。
    probe_dc: HDC,
    probe_bmp: windows::Win32::Graphics::Gdi::HBITMAP,
    probe_old: windows::Win32::Graphics::Gdi::HGDIOBJ,
    /// 上一次探测画面。`None` 表示还没有基准，首次必然按「有变化」处理。
    probe_base: Option<Vec<u8>>,
    /// 本次探测画面，复用避免每帧分配。
    probe_buf: Vec<u8>,
}

/// 变化探测的缩小倍数：1/8 后像素数是 1/64。
const PROBE_SHIFT: u32 = 3;
/// 探测画面的最小边长，太小会把变化抹平。
const PROBE_MIN_SIDE: i32 = 32;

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
            let mut src = Self {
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
                probe_dc: HDC::default(),
                probe_bmp: windows::Win32::Graphics::Gdi::HBITMAP::default(),
                probe_old: windows::Win32::Graphics::Gdi::HGDIOBJ::default(),
                probe_base: None,
                probe_buf: Vec::new(),
            };
            // 探测位图建不起来不是致命问题：退回全量整帧路径即可。
            if let Err(e) = src.retarget_probe(size) {
                warn!(error = %e, "change probe unavailable; every frame will do a full readback");
            }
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
        // 探测位图与分辨率绑定，一起重建。
        self.retarget_probe(cur)
    }

    /// 探测画面的尺寸。
    fn probe_size(&self) -> (i32, i32) {
        let w = ((self.buf_size.w >> PROBE_SHIFT) as i32).max(PROBE_MIN_SIDE);
        let h = ((self.buf_size.h >> PROBE_SHIFT) as i32).max(PROBE_MIN_SIDE);
        (w, h)
    }

    /// 重建探测位图与缓冲。
    fn retarget_probe(&mut self, _cur: Size) -> Result<()> {
        let (pw, ph) = self.probe_size();
        // SAFETY: 探测 DC 与位图由本结构体持有，重建时先摘掉旧位图再删，时序安全。
        unsafe {
            if !self.probe_old.is_invalid() {
                SelectObject(self.probe_dc, self.probe_old);
                self.probe_old = windows::Win32::Graphics::Gdi::HGDIOBJ::default();
            }
            if !self.probe_bmp.is_invalid() {
                let _ = DeleteObject(self.probe_bmp.into());
                self.probe_bmp = windows::Win32::Graphics::Gdi::HBITMAP::default();
            }
            if self.probe_dc.is_invalid() {
                self.probe_dc = CreateCompatibleDC(Some(self.screen));
                if self.probe_dc.is_invalid() {
                    return Err(ServerError::Capture(
                        "CreateCompatibleDC(probe) failed".into(),
                    ));
                }
            }
            let bmp = CreateCompatibleBitmap(self.screen, pw, ph);
            if bmp.is_invalid() {
                return Err(ServerError::Capture(
                    "CreateCompatibleBitmap(probe) failed".into(),
                ));
            }
            self.probe_bmp = bmp;
            self.probe_old = SelectObject(self.probe_dc, bmp.into());
        }
        // 换尺寸后旧基准作废，下一帧必须整帧走一次。
        self.probe_base = None;
        self.probe_buf.clear();
        self.probe_buf.resize(pw as usize * 4 * ph as usize, 0);
        Ok(())
    }

    /// 把当前画面缩小画进探测位图并读回 `probe_buf`。
    ///
    /// 返回 false 表示这次探测不可用（调用方必须退回整帧路径，不能当成"没变化"）。
    fn grab_probe(&mut self) -> bool {
        let (pw, ph) = self.probe_size();
        if self.probe_buf.len() != pw as usize * 4 * ph as usize {
            return false;
        }
        let src = if self.target_dc.is_invalid() {
            self.screen
        } else {
            self.target_dc
        };
        // SAFETY: 两个 DC 与位图都由本结构体持有且在使用期间有效；目标尺寸取自
        // probe_size，与探测位图实际尺寸一致；读回缓冲长度按同一尺寸校验过。
        unsafe {
            // GDI 的返回值是 BOOL（非零为成功），windows crate 包成 BOOL 类型。
            let blit = StretchBlt(
                self.probe_dc,
                0,
                0,
                pw,
                ph,
                Some(src),
                0,
                0,
                self.buf_size.w as i32,
                self.buf_size.h as i32,
                SRCCOPY,
            );
            if !blit.as_bool() {
                return false;
            }
            let mut bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: pw,
                    biHeight: -ph, // 负数 = 自上而下
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            GetDIBits(
                self.probe_dc,
                self.probe_bmp,
                0,
                ph as u32,
                Some(self.probe_buf.as_mut_ptr().cast()),
                &mut bi,
                DIB_RGB_COLORS,
            ) != 0
        }
    }

    /// 变化探测：画面与上一次相比是否变了。
    ///
    /// 没有基准（刚打开或刚重建）时返回 true，保证第一帧一定走整帧路径。
    fn probe_changed(&mut self) -> bool {
        let changed = match &self.probe_base {
            None => true,
            Some(prev) => prev.as_slice() != self.probe_buf.as_slice(),
        };
        if changed {
            // 克隆一次 13 万字节（1080p）只在真有变化时发生，可忽略；
            // 没变化时一次分配都不做。
            self.probe_base = Some(self.probe_buf.clone());
        }
        changed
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
        // 变化探测：先花 ~0.3 ms 比一次 1/8 画面，没变化就不做 21 ms 的整帧回读。
        // 探测位图缺失（建失败）时 probe_size 与缓冲长度不匹配，probe_changed 会
        // 直接返回 true，等价于退回全量路径。
        if !self.probe_dc.is_invalid() && self.grab_probe() && !self.probe_changed() {
            return Ok(Captured::Unchanged);
        }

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
            if !self.probe_old.is_invalid() {
                SelectObject(self.probe_dc, self.probe_old);
            }
            let _ = DeleteObject(self.probe_bmp.into());
            if !self.probe_dc.is_invalid() {
                let _ = DeleteDC(self.probe_dc);
            }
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

impl DxgiSource {
    /// 打开 Desktop Duplication；无 GPU / 无交互桌面 / 无输出时返回 Err。
    pub fn open() -> Result<Box<dyn FrameSource>> {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()
                .map_err(|e| ServerError::Unsupported(format!("dxgi factory: {e}")))?;
            let adapter = factory
                .EnumAdapters1(0)
                .map_err(|e| ServerError::Unsupported(format!("dxgi adapter: {e}")))?;
            let output = adapter
                .EnumOutputs(0)
                .map_err(|e| ServerError::Unsupported(format!("dxgi output: {e}")))?;
            let desc = output
                .GetDesc()
                .map_err(|e| ServerError::Unsupported(format!("dxgi output desc: {e}")))?;
            let width =
                (desc.DesktopCoordinates.right - desc.DesktopCoordinates.left).max(1) as u32;
            let height =
                (desc.DesktopCoordinates.bottom - desc.DesktopCoordinates.top).max(1) as u32;

            let mut dev: Option<ID3D11Device> = None;
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                windows::Win32::Foundation::HMODULE(std::ptr::null_mut()),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut dev),
                None,
                None,
            )
            .map_err(|e| ServerError::Unsupported(format!("d3d11 device: {e}")))?;
            let device =
                dev.ok_or_else(|| ServerError::Unsupported("d3d11 device missing".into()))?;
            let context = device
                .GetImmediateContext()
                .map_err(|e| ServerError::Unsupported(format!("d3d11 context: {e}")))?;
            let out1: IDXGIOutput1 = output
                .cast()
                .map_err(|e| ServerError::Unsupported(format!("dxgi output1: {e}")))?;
            let dupl = out1
                .DuplicateOutput(&device)
                .map_err(|e| ServerError::Unsupported(format!("duplicate output: {e}")))?;

            let td = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: windows::Win32::Graphics::Direct3D11::D3D11_CPU_ACCESS_READ.0
                    as u32,
                MiscFlags: 0,
            };
            let mut staging: Option<ID3D11Texture2D> = None;
            device
                .CreateTexture2D(&raw const td, None, Some(&mut staging))
                .map_err(|e| ServerError::Unsupported(format!("staging texture: {e}")))?;
            let staging = staging
                .ok_or_else(|| ServerError::Unsupported("staging texture missing".into()))?;

            debug!(width, height, "dxgi duplication ready");
            let size = Size::new(width, height);
            Ok(Box::new(Self {
                device,
                context,
                dupl,
                staging,
                size,
            }))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gdi_capture_matches_screen_size() {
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
