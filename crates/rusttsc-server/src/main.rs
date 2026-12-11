#![allow(unsafe_code)]
//! 依赖探针：验证 ironrdp-server / windows / rcgen / windows-service 的实际 API 形态。
//! 验证完成后删除。

use ironrdp::pdu::rdp::capability_sets::{server_codecs_capabilities, BitmapCodecs};

fn main() {
    let codecs: BitmapCodecs = server_codecs_capabilities(&[]).expect("codecs");
    println!("codecs: {}", codecs.0.len());

    let ck = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).expect("cert");
    println!("cert pem bytes: {}", ck.cert.pem().len());
    println!("key pem bytes: {}", ck.signing_key.serialize_pem().len());

    probe_win();
    probe_audio();
    probe_dxgi();
    probe_service();
    probe_cliprdr();
}

// PrintWindow 在 windows 0.101 里被放到 Win32::Storage::Xps 下，直接声明为 user32 的符号。
windows::core::link!("user32.dll" "system" fn PrintWindow(
    hwnd: windows::Win32::Foundation::HWND,
    hdc: windows::Win32::Graphics::Gdi::HDC,
    flags: u32
) -> i32);

fn probe_win() {
    use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM};
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC,
        GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT,
        DIB_RGB_COLORS, SRCCOPY,
    };
    use windows::Win32::System::Environment::CreateEnvironmentBlock;
    use windows::Win32::System::RemoteDesktop::{
        WTSEnumerateSessionsW, WTSFreeMemory, WTSGetActiveConsoleSessionId, WTSQueryUserToken,
        WTS_SESSION_INFOW,
    };
    use windows::Win32::System::Threading::{
        CreateProcessAsUserW, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION,
        STARTUPINFOW,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetSystemMetrics, GetWindowRect, SM_CXSCREEN, SM_CYSCREEN, SW_SHOW,
    };

    unsafe {
        let w = GetSystemMetrics(SM_CXSCREEN);
        let h = GetSystemMetrics(SM_CYSCREEN);
        println!("screen: {w}x{h}");

        let hwnd = HWND(std::ptr::null_mut());
        let sdc = GetDC(Some(hwnd));
        let mdc = CreateCompatibleDC(Some(sdc));
        let bmp = CreateCompatibleBitmap(sdc, 8, 8);
        let old = SelectObject(mdc, bmp.into());
        let ok = BitBlt(mdc, 0, 0, 8, 8, Some(sdc), 0, 0, SRCCOPY | CAPTUREBLT);
        println!("bitblt ok: {}", ok.is_ok());

        let mut bi = BITMAPINFO::default();
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = 8;
        bi.bmiHeader.biHeight = -8;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        bi.bmiHeader.biCompression = BI_RGB.0;
        let mut buf = vec![0u8; 8 * 8 * 4];
        let lines = GetDIBits(
            mdc,
            bmp,
            0,
            8,
            Some(buf.as_mut_ptr().cast()),
            &mut bi,
            DIB_RGB_COLORS,
        );
        println!("getdibits lines: {lines}");

        let _ = PrintWindow(hwnd, mdc, PW_RENDERFULLCONTENT);

        let fg = GetForegroundWindow();
        let mut rc = windows::Win32::Foundation::RECT::default();
        let _ = GetWindowRect(fg, &mut rc);
        let mut ext = windows::Win32::Foundation::RECT::default();
        let _ = DwmGetWindowAttribute(
            fg,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut ext).cast::<core::ffi::c_void>(),
            std::mem::size_of::<windows::Win32::Foundation::RECT>() as u32,
        );
        println!("win rect {} {} {}", rc.left, rc.top, rc.right - rc.left);

        let inp = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 1,
                    dy: 1,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_MOVE,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        println!(
            "sendinput: {}",
            SendInput(&[inp], std::mem::size_of::<INPUT>() as i32)
        );

        SelectObject(mdc, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mdc);
        ReleaseDC(Some(hwnd), sdc);

        let mut sessions: *mut WTS_SESSION_INFOW = std::ptr::null_mut();
        let mut cnt = 0u32;
        if WTSEnumerateSessionsW(None, 0, 1, &mut sessions, &mut cnt).is_ok() {
            println!("wts sessions: {cnt}");
            WTSFreeMemory(sessions.cast());
        }
        println!("active console session: {}", WTSGetActiveConsoleSessionId());

        let mut token = HANDLE::default();
        println!(
            "wts query user token ok: {}",
            WTSQueryUserToken(0, &mut token).is_ok()
        );

        let mut env: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut desktop: Vec<u16> = "winsta0\\default\0".encode_utf16().collect();
        let mut si = STARTUPINFOW::default();
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        si.lpDesktop = windows::core::PWSTR(desktop.as_mut_ptr());
        let mut pi = PROCESS_INFORMATION::default();
        let mut cmd: Vec<u16> = "cmd.exe\0".encode_utf16().collect();
        let r = CreateProcessAsUserW(
            Some(token),
            None,
            Some(windows::core::PWSTR(cmd.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
            Some(env),
            None,
            &si,
            &mut pi,
        );
        println!("create process as user ok: {}", r.is_ok());
        if r.is_ok() {
            let _ = CloseHandle(pi.hProcess);
            let _ = CloseHandle(pi.hThread);
        }
        let _ = CreateEnvironmentBlock(&mut env, Some(token), false);
        let _ = (LPARAM(0), SW_SHOW);
    }
}

const PW_RENDERFULLCONTENT: u32 = 2;

fn probe_audio() {
    use windows::Win32::Media::Audio::{
        waveOutClose, waveOutOpen, waveOutPrepareHeader, waveOutWrite, CALLBACK_NULL, WAVEFORMATEX,
        WAVEHDR, WAVE_MAPPER,
    };
    unsafe {
        let fmt = WAVEFORMATEX {
            wFormatTag: 1,
            nChannels: 2,
            nSamplesPerSec: 44100,
            nAvgBytesPerSec: 44100 * 4,
            nBlockAlign: 4,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let mut h = windows::Win32::Media::Audio::HWAVEOUT::default();
        let r = waveOutOpen(Some(&mut h), WAVE_MAPPER, &fmt, None, None, CALLBACK_NULL);
        println!("waveOutOpen: {}", r == 0);
        let mut hdr = WAVEHDR::default();
        let _ = waveOutPrepareHeader(h, &mut hdr, std::mem::size_of::<WAVEHDR>() as u32);
        let _ = waveOutWrite(h, &mut hdr, std::mem::size_of::<WAVEHDR>() as u32);
        let _ = waveOutClose(h);
    }
}

fn probe_dxgi() {
    use windows::core::Interface;
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, ID3D11Device, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
    };
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput1, DXGI_ERROR_UNSUPPORTED,
    };
    unsafe {
        let factory: Result<IDXGIFactory1, _> = CreateDXGIFactory1();
        println!("dxgi factory: {}", factory.is_ok());
        if let Ok(f) = factory {
            if let Ok(ad) = f.EnumAdapters1(0) {
                let desc = ad.GetDesc1().unwrap_or_default();
                println!("adapter flags: {:#x}", desc.Flags);
                if let Ok(out) = ad.EnumOutputs(0) {
                    let _ = out.GetDesc();
                    let out1: IDXGIOutput1 = out.cast().unwrap();
                    let mut dev: Option<ID3D11Device> = None;
                    let hr = D3D11CreateDevice(
                        None,
                        D3D_DRIVER_TYPE_HARDWARE,
                        windows::Win32::Foundation::HMODULE(std::ptr::null_mut()),
                        D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                        Some(&[D3D_FEATURE_LEVEL_11_0]),
                        D3D11_SDK_VERSION,
                        Some(&mut dev),
                        None,
                        None,
                    );
                    println!("d3d11 device: {:?}", hr);
                    match out1.DuplicateOutput(dev.as_ref().unwrap()) {
                        Ok(d) => {
                            println!("duplication ok");
                            probe_acquire(&d);
                        }
                        Err(e) => println!(
                            "duplication err: {:#x} unsupported={}",
                            e.code().0,
                            e.code().0 == DXGI_ERROR_UNSUPPORTED.0
                        ),
                    }
                }
            }
        }
    }
}

fn probe_acquire(d: &windows::Win32::Graphics::Dxgi::IDXGIOutputDuplication) {
    use windows::Win32::Graphics::Dxgi::{
        IDXGIResource, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    };
    unsafe {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut res: Option<IDXGIResource> = None;
        let r = d.AcquireNextFrame(200, &mut info, &mut res);
        println!(
            "acquire: ok={} timeout={}",
            r.is_ok(),
            r.as_ref()
                .err()
                .map(|e| e.code().0 == DXGI_ERROR_WAIT_TIMEOUT.0)
                .unwrap_or(false)
        );
        if r.is_ok() {
            let _ = d.ReleaseFrame();
        }
    }
}

fn probe_service() {
    use windows_service::service::{ServiceAccess, ServiceState};
    use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
    println!(
        "service enums: {:?} {:?}",
        ServiceState::Stopped,
        ServiceAccess::QUERY_STATUS
    );
    let m = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT);
    println!("sc manager: {}", m.is_ok());
}

fn probe_cliprdr() {
    use ironrdp::cliprdr::backend::ClipboardMessage;
    let _ = std::mem::size_of::<ClipboardMessage>();
}
