# DXGI 对照实验 3：矩阵化试参数、开调试层看官方消息、查 display mode 与 IDXGIOutput5。
# 目的：区分「调用方式」与「环境限制」。
# 用法：python D:\RustTSC\dxgi_probe3.py

import ctypes
import os
import threading
import time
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
    _fields_ = [("d1", ctypes.c_ubyte * 4), ("d2", ctypes.c_ubyte * 2),
                ("d3", ctypes.c_ubyte * 2), ("d4", ctypes.c_ubyte * 8)]


def iid(s):
    g = GUID()
    ole32.IIDFromString(s, byref(g))
    return g


IID_FACTORY1 = iid("{770AAE78-F26F-4DBA-A829-253C83D1B387}")
IID_OUTPUT1 = iid("{00CDDEA8-939B-4B83-A340-A685226666CC}")
IID_OUTPUT2 = iid("{595E39D1-2724-4663-99B1-DA969DE28364}")
IID_OUTPUT3 = iid("{8A6BB301-7E7E-41F4-A8E0-5B32F7F99B78}")
IID_OUTPUT4 = iid("{3C8D99D1-4FBF-4181-A82C-AF66CA7EBA30}")
IID_OUTPUT5 = iid("{9B7E4C56-4730-4922-BD45-7E1E0B5D0F27}")
IID_ADAPTER1 = iid("{29038F61-3839-4626-91FD-086879011A05}")
IID_DXGIDEVICE = iid("{54EC77FA-1377-44E6-8C32-88FD5F44C84C}")
IID_IUNKNOWN = iid("{00000000-0000-0000-C000-000000000046}")


def hr(e):
    return e & 0xFFFFFFFF


def hx(e):
    return "0x%08X" % hr(e)


def msg(e):
    v = hr(e)
    if v >= 0x80000000:
        v -= 0x100000000
    return ctypes.FormatError(v).strip()


def P(x):
    return ctypes.cast(x, c_void_p)


def mk(name, n):
    return type(name, (Structure,), {"_fields_": [("_%d" % i, c_void_p) for i in range(n)]})


IDXGIFactory1 = mk("IDXGIFactory1", 15)
IDXGIAdapter1 = mk("IDXGIAdapter1", 11)
IDXGIOutput = mk("IDXGIOutput", 13)
IDXGIOutput1 = mk("IDXGIOutput1", 19)
IDXGIOutput2 = mk("IDXGIOutput2", 20)
IDXGIOutput5 = mk("IDXGIOutput5", 22)
IDXGIDevice = mk("IDXGIDevice", 10)
ID3D11Device = mk("ID3D11Device", 44)
IDXGIOutputDuplication = mk("IDXGIOutputDuplication", 12)

SLOT = sizeof(c_void_p)


def vfn(obj, index, restype, argtypes):
    vtbl = ctypes.cast(P(obj), POINTER(c_void_p))[0]
    fp = ctypes.cast(vtbl + index * SLOT, POINTER(c_void_p))[0]
    return WINFUNCTYPE(restype, *argtypes)(fp)


def release(obj, index=2):
    return vfn(obj, index, ctypes.c_long, (c_void_p,))(P(obj))


def qi(obj, g):
    out = c_void_p()
    r = vfn(obj, 0, ctypes.c_long, (c_void_p, c_void_p, c_void_p))(P(obj), byref(g), byref(out))
    return r, out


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


class RECT(Structure):
    _fields_ = [("left", ctypes.c_long), ("top", ctypes.c_long),
                ("right", ctypes.c_long), ("bottom", ctypes.c_long)]


class DXGI_OUTPUT_DESC(Structure):
    _fields_ = [("DeviceName", ctypes.c_wchar * 32),
                ("DesktopCoordinates", RECT),
                ("AttachedToDesktop", ctypes.c_int),
                ("Rotation", ctypes.c_uint),
                ("Monitor", c_void_p)]


class DXGI_MODE_DESC(Structure):
    _fields_ = [("Width", ctypes.c_uint), ("Height", ctypes.c_uint),
                ("RefreshRate", ctypes.c_uint * 2), ("Format", ctypes.c_uint),
                ("ScanlineOrdering", ctypes.c_uint), ("Scaling", ctypes.c_uint)]


DH = 1
DWARP = 5
DUNKNOWN = 0
BGRA = 0x20
DEBUG = 0x1
SDK = 7


def create_device(adapter, driver, flags=BGRA):
    dev = c_void_p()
    levels = (c_int * 3)(0xB100, 0xB000, 0xA100)
    r = d3d11.D3D11CreateDevice(
        c_void_p(None) if adapter is None else P(adapter), driver, c_void_p(None), c_uint(flags),
        ctypes.cast(levels, c_void_p), c_uint(3), c_uint(SDK), byref(dev), None, None)
    return r, dev


def luid_of_device(dev):
    dv = c_void_p()
    r = qi(dev, IID_DXGIDEVICE)
    if r[0] < 0:
        return "no IDXGIDevice (%s)" % hx(r[0])
    d = ctypes.cast(r[1], POINTER(IDXGIDevice))
    ial = c_void_p()
    ral = vfn(d, 7, ctypes.c_long, (c_void_p, c_void_p))(P(d), byref(ial))
    s = "GetAdapter -> %s" % hx(ral)
    if ral >= 0 and ial:
        ad = ctypes.cast(ial, POINTER(IDXGIAdapter1))
        dd = DXGI_ADAPTER_DESC1()
        vfn(ad, 10, ctypes.c_long, (c_void_p, c_void_p))(P(ad), byref(dd))
        s = "%s luid=%08X:%08X Flags=0x%X" % (dd.Description, dd.LuidHigh & 0xFFFFFFFF,
                                              dd.LuidLow, dd.Flags)
        release(ial)
    release(r[1])
    return s


def main():
    print("=" * 78)
    print("DXGI probe 3: parameter matrix + debug layers + display modes")
    print("=" * 78)
    fac_p = c_void_p()
    r = dxgi.CreateDXGIFactory1(byref(IID_FACTORY1), byref(fac_p))
    print("CreateDXGIFactory1 -> %s" % hx(r))
    fac = ctypes.cast(fac_p, POINTER(IDXGIFactory1))
    enum_adapters = vfn(fac, 12, ctypes.c_long, (c_void_p, c_uint, c_void_p))
    ad_p = c_void_p()
    enum_adapters(P(fac), c_uint(0), byref(ad_p))
    ad = ctypes.cast(ad_p, POINTER(IDXGIAdapter1))
    d1 = DXGI_ADAPTER_DESC1()
    vfn(ad, 10, ctypes.c_long, (c_void_p, c_void_p))(P(ad), byref(d1))
    print("adapter 0: %s Flags=0x%X luid=%08X:%08X" % (d1.Description, d1.Flags,
                                                       d1.LuidHigh & 0xFFFFFFFF, d1.LuidLow))
    enum_outputs = vfn(ad, 7, ctypes.c_long, (c_void_p, c_uint, c_void_p))
    o_p = c_void_p()
    ro = enum_outputs(P(ad), c_uint(0), byref(o_p))
    print("EnumOutputs(0) -> %s %s" % (hx(ro), msg(ro) if ro < 0 else ""))
    if ro < 0:
        return
    o = ctypes.cast(o_p, POINTER(IDXGIOutput))
    od = DXGI_OUTPUT_DESC()
    vfn(o, 7, ctypes.c_long, (c_void_p, c_void_p))(P(o), byref(od))
    print("output 0: %s rect=(%d,%d)-(%d,%d) attached=%d rotation=%d"
          % (od.DeviceName, od.DesktopCoordinates.left, od.DesktopCoordinates.top,
             od.DesktopCoordinates.right, od.DesktopCoordinates.bottom,
             od.AttachedToDesktop, od.Rotation))

    print("")
    print("--- interface support on this output ---")
    for nm, g in (("IUnknown", IID_IUNKNOWN), ("IDXGIOutput", iid("{AE02EEDB-C735-4690-8D52-5A8DC20213AA}")),
                  ("IDXGIOutput1", IID_OUTPUT1), ("IDXGIOutput2", IID_OUTPUT2),
                  ("IDXGIOutput3", IID_OUTPUT3), ("IDXGIOutput4", IID_OUTPUT4),
                  ("IDXGIOutput5", IID_OUTPUT5)):
        rr, _ = qi(o, g)
        print("  QI %-12s -> %s %s" % (nm, hx(rr), "" if rr < 0 else "OK"))
    rr, adout = qi(o, IID_ADAPTER1)
    print("  QI IDXGIAdapter1 (expected E_NOINTERFACE) -> %s" % hx(rr))
    if rr >= 0 and adout:
        release(adout)

    print("")
    print("--- display mode list ---")
    n = c_uint(0)
    vfn(o, 8, ctypes.c_long, (c_void_p, c_uint, c_uint, c_void_p, c_void_p))(
        P(o), c_uint(87), c_uint(0), byref(n), None)  # DXGI_FORMAT_B8G8R8A8_UNORM=87
    print("  GetDisplayModeList count -> %d" % n.value)
    if n.value:
        arr = (DXGI_MODE_DESC * n.value)()
        r2 = vfn(o, 8, ctypes.c_long, (c_void_p, c_uint, c_uint, c_void_p, c_void_p))(
            P(o), c_uint(87), c_uint(0), byref(n), ctypes.cast(arr, c_void_p))
        print("  GetDisplayModeList -> %s" % hx(r2))
        for i in range(min(n.value, 4)):
            m = arr[i]
            print("    mode %d: %dx%d @ %d/%d Hz" % (i, m.Width, m.Height,
                                                     m.RefreshRate[1], m.RefreshRate[0]))

    r, o1p = qi(o, IID_OUTPUT1)
    print("")
    print("QI IDXGIOutput1 -> %s" % hx(r))
    o1 = ctypes.cast(o1p, POINTER(IDXGIOutput1))
    dupl_fn = vfn(o1, 13, ctypes.c_long, (c_void_p, c_void_p, c_void_p))

    print("")
    print("--- device x DuplicateOutput matrix ---")
    variants = [
        ("NULL adapter / HARDWARE / BGRA", None, DH, BGRA),
        ("NULL adapter / WARP / BGRA", None, DWARP, BGRA),
        ("NULL adapter / HARDWARE / 0", None, DH, 0),
        ("NULL adapter / HARDWARE / BGRA|DEBUG", None, DH, BGRA | DEBUG),
        ("adapter0 / UNKNOWN / BGRA", ad, DUNKNOWN, BGRA),
        ("adapter0 / UNKNOWN / 0", ad, DUNKNOWN, 0),
        ("NULL adapter / UNKNOWN / BGRA", None, DUNKNOWN, BGRA),
    ]
    devs = []
    for label, a, drv, fl in variants:
        rd, dev = create_device(a, drv, fl)
        if rd < 0:
            print("  %-38s device FAILED %s %s" % (label, hx(rd), msg(rd)))
            continue
        print("  %-38s device OK ; device->adapter: %s" % (label, luid_of_device(dev)))
        devs.append((label, dev))

    for label, dev in devs:
        dupl = c_void_p()
        rd = dupl_fn(P(o1), P(dev), byref(dupl))
        tag = "OK" if rd >= 0 else msg(rd)
        print("  %-38s DuplicateOutput -> %s %s" % (label, hx(rd), tag))
        if rd >= 0 and dupl:
            release(dupl)
    print("")
    print("--- 5 attempts in a row, same device (transient check) ---")
    if devs:
        dev = devs[0][1]
        for k in range(5):
            dupl = c_void_p()
            rd = dupl_fn(P(o1), P(dev), byref(dupl))
            print("  try %d -> %s" % (k, hx(rd)))
            if rd >= 0 and dupl:
                release(dupl)
            time.sleep(0.2)

    print("")
    print("--- same thing on a fresh thread (capture thread) ---")

    def child():
        f2p = c_void_p()
        dxgi.CreateDXGIFactory1(byref(IID_FACTORY1), byref(f2p))
        f2 = ctypes.cast(f2p, POINTER(IDXGIFactory1))
        ea = vfn(f2, 12, ctypes.c_long, (c_void_p, c_uint, c_void_p))
        ap = c_void_p()
        ea(P(f2), c_uint(0), byref(ap))
        a2 = ctypes.cast(ap, POINTER(IDXGIAdapter1))
        eo = vfn(a2, 7, ctypes.c_long, (c_void_p, c_uint, c_void_p))
        op2 = c_void_p()
        eo(P(a2), c_uint(0), byref(op2))
        oo = ctypes.cast(op2, POINTER(IDXGIOutput))
        r5, oo1p = qi(oo, IID_OUTPUT1)
        print("  [child] QI IDXGIOutput1 -> %s" % hx(r5))
        if r5 < 0:
            return
        oo1 = ctypes.cast(oo1p, POINTER(IDXGIOutput1))
        f = vfn(oo1, 13, ctypes.c_long, (c_void_p, c_void_p, c_void_p))
        rd, dv = create_device(None, DH, BGRA)
        dp = c_void_p()
        rr = f(P(oo1), P(dv), byref(dp))
        print("  [child] DuplicateOutput -> %s %s" % (hx(rr), msg(rr) if rr < 0 else ""))
        if rr >= 0 and dp:
            release(dp)
        if rd >= 0:
            release(dv)

    t = threading.Thread(target=child)
    t.start()
    t.join()

    print("")
    print("--- Is there any other process holding a duplication? (informational) ---")
    print("done")


if __name__ == "__main__":
    main()
