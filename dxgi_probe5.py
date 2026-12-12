# DXGI 诊断 5：按仓库调用方式（FL 11_0 单档、BGRA support）逐一对照，看 Rust 侧的
# E_INVALIDARG(0x80070057) 能不能在 Python 里复现。
# 用法：python D:\RustTSC\dxgi_probe5.py

import ctypes
from ctypes import POINTER, byref, sizeof, Structure, c_void_p, c_uint, c_int, WINFUNCTYPE

dxgi = ctypes.WinDLL("dxgi")
d3d11 = ctypes.WinDLL("d3d11")
ole32 = ctypes.WinDLL("ole32")

dxgi.CreateDXGIFactory1.restype = ctypes.c_long
dxgi.CreateDXGIFactory1.argtypes = [c_void_p, c_void_p]
d3d11.D3D11CreateDevice.restype = ctypes.c_long
d3d11.D3D11CreateDevice.argtypes = [
    c_void_p, c_int, c_void_p, c_uint, c_void_p, c_uint, c_uint, c_void_p, c_void_p, c_void_p,
]
ole32.IIDFromString.restype = ctypes.c_long
ole32.IIDFromString.argtypes = [ctypes.c_wchar_p, c_void_p]


class GUID(Structure):
    _fields_ = [("a", ctypes.c_ubyte * 4), ("b", ctypes.c_ubyte * 2),
                ("c", ctypes.c_ubyte * 2), ("d", ctypes.c_ubyte * 8)]


def gi(s):
    g = GUID()
    ole32.IIDFromString(s, byref(g))
    return g


def PF(x):
    return ctypes.cast(x, c_void_p)


def mk(n, k):
    return type(n, (Structure,), {"_fields_": [("_%d" % i, c_void_p) for i in range(k)]})


F1 = mk("F1", 15)
A1 = mk("A1", 11)
O1 = mk("O1", 13)
O11 = mk("O11", 19)
SLOT = sizeof(c_void_p)


def vf(o, i, rt, at):
    vt = ctypes.cast(PF(o), POINTER(c_void_p))[0]
    fp = ctypes.cast(vt + i * SLOT, POINTER(c_void_p))[0]
    return WINFUNCTYPE(rt, *at)(fp)


def qi(o, g):
    p = c_void_p()
    r = vf(o, 0, ctypes.c_long, (c_void_p, c_void_p, c_void_p))(PF(o), byref(g), byref(p))
    return r, p


def hx(e):
    return "0x%08X" % (e & 0xFFFFFFFF)


def main():
    fac = c_void_p()
    dxgi.CreateDXGIFactory1(byref(gi("{770AAE78-F26F-4DBA-A829-253C83D1B387}")), byref(fac))
    f = ctypes.cast(fac, POINTER(F1))
    ap = c_void_p()
    vf(f, 12, ctypes.c_long, (c_void_p, c_uint, c_void_p))(PF(f), c_uint(0), byref(ap))
    ad = ctypes.cast(ap, POINTER(A1))
    op = c_void_p()
    vf(ad, 7, ctypes.c_long, (c_void_p, c_uint, c_void_p))(PF(ad), c_uint(0), byref(op))
    o = ctypes.cast(op, POINTER(O1))
    r, p1 = qi(o, gi("{00CDDEA8-939B-4B83-A340-A685226666CC}"))
    print("QI IDXGIOutput1 -> %s" % hx(r))
    o1 = ctypes.cast(p1, POINTER(O11))

    # 与 capture_win.rs 完全一致的调用：FL 数组只有 11_0，BGRA_SUPPORT，adapter 传 NULL
    variants = [
        ("rust-exact: NULL/HARDWARE/[11_0]/BGRA", None, 1, 0x20, (0xB000,), 1),
        ("NULL/HARDWARE/[11_0]/0", None, 1, 0x0, (0xB000,), 1),
        ("NULL/WARP/[11_0]/BGRA", None, 5, 0x20, (0xB000,), 1),
        ("adapter0/UNKNOWN/[11_0]/BGRA", ap, 0, 0x20, (0xB000,), 1),
        ("NULL/HARDWARE/[11_1,11_0,10_1]/BGRA", None, 1, 0x20, (0xB100, 0xB000, 0xA100), 3),
    ]
    for label, adapter, drv, flags, levels, n in variants:
        dev = c_void_p()
        lv = (c_int * len(levels))(*levels)
        rr = d3d11.D3D11CreateDevice(
            c_void_p(None) if adapter is None else PF(adapter), drv, c_void_p(None),
            c_uint(flags), ctypes.cast(lv, c_void_p), c_uint(n), c_uint(7),
            byref(dev), None, None)
        if rr < 0:
            print("  %-42s device -> %s" % (label, hx(rr)))
            continue
        d = c_void_p()
        rj = vf(o1, 13, ctypes.c_long, (c_void_p, c_void_p, c_void_p))(PF(o1), PF(dev), byref(d))
        print("  %-42s device OK ; DuplicateOutput -> %s" % (label, hx(rj)))


if __name__ == "__main__":
    main()
