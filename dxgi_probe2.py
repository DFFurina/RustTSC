# DXGI 细分对照实验：GUID 用 IIDFromString 构造，分别测 QI、DuplicateOutput、线程、以及
# D3D11CreateDevice 的 adapter 参数。
# 用法：python D:\RustTSC\dxgi_probe2.py

import ctypes
import threading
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
    r = ole32.IIDFromString(s, byref(g))
    if r < 0:
        raise OSError("IIDFromString(%s) = 0x%08X" % (s, r & 0xFFFFFFFF))
    return g


IID_IUNKNOWN = iid("{00000000-0000-0000-C000-000000000046}")
IID_OUTPUT1 = iid("{00CDDEA8-9398-4B89-A076-3BA48CC78C9D}")
IID_OUTPUT = iid("{AE02EEDB-C735-4690-8D52-5A8DC20213AA}")
IID_ADAPTER1 = iid("{29038F61-3839-4626-91FD-086879011A05}")
IID_DXGIDEVICE = iid("{54EC77FA-1377-44E6-8C32-88FD5F44C84C}")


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
IDXGIOutputDuplication = mk("IDXGIOutputDuplication", 12)
ID3D11Device = mk("ID3D11Device", 44)

SLOT = sizeof(c_void_p)


def vfn(obj, index, restype, argtypes):
    vtbl = ctypes.cast(P(obj), POINTER(c_void_p))[0]
    fp = ctypes.cast(vtbl + index * SLOT, POINTER(c_void_p))[0]
    return WINFUNCTYPE(restype, *argtypes)(fp)


def release(obj, index=2):
    return vfn(obj, index, c_int, (c_void_p,))(P(obj))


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


D3D_DRIVER_TYPE_HARDWARE = 1
D3D_DRIVER_TYPE_WARP = 5
D3D11_CREATE_DEVICE_BGRA_SUPPORT = 0x20
D3D11_SDK_VERSION = 7


def create_device(adapter, driver_type, flags=D3D11_CREATE_DEVICE_BGRA_SUPPORT):
    dev = c_void_p()
    levels = (c_int * 3)(0xB100, 0xB000, 0xA100)  # 11_1, 11_0, 10_1
    ad = c_void_p(None) if adapter is None else P(adapter)
    r = d3d11.D3D11CreateDevice(
        ad, driver_type, c_void_p(None), c_uint(flags),
        ctypes.cast(levels, c_void_p), c_uint(3), c_uint(D3D11_SDK_VERSION),
        byref(dev), None, None,
    )
    return r, dev


def qi(obj, g):
    out = c_void_p()
    r = vfn(obj, 0, c_long_ := ctypes.c_long, (c_void_p, c_void_p, c_void_p))(P(obj), byref(g), byref(out))
    return r, out


def setup():
    fac_p = c_void_p()
    r = dxgi.CreateDXGIFactory1(byref(iid("{770AAE78-F26F-4DBA-A829-253C83D1B387}")), byref(fac_p))
    if r < 0:
        print("factory failed %s" % hx(r))
        return None
    return ctypes.cast(fac_p, POINTER(IDXGIFactory1))


def get_outputs(fac):
    res = []
    enum_adapters = vfn(fac, 12, ctypes.c_long, (c_void_p, c_uint, c_void_p))
    i = 0
    while True:
        p = c_void_p()
        r = enum_adapters(P(fac), c_uint(i), byref(p))
        if r < 0:
            break
        ad = ctypes.cast(p, POINTER(IDXGIAdapter1))
        d1 = DXGI_ADAPTER_DESC1()
        vfn(ad, 10, ctypes.c_long, (c_void_p, c_void_p))(P(ad), byref(d1))
        enum_outputs = vfn(ad, 7, ctypes.c_long, (c_void_p, c_uint, c_void_p))
        j = 0
        while True:
            op = c_void_p()
            ro = enum_outputs(P(ad), c_uint(j), byref(op))
            if ro < 0:
                break
            o = ctypes.cast(op, POINTER(IDXGIOutput))
            od = DXGI_OUTPUT_DESC()
            vfn(o, 7, ctypes.c_long, (c_void_p, c_void_p))(P(o), byref(od))
            res.append((i, ad, d1, j, o, od))
            j += 1
        i += 1
    return res


def try_qis_and_dupl(tag, ad, o, dev_variants):
    print("--- %s ---" % tag)
    for name, g in (("IID_IUnknown", IID_IUNKNOWN), ("IID_IDXGIOutput", IID_OUTPUT),
                    ("IID_IDXGIOutput1", IID_OUTPUT1), ("IID_IDXGIAdapter1", IID_ADAPTER1)):
        r, out = qi(o, g)
        print("  QI %-18s -> %s %s" % (name, hx(r), "" if r < 0 else "OK"))
        if r >= 0 and out:
            release(out)
    r, out1p = qi(o, IID_OUTPUT1)
    if r < 0:
        print("  no IDXGIOutput1, skip DuplicateOutput")
        return
    o1 = ctypes.cast(out1p, POINTER(IDXGIOutput1))
    dupl_fn = vfn(o1, 13, ctypes.c_long, (c_void_p, c_void_p, c_void_p))
    for label, device in dev_variants:
        if device is None:
            print("    %-32s dev=None -> 0x80070057 E_INVALIDARG (预期)" % label)
            continue
        # 该设备是不是当前 output 所属 adapter 的？先查 D3D11 device 的 DXGI adapter luid
        dv = c_void_p()
        rd = vfn(device, 3, ctypes.c_long, (c_void_p, c_void_p, c_void_p))(
            P(device), byref(IID_DXGIDEVICE), byref(dv))
        dps = "n/a"
        if rd >= 0 and dv:
            ial = ctypes.c_void_p()
            # IDXGIDevice::GetAdapter 在 slot 7
            ral = vfn(dv, 7, ctypes.c_long, (c_void_p, c_void_p))(P(dv), byref(ial))
            if ral >= 0 and ial:
                d = DXGI_ADAPTER_DESC1()
                vfn(ial, 10, ctypes.c_long, (c_void_p, c_void_p))(P(ial), byref(d))
                dps = "%s luid=%08X:%08X" % (d.Description, d.LuidHigh & 0xFFFFFFFF, d.LuidLow)
                release(ial)
            release(dv)
        dupl = c_void_p()
        rr = dupl_fn(P(o1), P(device), byref(dupl))
        print("    %-32s [%s] DuplicateOutput -> %s %s" % (label, dps, hx(rr), msg(rr) if rr < 0 else ""))
        if rr >= 0 and dupl:
            release(dupl)
    release(o1)


def run_thread(fn):
    out = {}

    def body():
        try:
            fn(out)
        except Exception as e:  # 诊断脚本，异常只记下来
            out["err"] = repr(e)

    t = threading.Thread(target=body)
    t.start()
    t.join()
    return out


def main():
    print("=" * 78)
    print("DXGI probe 2: QI / DuplicateOutput / thread / adapter arg")
    print("=" * 78)
    fac = setup()
    if fac is None:
        return
    items = get_outputs(fac)
    print("outputs found: %d" % len(items))
    for aidx, ad, d1, oidx, o, od in items:
        print("adapter %d (%s, Flags=0x%X) output %d (%s, %dx%d, attached=%d)"
              % (aidx, d1.Description, d1.Flags, oidx, od.DeviceName,
                 od.DesktopCoordinates.right - od.DesktopCoordinates.left,
                 od.DesktopCoordinates.bottom - od.DesktopCoordinates.top,
                 od.AttachedToDesktop))

    # 设备变体：NULL adapter 的 HARDWARE / WARP
    r1, dev_h = create_device(None, D3D_DRIVER_TYPE_HARDWARE)
    r2, dev_w = create_device(None, D3D_DRIVER_TYPE_WARP)
    print("D3D11CreateDevice(NULL, HARDWARE) -> %s %s" % (hx(r1), "" if r1 >= 0 else msg(r1)))
    print("D3D11CreateDevice(NULL, WARP)     -> %s %s" % (hx(r2), "" if r2 >= 0 else msg(r2)))
    devs = [("dev HARDWARE(NULL adapter)", dev_h if r1 >= 0 else None),
            ("dev WARP(NULL adapter)", dev_w if r2 >= 0 else None)]

    # 主线程
    for aidx, ad, d1, oidx, o, od in items:
        try_qis_and_dupl("main thread, adapter %d output %d" % (aidx, oidx), ad, o, devs)

    # 子线程（Rust 里 DxgiSource 建在采集线程上，不是主线程）
    def child(out):
        fac2 = setup()
        its = get_outputs(fac2)
        r3, d3 = create_device(None, D3D_DRIVER_TYPE_HARDWARE)
        r4, d4 = create_device(None, D3D_DRIVER_TYPE_WARP)
        ds = [("dev HARDWARE(NULL adapter)", d3 if r3 >= 0 else None),
              ("dev WARP(NULL adapter)", d4 if r4 >= 0 else None)]
        out["r"] = (r3, r4)
        for aidx, ad, d1, oidx, o, od in its:
            try_qis_and_dupl("child thread, adapter %d output %d" % (aidx, oidx), ad, o, ds)

    print("")
    res = run_thread(child)
    if "err" in res:
        print("child thread error: %s" % res["err"])

    # 再在本线程第二次对同一 output 建 duplication：重复创建之路
    print("")
    print("--- duplicate-creation check (same output twice) ---")
    for aidx, ad, d1, oidx, o, od in items:
        r, out1p = qi(o, IID_OUTPUT1)
        if r < 0:
            print("  adapter %d output %d: QI output1 -> %s" % (aidx, oidx, hx(r)))
            continue
        o1 = ctypes.cast(out1p, POINTER(IDXGIOutput1))
        dupl_fn = vfn(o1, 13, ctypes.c_long, (c_void_p, c_void_p, c_void_p))
        a = c_void_p()
        ra = dupl_fn(P(o1), P(dev_h), byref(a))
        print("  first DuplicateOutput  -> %s %s" % (hx(ra), msg(ra) if ra < 0 else ""))
        if ra >= 0:
            b = c_void_p()
            rb = dupl_fn(P(o1), P(dev_h), byref(b))
            print("  second DuplicateOutput -> %s %s" % (hx(rb), msg(rb) if rb < 0 else ""))
            if rb >= 0:
                release(b)
            release(a)
        release(o1)

    for aidx, ad, d1, oidx, o, od in items:
        release(o)
        release(ad)
    release(fac)
    print("done")


if __name__ == "__main__":
    main()
