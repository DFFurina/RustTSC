# DXGI 诊断 4：从 DXGI 调试层消息队列取官方给出的失败原因；并查 DWM 合成与桌面尺寸。
# 用法：python D:\RustTSC\dxgi_probe4.py
# 只读：只创建 COM 对象，不改系统状态。

import ctypes
from ctypes import POINTER, byref, sizeof, Structure, c_void_p, c_uint, c_int, WINFUNCTYPE

dxgi = ctypes.WinDLL("dxgi")
d3d11 = ctypes.WinDLL("d3d11")
ole32 = ctypes.WinDLL("ole32")
dwmapi = ctypes.WinDLL("dwmapi")
user32 = ctypes.WinDLL("user32")
kernel32 = ctypes.WinDLL("kernel32")

dxgi.CreateDXGIFactory1.restype = ctypes.c_long
dxgi.CreateDXGIFactory1.argtypes = [c_void_p, c_void_p]
dxgi.DXGIGetDebugInterface1.restype = ctypes.c_long
dxgi.DXGIGetDebugInterface1.argtypes = [c_uint, c_void_p, c_void_p]
d3d11.D3D11CreateDevice.restype = ctypes.c_long
d3d11.D3D11CreateDevice.argtypes = [
    c_void_p, c_int, c_void_p, c_uint, c_void_p, c_uint, c_uint, c_void_p, c_void_p, c_void_p,
]
ole32.IIDFromString.restype = ctypes.c_long
ole32.IIDFromString.argtypes = [ctypes.c_wchar_p, c_void_p]
dwmapi.DwmIsCompositionEnabled.restype = ctypes.c_long
dwmapi.DwmIsCompositionEnabled.argtypes = [ctypes.POINTER(ctypes.c_int)]


class GUID(Structure):
    _fields_ = [("d1", ctypes.c_ubyte * 4), ("d2", ctypes.c_ubyte * 2),
                ("d3", ctypes.c_ubyte * 2), ("d4", ctypes.c_ubyte * 8)]


def iid(s):
    g = GUID()
    ole32.IIDFromString(s, byref(g))
    return g


IID_FACTORY1 = iid("{770AAE78-F26F-4DBA-A829-253C83D1B387}")
IID_OUTPUT1 = iid("{00CDDEA8-939B-4B83-A340-A685226666CC}")
IID_INFOQUEUE = iid("{D67441C7-672A-476F-9E82-CD55B44949CE}")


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
IDXGIInfoQueue = mk("IDXGIInfoQueue", 25)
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


DH = 1
BGRA = 0x20
SDK = 7


def create_device():
    dev = c_void_p()
    levels = (c_int * 3)(0xB100, 0xB000, 0xA100)
    r = d3d11.D3D11CreateDevice(
        c_void_p(None), DH, c_void_p(None), c_uint(BGRA),
        ctypes.cast(levels, c_void_p), c_uint(3), c_uint(SDK), byref(dev), None, None)
    return r, dev


def dump_iq(iq, tag):
    n = vfn(iq, 5, ctypes.c_long, (c_void_p, c_void_p, c_void_p))  # GetNumStoredMessages
    cnt = c_void_p(0)
    r = n(P(iq), c_void_p(0), byref(cnt))
    if r < 0:
        print("  [%s] GetNumStoredMessages -> %s" % (tag, hx(r)))
        return
    total = cnt.value or 0
    print("  [%s] stored messages: %d" % (tag, total))
    gm = vfn(iq, 4, ctypes.c_long, (c_void_p, c_void_p, ctypes.c_size_t, c_void_p, c_void_p))
    for i in range(min(total, 12)):
        ln = ctypes.c_size_t(0)
        gm(P(iq), c_void_p(0), ctypes.c_size_t(i), None, byref(ln))
        buf = ctypes.create_string_buffer(ln.value)
        r2 = gm(P(iq), c_void_p(0), ctypes.c_size_t(i), ctypes.cast(buf, c_void_p), byref(ln))
        if r2 < 0:
            continue
        desc = ctypes.cast(buf, POINTER(ctypes.c_uint))  # Severity(DWORD) + Category(DWORD)
        raw = buf.raw
        text = raw.split(b"\x00", 1)[1] if b"\x00" in raw else raw
        # DXGI_INFO_QUEUE_MESSAGE: {DXGI_INFO_QUEUE_MESSAGE_CATEGORY Category; DXGI_INFO_QUEUE_MESSAGE_SEVERITY Severity;
        #   DXGI_INFO_QUEUE_MESSAGE_ID ID; const char* pDescription; SIZE_T DescriptionByteLength;}
        # 这里按 4+4+4 后接指针的布局读
        off = 4 + 4 + 4
        pdesc = ctypes.cast(ctypes.addressof(buf) + off, POINTER(c_void_p))[0]
        sev = ctypes.c_uint.from_buffer_copy(raw[4:8]).value
        cat = ctypes.c_uint.from_buffer_copy(raw[0:4]).value
        s = ctypes.string_at(pdesc).decode("utf-8", "replace") if pdesc else ""
        print("    sev=%d cat=%d %s" % (sev, cat, s))


def main():
    print("=" * 78)
    print("DXGI probe 4: debug message queue")
    print("=" * 78)
    comp = c_int(-1)
    r = dwmapi.DwmIsCompositionEnabled(byref(comp))
    print("DwmIsCompositionEnabled -> %s value=%d" % (hx(r), comp.value))
    print("SM_CMONITORS=%d SM_CXSCREEN=%d SM_CYSCREEN=%d"
          % (user32.GetSystemMetrics(80), user32.GetSystemMetrics(0), user32.GetSystemMetrics(1)))

    iq_p = c_void_p()
    rq = dxgi.DXGIGetDebugInterface1(0, byref(IID_INFOQUEUE), byref(iq_p))
    print("DXGIGetDebugInterface1(IDXGIInfoQueue) -> %s %s" % (hx(rq), msg(rq) if rq < 0 else ""))
    if rq < 0:
        return
    iq = ctypes.cast(iq_p, POINTER(IDXGIInfoQueue))
    # ClearStoredMessages = IDXGIInfoQueue vtable slot 3（IUnknown 占 3 个）
    vfn(iq, 3, None, (c_void_p,))(P(iq))

    fac_p = c_void_p()
    dxgi.CreateDXGIFactory1(byref(IID_FACTORY1), byref(fac_p))
    fac = ctypes.cast(fac_p, POINTER(IDXGIFactory1))
    ad_p = c_void_p()
    vfn(fac, 12, ctypes.c_long, (c_void_p, c_uint, c_void_p))(P(fac), c_uint(0), byref(ad_p))
    ad = ctypes.cast(ad_p, POINTER(IDXGIAdapter1))
    d1 = DXGI_ADAPTER_DESC1()
    vfn(ad, 10, ctypes.c_long, (c_void_p, c_void_p))(P(ad), byref(d1))
    print("adapter 0: %s Flags=0x%X" % (d1.Description, d1.Flags))
    o_p = c_void_p()
    vfn(ad, 7, ctypes.c_long, (c_void_p, c_uint, c_void_p))(P(ad), c_uint(0), byref(o_p))
    o = ctypes.cast(o_p, POINTER(IDXGIOutput))
    r1, o1p = qi(o, IID_OUTPUT1)
    print("QI IDXGIOutput1 -> %s" % hx(r1))
    print("--- stored messages right after enumeration ---")
    dump_iq(iq, "pre")
    o1 = ctypes.cast(o1p, POINTER(IDXGIOutput1))
    rd, dev = create_device()
    print("D3D11CreateDevice -> %s" % hx(rd))
    vfn(iq, 3, None, (c_void_p,))(P(iq))
    dupl = c_void_p()
    rr = vfn(o1, 13, ctypes.c_long, (c_void_p, c_void_p, c_void_p))(P(o1), P(dev), byref(dupl))
    print("DuplicateOutput -> %s %s" % (hx(rr), msg(rr) if rr < 0 else ""))
    print("--- stored messages right after DuplicateOutput ---")
    dump_iq(iq, "post")
    print("done")


if __name__ == "__main__":
    main()
