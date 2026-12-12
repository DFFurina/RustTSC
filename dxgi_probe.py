# 独立的 DXGI Desktop Duplication 诊断脚本。
# 用途：不依赖编译，直接枚举 adapter/output，对每个组合试 DuplicateOutput 并打印 HRESULT。
# 用法：python D:\RustTSC\dxgi_probe.py
# 只读：只创建 COM 对象与 D3D11 设备，不改系统状态。

import ctypes
from ctypes import POINTER, byref, sizeof, Structure, c_void_p, c_uint, c_int, WINFUNCTYPE

dxgi = ctypes.WinDLL("dxgi")
d3d11 = ctypes.WinDLL("d3d11")

dxgi.CreateDXGIFactory1.restype = ctypes.c_long
dxgi.CreateDXGIFactory1.argtypes = [c_void_p, c_void_p]
d3d11.D3D11CreateDevice.restype = ctypes.c_long
d3d11.D3D11CreateDevice.argtypes = [
    c_void_p, c_int, c_void_p, c_uint, c_void_p, c_uint, c_uint, c_void_p, c_void_p, c_void_p,
]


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


class GUID(Structure):
    _fields_ = [("d1", ctypes.c_ubyte * 4), ("d2", ctypes.c_ubyte * 2),
                ("d3", ctypes.c_ubyte * 2), ("d4", ctypes.c_ubyte * 8)]


def guid(d1, d2, d3, d4):
    g = GUID()
    g.d1 = (ctypes.c_ubyte * 4).from_buffer_copy(d1.to_bytes(4, "little"))
    g.d2 = (ctypes.c_ubyte * 2).from_buffer_copy(d2.to_bytes(2, "little"))
    g.d3 = (ctypes.c_ubyte * 2).from_buffer_copy(d3.to_bytes(2, "little"))
    g.d4 = (ctypes.c_ubyte * 8)(*d4)
    return g


IID_FACTORY1 = guid(0x770AAE78, 0xF26F, 0x4DBA, (0xA8, 0x29, 0x25, 0x3C, 0x83, 0xD1, 0xB3, 0x87))
# 真值来自仓库实际依赖的 windows-0.58.0（Graphics/Dxgi/mod.rs 的 define_interface!）。
IID_OUTPUT1 = guid(0x00CDDEA8, 0x939B, 0x4B83, (0xA3, 0x40, 0xA6, 0x85, 0x22, 0x66, 0x66, 0xCC))


class LUID(Structure):
    _fields_ = [("LowPart", ctypes.c_uint), ("HighPart", ctypes.c_int)]


class DXGI_ADAPTER_DESC1(Structure):
    _fields_ = [
        ("Description", ctypes.c_wchar * 128),
        ("VendorId", ctypes.c_uint), ("DeviceId", ctypes.c_uint),
        ("SubSysId", ctypes.c_uint), ("Revision", ctypes.c_uint),
        ("DedicatedVideoMemory", ctypes.c_size_t),
        ("DedicatedSystemMemory", ctypes.c_size_t),
        ("SharedSystemMemory", ctypes.c_size_t),
        ("AdapterLuid", LUID), ("Flags", ctypes.c_uint),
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


class DXGI_OUTDUPL_FRAME_INFO(Structure):
    _fields_ = [("_raw", ctypes.c_byte * 96)]


SLOT = sizeof(c_void_p)


def vfn(obj, index, restype, argtypes):
    """取 COM 对象第 index 个 vtable 函数为可调用对象（调用时 this 要显式传）。"""
    vtbl = ctypes.cast(P(obj), POINTER(c_void_p))[0]
    fp = ctypes.cast(vtbl + index * SLOT, POINTER(c_void_p))[0]
    return WINFUNCTYPE(restype, *argtypes)(fp)


def release(obj, index=2):
    f = vfn(obj, index, c_int, (c_void_p,))
    return f(P(obj))


def enumerate_all():
    fac_p = c_void_p()
    r = dxgi.CreateDXGIFactory1(byref(IID_FACTORY1), byref(fac_p))
    if r < 0:
        print("CreateDXGIFactory1 failed: %s %s" % (hx(r), msg(r)))
        return None, None
    print("CreateDXGIFactory1 OK -> IID_IDXGIFactory1")
    fac = ctypes.cast(fac_p, POINTER(IDXGIFactory1))

    enum_adapters = vfn(fac, 12, c_int, (c_void_p, c_uint, c_void_p))
    out = []
    i = 0
    while True:
        p = c_void_p()
        r = enum_adapters(P(fac), c_uint(i), byref(p))
        if r < 0:
            print("EnumAdapters1(%d) -> %s %s  (end)" % (i, hx(r), msg(r)))
            break
        ad = ctypes.cast(p, POINTER(IDXGIAdapter1))
        d1 = DXGI_ADAPTER_DESC1()
        r1 = vfn(ad, 10, c_int, (c_void_p, c_void_p))(P(ad), byref(d1))
        d0 = DXGI_ADAPTER_DESC1()
        r0 = vfn(ad, 8, c_int, (c_void_p, c_void_p))(P(ad), byref(d0))
        print("adapter %d: %s" % (i, d1.Description))
        print("   GetDesc1 -> %s | VendorId=0x%04X DeviceId=0x%04X SubSysId=0x%08X Revision=%d"
              % (hx(r1), d1.VendorId, d1.DeviceId, d1.SubSysId, d1.Revision))
        flags = ""
        if d1.Flags & 2:
            flags += " DXGI_ADAPTER_FLAG_SOFTWARE"
        if d1.Flags & 4:
            flags += " DXGI_ADAPTER_FLAG_REMOTE"
        print("   Flags=0x%X%s" % (d1.Flags, flags))
        print("   DedicatedVideoMemory=%d DedicatedSystemMemory=%d SharedSystemMemory=%d"
              % (d1.DedicatedVideoMemory, d1.DedicatedSystemMemory, d1.SharedSystemMemory))
        print("   AdapterLuid=%08X:%08X" % (d1.AdapterLuid.HighPart & 0xFFFFFFFF,
                                            d1.AdapterLuid.LowPart))
        print("   GetDesc(DXGI 0) -> %s : %s" % (hx(r0), d0.Description))

        enum_outputs = vfn(ad, 7, c_int, (c_void_p, c_uint, c_void_p))
        outs = []
        j = 0
        while True:
            op = c_void_p()
            ro = enum_outputs(P(ad), c_uint(j), byref(op))
            if ro < 0:
                print("   EnumOutputs(%d) -> %s %s  (end)" % (j, hx(ro), msg(ro)))
                break
            o = ctypes.cast(op, POINTER(IDXGIOutput))
            od = DXGI_OUTPUT_DESC()
            rg = vfn(o, 7, c_int, (c_void_p, c_void_p))(P(o), byref(od))
            if rg < 0:
                print("   output %d: GetDesc -> %s %s" % (j, hx(rg), msg(rg)))
            else:
                rc = od.DesktopCoordinates
                print("   output %d: DeviceName=%r AttachedToDesktop=%d Rotation=%d "
                      "DesktopRect=(%d,%d)-(%d,%d) Monitor=0x%X"
                      % (j, od.DeviceName, od.AttachedToDesktop, od.Rotation,
                         rc.left, rc.top, rc.right, rc.bottom, od.Monitor or 0))
            outs.append((j, o))
            j += 1
        out.append((i, ad, d1, outs))
        i += 1
    return fac_p, out


D3D_DRIVER_TYPE_HARDWARE = 1
D3D_DRIVER_TYPE_WARP = 5
D3D11_CREATE_DEVICE_BGRA_SUPPORT = 0x20
D3D11_SDK_VERSION = 7


def create_device(adapter, driver_type):
    dev = c_void_p()
    levels = (c_int * 1)(0xB000)  # D3D_FEATURE_LEVEL_11_0
    ad = c_void_p(None) if adapter is None else P(adapter)
    r = d3d11.D3D11CreateDevice(
        ad, driver_type, c_void_p(None), c_uint(D3D11_CREATE_DEVICE_BGRA_SUPPORT),
        ctypes.cast(levels, c_void_p), c_uint(1), c_uint(D3D11_SDK_VERSION),
        byref(dev), None, None,
    )
    return r, dev


def main():
    print("=" * 78)
    print("DXGI Desktop Duplication probe")
    print("=" * 78)
    fac_p, adapters = enumerate_all()
    if adapters is None:
        return
    total_out = sum(len(a[3]) for a in adapters)
    print("")
    print("SUMMARY: %d adapter(s), %d output(s)" % (len(adapters), total_out))
    print("")
    print("=" * 78)
    print("DuplicateOutput attempts")
    print("=" * 78)

    for aidx, ad, desc, outs in adapters:
        devs = []
        variants = [
            ("dev default(HARDWARE, no adapter)", None, D3D_DRIVER_TYPE_HARDWARE),
            ("dev default(WARP, no adapter)", None, D3D_DRIVER_TYPE_WARP),
            ("dev adapter%d(HARDWARE)" % aidx, ad, D3D_DRIVER_TYPE_HARDWARE),
            ("dev adapter%d(WARP)" % aidx, ad, D3D_DRIVER_TYPE_WARP),
        ]
        for label, use_ad, driver in variants:
            r, dev = create_device(use_ad, driver)
            if r < 0:
                print("adapter %d | %-34s device FAILED %s %s" % (aidx, label, hx(r), msg(r)))
                continue
            print("adapter %d | %-34s device OK" % (aidx, label))
            devs.append((label, dev))

        for oidx, o in outs:
            qi = vfn(o, 0, c_int, (c_void_p, c_void_p, c_void_p))
            out1 = c_void_p()
            rq = qi(P(o), byref(IID_OUTPUT1), byref(out1))
            if rq < 0:
                print("  adapter %d output %d: QI(IDXGIOutput1) -> %s %s"
                      % (aidx, oidx, hx(rq), msg(rq)))
                continue
            print("  adapter %d output %d: QI(IDXGIOutput1) OK" % (aidx, oidx))
            o1 = ctypes.cast(out1, POINTER(IDXGIOutput1))
            dupl_fn = vfn(o1, 13, c_int, (c_void_p, c_void_p, c_void_p))
            for label, dev in devs:
                dupl = c_void_p()
                rd = dupl_fn(P(o1), P(dev), byref(dupl))
                if rd < 0:
                    print("    %-34s DuplicateOutput -> %s %s" % (label, hx(rd), msg(rd)))
                else:
                    print("    %-34s DuplicateOutput -> OK" % label)
                    d = ctypes.cast(dupl, POINTER(IDXGIOutputDuplication))
                    fi = DXGI_OUTDUPL_FRAME_INFO()
                    res = c_void_p()
                    ra = vfn(d, 7, c_int, (c_void_p, c_uint, c_void_p, c_void_p))(
                        P(d), c_uint(0), byref(fi), byref(res))
                    if ra < 0:
                        print("      AcquireNextFrame(0ms) -> %s %s" % (hx(ra), msg(ra)))
                    else:
                        print("      AcquireNextFrame(0ms) -> OK (frame acquired)")
                        if res:
                            release(res)
                        release(d, 8)  # ReleaseFrame
                    release(d)
            release(o1)

        for label, dev in devs:
            release(dev)

    for aidx, ad, desc, outs in adapters:
        for oidx, o in outs:
            release(o)
        release(ad)
    release(ctypes.cast(fac_p, POINTER(IDXGIFactory1)))
    print("")
    print("done")


if __name__ == "__main__":
    main()
