# DXGI 诊断 6：宽矩阵对照 + 过程级状态（DPI/会话/窗口站），并把结果同时写到 stdout 与文件。
# 用法：python D:\RustTSC\dxgi_probe6.py

import ctypes
import os
import sys
from ctypes import POINTER, byref, sizeof, Structure, c_void_p, c_uint, c_int, WINFUNCTYPE

dxgi = ctypes.WinDLL("dxgi")
d3d11 = ctypes.WinDLL("d3d11")
ole32 = ctypes.WinDLL("ole32")
user32 = ctypes.WinDLL("user32")
dwmapi = ctypes.WinDLL("dwmapi")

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


class DXGI_ADAPTER_DESC1(Structure):
    _fields_ = [
        ("Description", ctypes.c_wchar * 128),
        ("VendorId", ctypes.c_uint), ("DeviceId", ctypes.c_uint),
        ("SubSysId", ctypes.c_uint), ("Revision", ctypes.c_uint),
        ("DedicatedVideoMemory", ctypes.c_size_t),
        ("DedicatedSystemMemory", ctypes.c_size_t),
        ("SharedSystemMemory", ctypes.c_size_t),
        ("LuidLow", ctypes.c_uint), ("LuidHigh", ctypes.c_int),
        ("Flags", ctypes.c_uint),
    ]


class DXGI_OUTPUT_DESC(Structure):
    _fields_ = [("DeviceName", ctypes.c_wchar * 32),
                ("DesktopCoordinates", ctypes.c_long * 4),
                ("AttachedToDesktop", ctypes.c_int),
                ("Rotation", ctypes.c_uint),
                ("Monitor", c_void_p)]


def main():
    lines = []

    def out(s):
        lines.append(str(s))

    out("pid=%d session=%s" % (os.getpid(), os.environ.get("SESSIONNAME")))
    comp = c_int(-1)
    dwmapi.DwmIsCompositionEnabled(byref(comp))
    out("DwmIsCompositionEnabled=%d SM_CXSCREEN=%d SM_CYSCREEN=%d"
        % (comp.value, user32.GetSystemMetrics(0), user32.GetSystemMetrics(1)))
    out("IsProcessDPIAware=%d" % user32.IsProcessDPIAware())

    fac = c_void_p()
    out("CreateDXGIFactory1 -> %s" % hx(dxgi.CreateDXGIFactory1(
        byref(gi("{770AAE78-F26F-4DBA-A829-253C83D1B387}")), byref(fac))))
    f = ctypes.cast(fac, POINTER(F1))
    ap = c_void_p()
    vf(f, 12, ctypes.c_long, (c_void_p, c_uint, c_void_p))(PF(f), c_uint(0), byref(ap))
    ad = ctypes.cast(ap, POINTER(A1))
    d1 = DXGI_ADAPTER_DESC1()
    vf(ad, 10, ctypes.c_long, (c_void_p, c_void_p))(PF(ad), byref(d1))
    out("adapter0: %s Vendor=0x%04X Device=0x%04X Flags=0x%X luid=%08X:%08X"
        % (d1.Description, d1.VendorId, d1.DeviceId, d1.Flags, d1.LuidHigh & 0xFFFFFFFF, d1.LuidLow))

    o = ctypes.cast(ctypes.c_void_p(), POINTER(O1))
    print("=" * 70)
    for a_i in (0, 1):
        ap2 = c_void_p()
        if vf(f, 12, ctypes.c_long, (c_void_p, c_uint, c_void_p))(PF(f), c_uint(a_i), byref(ap2)) < 0:
            out("adapter %d: EnumAdapters1 failed" % a_i)
            continue
        ad2 = ctypes.cast(ap2, POINTER(A1))
        d = DXGI_ADAPTER_DESC1()
        vf(ad2, 10, ctypes.c_long, (c_void_p, c_void_p))(PF(ad2), byref(d))
        for o_i in (0, 1):
            op = c_void_p()
            r = vf(ad2, 7, ctypes.c_long, (c_void_p, c_uint, c_void_p))(PF(ad2), c_uint(o_i), byref(op))
            if r < 0:
                out("adapter %d (%s Flags=0x%X) output %d: EnumOutputs -> %s"
                    % (a_i, d.Description, d.Flags, o_i, hx(r)))
                continue
            o = ctypes.cast(op, POINTER(O1))
            od = DXGI_OUTPUT_DESC()
            vf(o, 7, ctypes.c_long, (c_void_p, c_void_p))(PF(o), byref(od))
            out("adapter %d (%s Flags=0x%X) output %d (%s attached=%d rect=%d,%d-%d,%d)"
                % (a_i, d.Description, d.Flags, o_i, od.DeviceName, od.AttachedToDesktop,
                   od.DesktopCoordinates[0], od.DesktopCoordinates[1],
                   od.DesktopCoordinates[2], od.DesktopCoordinates[3]))
            r1, p1 = qi(o, gi("{00CDDEA8-939B-4B83-A340-A685226666CC}"))
            out("   QI IDXGIOutput1 -> %s" % hx(r1))
            if r1 < 0:
                continue
            o1 = ctypes.cast(p1, POINTER(O11))
            for label, adapter, drv, flags, lv in (
                ("NULL/HARDWARE/BGRA/11_0", None, 1, 0x20, (0xB000,)),
                ("NULL/HARDWARE/BGRA/11_1,11_0", None, 1, 0x20, (0xB100, 0xB000)),
                ("NULL/HARDWARE/BGRA/10_1", None, 1, 0x20, (0xA100,)),
                ("NULL/HARDWARE/BGRA/none", None, 1, 0x20, ()),
                ("WARP/BGRA/11_0", None, 5, 0x20, (0xB000,)),
                ("thisadapter/UNKNOWN/BGRA/11_0", ap2, 0, 0x20, (0xB000,)),
            ):
                dev = c_void_p()
                if lv:
                    arr = (c_int * len(lv))(*lv)
                    ptr, n = ctypes.cast(arr, c_void_p), len(lv)
                else:
                    ptr, n = None, 0
                rr = d3d11.D3D11CreateDevice(
                    c_void_p(None) if adapter is None else PF(adapter), drv, c_void_p(None),
                    c_uint(flags), ptr, c_uint(n), c_uint(7), byref(dev), None, None)
                if rr < 0:
                    out("   %-30s device -> %s" % (label, hx(rr)))
                    continue
                dupl = c_void_p()
                rj = vf(o1, 13, ctypes.c_long, (c_void_p, c_void_p, c_void_p))(
                    PF(o1), PF(dev), byref(dupl))
                out("   %-30s device OK ; DuplicateOutput -> %s" % (label, hx(rj)))
                if rj >= 0:
                    vf(dupl, 2, ctypes.c_long, (c_void_p,))(PF(dupl))
                vf(dev, 2, ctypes.c_long, (c_void_p,))(PF(dev))

    txt = "\n".join(lines)
    print(txt)
    with open(r"D:\RustTSC\dxgi_probe6_out.txt", "w", encoding="utf-8") as fh:
        fh.write(txt + "\n")


if __name__ == "__main__":
    main()
