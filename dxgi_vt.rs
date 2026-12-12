// 最小验证：CreateDXGIFactory1 + EnumAdapters1 两步，确认裸 FFI 通路的 vtable 下标正确。
// 用法：rustc -O -o D:\dxgi_vt.exe D:\RustTSC\dxgi_vt.rs

#![allow(non_snake_case, non_camel_case_types)]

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

#[link(name = "dxgi")]
extern "system" {
    fn CreateDXGIFactory1(riid: *const GUID, out: *mut *mut c_void) -> HRESULT;
}

unsafe fn vfn(obj: *mut c_void, i: usize) -> *const c_void {
    let vt = *(obj as *const *const c_void);
    p!("    [dbg] vtable @{:p}", vt);
    *(vt.add(i) as *const *const c_void)
}

fn main() {
    unsafe {
        let mut fac: *mut c_void = std::ptr::null_mut();
        let r = CreateDXGIFactory1(&IID_IDXGIFACTORY1, &mut fac);
        p!("CreateDXGIFactory1 -> 0x{:08X} ptr={:p}", r as u32, fac);
        if r < 0 || fac.is_null() {
            return;
        }
        let fp = vfn(fac, 12);
        p!("EnumAdapters1 fp = {:p}", fp);
        let enum_adapters1: extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(fp);
        let mut ad: *mut c_void = std::ptr::null_mut();
        let ra = enum_adapters1(fac, 0, &mut ad);
        p!("EnumAdapters1(0) -> 0x{:08X} adapter={:p}", ra as u32, ad);
        let ra1 = enum_adapters1(fac, 1, &mut ad);
        p!("EnumAdapters1(1) -> 0x{:08X} adapter={:p}", ra1 as u32, ad);
        p!("done");
    }
}
