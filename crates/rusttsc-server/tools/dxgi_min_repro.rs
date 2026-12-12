// 极简 DXGI DuplicateOutput 复现：不用任何 crate，直接 rustc 编译，只调 dxgi.dll / d3d11.dll。
//
// 用途：判断 Rust 侧 0x80070057 与 Python/ctypes 侧 0x887A0001 的差异是否来自运行时。
// 现状（2026-12-12）：这份裸 FFI 版本在本机建 vtable 时崩（access violation），
// 判定由 tools/dxgi_probe.py 给出，本文件留作继续追这个 HRESULT 差异的起点。
//
// 用法：rustc -O -o %TEMP%\dxgi_min.exe crates\rusttsc-server\tools\dxgi_min_repro.rs

#![allow(non_snake_case, non_camel_case_types, dead_code)]

use std::ffi::c_void;
use std::io::Write;

macro_rules! p {
    ($($a:tt)*) => {{
        println!($($a)*);
        let _ = std::io::stdout().flush();
    }};
}

type HRESULT = i32;

#[repr(C)]
struct GUID {
    d1: u32,
    d2: u16,
    d3: u16,
    d4: [u8; 8],
}

const IID_IDXGIFACTORY1: GUID = GUID {
    d1: 0x770aae78,
    d2: 0xf26f,
    d3: 0x4dba,
    d4: [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87],
};
const IID_IDXGIOUTPUT1: GUID = GUID {
    d1: 0x00cddea8,
    d2: 0x939b,
    d3: 0x4b83,
    d4: [0xa3, 0x40, 0xa6, 0x85, 0x22, 0x66, 0x66, 0xcc],
};

#[repr(C)]
struct DXGI_DESC_W {
    desc: [u16; 128],
    vendor: u32,
    device: u32,
    subsys: u32,
    revision: u32,
    dvm: usize,
    dsm: usize,
    ssm: usize,
    luid_low: u32,
    luid_high: i32,
    flags: u32,
}

#[repr(C)]
struct DXGI_OUTPUT_DESC {
    name: [u16; 32],
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    attached: i32,
    rotation: u32,
    monitor: *mut c_void,
}

#[link(name = "dxgi")]
extern "system" {
    fn CreateDXGIFactory1(riid: *const GUID, out: *mut *mut c_void) -> HRESULT;
}

#[link(name = "d3d11")]
extern "system" {
    fn D3D11CreateDevice(
        adapter: *mut c_void,
        driver_type: i32,
        software: *mut c_void,
        flags: u32,
        levels: *const i32,
        level_count: u32,
        sdk: u32,
        device: *mut *mut c_void,
        got_level: *mut i32,
        context: *mut *mut c_void,
    ) -> HRESULT;
}

/// COM 对象首字段是 vtable 指针，取第 i 个函数。
unsafe fn vfn(obj: *mut c_void, i: usize) -> *const c_void {
    let vt = *(obj as *const *const c_void);
    *(vt.add(i) as *const *const c_void)
}

fn wide(v: &[u16]) -> String {
    let n = v.iter().position(|c| *c == 0).unwrap_or(v.len());
    String::from_utf16_lossy(&v[..n])
}

fn main() {
    unsafe {
        let mut fac: *mut c_void = std::ptr::null_mut();
        let r = CreateDXGIFactory1(&IID_IDXGIFACTORY1, &mut fac);
        p!("CreateDXGIFactory1 -> 0x{:08X}", r as u32);
        if r < 0 || fac.is_null() {
            return;
        }
        let enum_adapters1: extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(vfn(fac, 12));
        let mut ai = 0u32;
        loop {
            let mut ad: *mut c_void = std::ptr::null_mut();
            let ra = enum_adapters1(fac, ai, &mut ad);
            if ra < 0 {
                p!("EnumAdapters1({}) -> 0x{:08X} (end)", ai, ra as u32);
                break;
            }
            let get_desc1: extern "system" fn(*mut c_void, *mut DXGI_DESC_W) -> HRESULT =
                std::mem::transmute(vfn(ad, 10));
            let mut d = std::mem::zeroed::<DXGI_DESC_W>();
            let rd1 = get_desc1(ad, &mut d);
            p!(
                "adapter {}: {} vendor=0x{:04X} device=0x{:04X} flags=0x{:X} luid={:08X}:{:08X} (GetDesc1=0x{:08X})",
                ai,
                wide(&d.desc),
                d.vendor,
                d.device,
                d.flags,
                d.luid_high as u32,
                d.luid_low,
                rd1 as u32
            );
            p!("  adapter ptr = {:p}", ad);
            let enum_outputs: extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(vfn(ad, 7));
            let mut oi = 0u32;
            loop {
                let mut out: *mut c_void = std::ptr::null_mut();
                let ro = enum_outputs(ad, oi, &mut out);
                if ro < 0 {
                    p!("  EnumOutputs({}) -> 0x{:08X} (end)", oi, ro as u32);
                    break;
                }
                let get_out_desc: extern "system" fn(*mut c_void, *mut DXGI_OUTPUT_DESC) -> HRESULT =
                    std::mem::transmute(vfn(out, 7));
                let mut od = std::mem::zeroed::<DXGI_OUTPUT_DESC>();
                get_out_desc(out, &mut od);
                p!(
                    "  output {}: {} rect=({},{})-({},{}) attached={} rot={}",
                    oi,
                    wide(&od.name),
                    od.left,
                    od.top,
                    od.right,
                    od.bottom,
                    od.attached,
                    od.rotation
                );
                let mut o1: *mut c_void = std::ptr::null_mut();
                let qi: extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT =
                    std::mem::transmute(vfn(out, 0));
                let rq = qi(out, &IID_IDXGIOUTPUT1, &mut o1);
                p!("    QI IDXGIOutput1 -> 0x{:08X}", rq as u32);
                if rq >= 0 {
                    let dup: extern "system" fn(
                        *mut c_void,
                        *mut c_void,
                        *mut *mut c_void,
                    ) -> HRESULT = std::mem::transmute(vfn(o1, 13));
                    let cases: [(&str, *mut c_void, i32, u32, i32); 5] = [
                        ("NULL/HARDWARE/[11_0]/BGRA", std::ptr::null_mut(), 1, 0x20, 0xB000),
                        ("NULL/WARP/[11_0]/BGRA", std::ptr::null_mut(), 5, 0x20, 0xB000),
                        ("this/HARDWARE/[11_0]/BGRA", ad, 1, 0x20, 0xB000),
                        ("this/UNKNOWN/[11_0]/BGRA", ad, 0, 0x20, 0xB000),
                        ("NULL/HARDWARE/[11_0]/0", std::ptr::null_mut(), 1, 0x0, 0xB000),
                    ];
                    for (label, adapter, dtype, flags, lvl) in cases {
                        let levels = [lvl];
                        let mut dev: *mut c_void = std::ptr::null_mut();
                        let rd = D3D11CreateDevice(
                            adapter,
                            dtype,
                            std::ptr::null_mut(),
                            flags,
                            levels.as_ptr(),
                            1,
                            7,
                            &mut dev,
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                        );
                        if rd < 0 {
                            p!("      {:<28} device -> 0x{:08X}", label, rd as u32);
                            continue;
                        }
                        let mut dupl: *mut c_void = std::ptr::null_mut();
                        let rj = dup(o1, dev, &mut dupl);
                        p!(
                            "      {:<28} device OK ; DuplicateOutput -> 0x{:08X}",
                            label,
                            rj as u32
                        );
                        if rj >= 0 && !dupl.is_null() {
                            let rel: extern "system" fn(*mut c_void) -> u32 =
                                std::mem::transmute(vfn(dupl, 2));
                            rel(dupl);
                        }
                        if !dev.is_null() {
                            let rel: extern "system" fn(*mut c_void) -> u32 =
                                std::mem::transmute(vfn(dev, 2));
                            rel(dev);
                        }
                    }
                }
                oi += 1;
            }
            ai += 1;
        }
    }
}
