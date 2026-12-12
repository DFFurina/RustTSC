# DXGI Desktop Duplication 判定工具（不依赖编译）。
#
# 用途：枚举本机所有 adapter 与 output，对每个 (adapter, output) 组合试
# IDXGIOutput1::DuplicateOutput，打印每个组合的 HRESULT，用于判定
# `0x80070057 / 0x887A0001` 这类失败属于「调用方式」还是「环境限制」。
#
# 只读：只创建 COM 对象与 D3D11 设备，不改系统状态，不留文件。
# 用法：python crates\rusttsc-server\tools\dxgi_probe.py
#
# 结论口径（2026-12-12 本机实测）：
#   - adapter 0 = Microsoft Basic Render Driver（Flags=0x2 软件适配器，VendorId=0x1414）；
#   - 全机只有 1 个 output，挂在 adapter 0；adapter 1 的 EnumOutputs(0) = DXGI_ERROR_NOT_FOUND；
#   - output 的 GetDisplayModeList 数量为 0，只支持到 IDXGIOutput2；
#   - 所有组合 DuplicateOutput 一致失败（DXGI_ERROR_INVALID_CALL / E_INVALIDARG），
#     换 device 参数、换档位、换线程、换 COM 套间都不成立 ⇒ 环境限制。

import ctypes
import os
import sys
from ctypes import POINTER, byref, sizeof, Structure, c_void_p, c_uint, c_int, WINFUNCTYPE

dxgi = ctypes.WinDLL("dxgi")
d3d11 = ctypes.WinDLL("d3d11")
ole32 = ctypes.WinDLL("ole32")
dwmapi = ctypes.WinDLL("dwmapi")
user32 = ctypes.WinDLL("user32")

dxgi.CreateDXGIFactory1.restype = ctypes.c_long
dxgi.CreateDXGIFactory1.argtypes = [c_void_p, c_void_p]
d3d11.D3D11CreateDevice.restype = ctypes.c_long
d3d11.D3D11CreateDevice.argtypes = [
    c_void_p, c_int, c_void_p, c_uint, c_void_p, c_uint, c_uint, c_void_p, c_void_p, c_void_p,
]
ole32.IIDFromString.restype = ctypes.c_long
ole32.IIDFromString.argtypes = [ctypes.c_wchar_p, c_void_p]
ole32.CoInitializeEx.restype = ctypes.c_long
ole32.CoInitializeEx.argtypes = [c_void_p, c_uint]
dwmapi.DwmIsCompositionEnabled.restype = ctypes.c_long
dwmapi.DwmIsCompositionEnabled.argtypes = [ctypes.POINTER(ctypes.c_int)]

# vtable 下标（来自仓库依赖的 windows-0.58.0 的 Graphics/Dxgi/mod.rs）
# IUnknown 0..2 / IDXGIObject 3..5 之后：
#   IDXGIAdapter : EnumOutputs=6  GetDesc=7  CheckInterfaceSupport=8  GetDesc1=9  ...
#   IDXGIOutput  : GetDesc=6  GetDisplayModeList=7  FindClosestMatchingMode=8  ...
#   IDXGIOutput1 : GetDisplaySurfaceData1=12  DuplicateOutput=13
#   IDXGIFactory1: EnumAdapters1=12  IsCurrent=13
SLOT_QI = 0
SLOT_RELEASE = 2
SLOT_ARR_DESC = 8          # IDXGIAdapter::GetDesc
SLOT_ARR_ENUM_OUTPUTS = 7  # IDXGIAdapter::EnumOutputs
SLOT_ARR_DESC1 = 10        # IDXGIAdapter1::GetDesc1
SLOT_OUT_DESC = 7          # IDXGIOutput::GetDesc
SLOT_OUT_MODES = 8         # IDXGIOutput::GetDisplayModeList
SLOT_OUT1_DUPLICATE = 13   # IDXGIOutput1::DuplicateOutput
SLOT_FAC_ENUM_ADAPTERS1 = 12

# IID 取仓库依赖 windows-0.58.0 里的真值，别凭记忆写。
IID_FACTORY1 = "{770AAE78-F26F-4DBA-A829-253C83D1B387}"
IID_OUTPUT = "{AE02EEDB-C735-4690-8D52-5A8DC20213AA}"
IID_OUTPUT1 = "{00CDDEA8-939B-4B83-A340-A685226666CC}"
IID_OUTPUT2 = "{595E39D1-2724-4663-99B1-DA969DE28364}"
IID_OUTPUT3 = "{8A6BB301-7E7E-41F4-A8E0-5B32F7F99B78}"
IID_OUTPUT4 = "{3C8D99D1-4FBF-4181-A82C-AF66CA7EBA30}"
IID_OUTPUT5 = "{9B7E4C56-4730-4922-BD45-7E1E0B5D0F27}"
IID_ADAPTER1 = "{29038F61-3839-4626-91FD-086879011A05}"

DH, DWARP, DUNKNOWN = 1, 5, 0
BGRA = 0x20
FL_11_0 = 0xB000
SDK = 7


class GUID(Structure):
    _fields_ = [("a", ctypes.c_ubyte * 4), ("b", ctypes.c_ubyte * 2),
                ("c", ctypes.c_ubyte * 2), ("d", ctypes.c_ubyte * 8)]


def iid(s):
    g = GUID()
    r = ole32.IIDFromString(s, byref(g))
    if r < 0:
        raise OSError("IIDFromString(%s) = 0x%08X" % (s, r & 0xFFFFFFFF))
    return g


def PF(x):
    return ctypes.cast(x, c_void_p)


def mk(n, k):
    return type(n, (Structure,), {"_fields_": [("_%d" % i, c_void_p) for i in range(k)]})


F1 = mk("F1", 20)
A1 = mk("A1", 11)
O1 = mk("O1", 13)
O11 = mk("O11", 19)


def vf(obj, i, restype, argtypes):
    """取 COM 对象第 i 个 vtable 函数指针；调用时要显式传 this。"""
    vt = ctypes.cast(PF(obj), POINTER(c_void_p))[0]
    fp = ctypes.cast(vt + i * sizeof(c_void_p), POINTER(c_void_p))[0]
    return WINFUNCTYPE(restype, *argtypes)(fp)


def release(obj, i=SLOT_RELEASE):
    vf(obj, i, ctypes.c_long, (c_void_p,))(PF(obj))


def qi(obj, s):
    out = c_void_p()
    r = vf(obj, SLOT_QI, ctypes.c_long, (c_void_p, c_void_p, c_void_p))(PF(obj), byref(iid(s)), byref(out))
    return r, out


def hx(e):
    return "0x%08X" % (e & 0xFFFFFFFF)


def msg(e):
    v = e & 0xFFFFFFFF
    if v >= 0x80000000:
        v -= 0x100000000
    return ctypes.FormatError(v).strip()


class DXGI_ADAPTER_DESC(Structure):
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
                ("RefreshRateNum", ctypes.c_uint), ("RefreshRateDen", ctypes.c_uint),
                ("Format", ctypes.c_uint), ("ScanlineOrdering", ctypes.c_uint),
                ("Scaling", ctypes.c_uint)]


def create_device(adapter, driver, flags=BGRA, levels=(FL_11_0,)):
    dev = c_void_p()
    arr = (c_int * len(levels))(*levels)
    r = d3d11.D3D11CreateDevice(
        c_void_p(None) if adapter is None else PF(adapter), driver, c_void_p(None),
        c_uint(flags), ctypes.cast(arr, c_void_p), c_uint(len(levels)), c_uint(SDK),
        byref(dev), None, None)
    return r, dev


def main():
    comp = c_int(-1)
    dwmapi.DwmIsCompositionEnabled(byref(comp))
    print("session=%s pid=%d DwmIsCompositionEnabled=%d SM=%dx%d"
          % (os.environ.get("SESSIONNAME"), os.getpid(), comp.value,
             user32.GetSystemMetrics(0), user32.GetSystemMetrics(1)))

    fac = c_void_p()
    r = dxgi.CreateDXGIFactory1(byref(iid(IID_FACTORY1)), byref(fac))
    print("CreateDXGIFactory1 -> %s" % hx(r))
    if r < 0:
        return 1
    f = ctypes.cast(fac, POINTER(F1))

    combos = []
    ai = 0
    while True:
        ap = c_void_p()
        ra = vf(f, SLOT_FAC_ENUM_ADAPTERS1, ctypes.c_long, (c_void_p, c_uint, c_void_p))(
            PF(f), c_uint(ai), byref(ap))
        if ra < 0:
            print("EnumAdapters1(%d) -> %s %s (end)" % (ai, hx(ra), msg(ra)))
            break
        ad = ctypes.cast(ap, POINTER(A1))
        d = DXGI_ADAPTER_DESC()
        r01 = vf(ad, SLOT_ARR_DESC1, ctypes.c_long, (c_void_p, c_void_p))(PF(ad), byref(d))
        flags = ""
        if d.Flags & 2:
            flags += " DXGI_ADAPTER_FLAG_SOFTWARE"
        if d.Flags & 1:
            flags += " DXGI_ADAPTER_FLAG_REMOTE"
        print("adapter %d: %s | VendorId=0x%04X DeviceId=0x%04X SubSysId=0x%08X Rev=%d Flags=0x%X%s"
              % (ai, d.Description, d.VendorId, d.DeviceId, d.SubSysId, d.Revision, d.Flags, flags))
        print("   DedicatedVideoMemory=%d DedicatedSystemMemory=%d SharedSystemMemory=%d luid=%08X:%08X"
              % (d.DedicatedVideoMemory, d.DedicatedSystemMemory, d.SharedSystemMemory,
                 d.LuidHigh & 0xFFFFFFFF, d.LuidLow))
        d0 = DXGI_ADAPTER_DESC()
        r00 = vf(ad, SLOT_ARR_DESC, ctypes.c_long, (c_void_p, c_void_p))(PF(ad), byref(d0))
        print("   GetDesc(DXGI 0) -> %s : %s" % (hx(r00), d0.Description))
        oi = 0
        while True:
            op = c_void_p()
            ro = vf(ad, SLOT_ARR_ENUM_OUTPUTS, ctypes.c_long, (c_void_p, c_uint, c_void_p))(
                PF(ad), c_uint(oi), byref(op))
            if ro < 0:
                print("   EnumOutputs(%d) -> %s %s (end)" % (oi, hx(ro), msg(ro)))
                break
            o = ctypes.cast(op, POINTER(O1))
            od = DXGI_OUTPUT_DESC()
            vf(o, SLOT_OUT_DESC, ctypes.c_long, (c_void_p, c_void_p))(PF(o), byref(od))
            rc = od.DesktopCoordinates
            print("   output %d: %s rect=(%d,%d)-(%d,%d) attached=%d rotation=%d"
                  % (oi, od.DeviceName, rc.left, rc.top, rc.right, rc.bottom,
                     od.AttachedToDesktop, od.Rotation))
            for nm, s in (("IUnknown", "{00000000-0000-0000-C000-000000000046}"),
                          ("IDXGIOutput", IID_OUTPUT), ("IDXGIOutput1", IID_OUTPUT1),
                          ("IDXGIOutput2", IID_OUTPUT2), ("IDXGIOutput3", IID_OUTPUT3),
                          ("IDXGIOutput4", IID_OUTPUT4), ("IDXGIOutput5", IID_OUTPUT5)):
                rr, _ = qi(o, s)
                print("     QI %-12s -> %s %s" % (nm, hx(rr), "" if rr < 0 else "OK"))
            n = c_uint(0)
            vf(o, SLOT_OUT_MODES, ctypes.c_long, (c_void_p, c_uint, c_uint, c_void_p, c_void_p))(
                PF(o), c_uint(87), c_uint(0), byref(n), None)
            print("     GetDisplayModeList(B8G8R8A8) count=%d" % n.value)
            p1 = c_void_p()
            rq = vf(o, SLOT_QI, ctypes.c_long, (c_void_p, c_void_p, c_void_p))(
                PF(o), byref(iid(IID_OUTPUT1)), byref(p1))
            if rq >= 0:
                combos.append((ai, d.Description, d.Flags, oi, od.DeviceName, p1, ap))
            oi += 1
        ai += 1

    print("")
    print("SUMMARY: %d adapter(s), %d output(s) with IDXGIOutput1" % (ai, len(combos)))
    print("")
    print("DuplicateOutput attempts (device x output):")
    variants = [
        ("NULL adapter / HARDWARE / BGRA / 11_0", None, DH, BGRA, (FL_11_0,)),
        ("NULL adapter / WARP / BGRA / 11_0", None, DWARP, BGRA, (FL_11_0,)),
        ("NULL adapter / HARDWARE / no flag / 11_0", None, DH, 0, (FL_11_0,)),
        ("NULL adapter / HARDWARE / BGRA / 11_1,11_0,10_1", None, DH, BGRA, (0xB100, FL_11_0, 0xA100)),
    ]
    for aidx, aname, aflags, oidx, oname, o1p, adp in combos:
        tail = [("this adapter / UNKNOWN / BGRA / 11_0", adp, DUNKNOWN, BGRA, (FL_11_0,)),
                ("this adapter / HARDWARE / BGRA / 11_0", adp, DH, BGRA, (FL_11_0,))]
        o1 = ctypes.cast(o1p, POINTER(O11))
        fn = vf(o1, SLOT_OUT1_DUPLICATE, ctypes.c_long, (c_void_p, c_void_p, c_void_p))
        for label, adapter, drv, fl, lv in variants + tail:
            rd, dev = create_device(adapter, drv, fl, lv)
            if rd < 0:
                print("  adapter %d output %d | %-42s device -> %s %s"
                      % (aidx, oidx, label, hx(rd), msg(rd)))
                continue
            dupl = c_void_p()
            rj = fn(PF(o1), PF(dev), byref(dupl))
            print("  adapter %d output %d | %-42s DuplicateOutput -> %s %s"
                  % (aidx, oidx, label, hx(rj), msg(rj) if rj < 0 else "OK"))
            if rj >= 0 and dupl:
                release(dupl)
            release(dev)
    return 0


if __name__ == "__main__":
    sys.exit(main())
