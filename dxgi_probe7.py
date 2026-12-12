# DXGI 诊断 7：COM 套间模型（CoInitializeEx 的 STA/MTA）与其它过程级状态对 DuplicateOutput 的影响。
# 用法：python D:\RustTSC\dxgi_probe7.py

import ctypes
import os
import threading
from ctypes import POINTER, byref, sizeof, Structure, c_void_p, c_uint, c_int, WINFUNCTYPE

dxgi = ctypes.WinDLL("dxgi")
d3d11 = ctypes.WinDLL("d3d11")
ole32 = ctypes.WinDLL("ole32")
shcore = ctypes.WinDLL("shcore")

dxgi.CreateDXGIFactory1.restype = ctypes.c_long
dxgi.CreateDXGIFactory1.argtypes = [c_void_p, c_void_p]
d3d11.D3D11CreateDevice.restype = ctypes.c_long
d3d11.D3D11CreateDevice.argtypes = [
    c_void_p, c_int, c_void_p, c_uint, c_void_p, c_uint, c_uint, c_void_p, c_void_p, c_void_p,
]
ole32.IIDFromString.restype = ctypes.c_long
ole32.IIDFromString.argtypes = [ctypes.c_wchar_p, c_void_p]
ole32.CoInitializeEx.restype = ctypes.c_long
ole32.CoInitializeEx.argtypes = [c_void_p, ctypes.c_uint]
shcore.GetProcessDpiAwareness.restype = ctypes.c_long
shcore.GetProcessDpiAwareness.argtypes = [c_void_p, ctypes.POINTER(ctypes.c_int)]

COINIT_APARTMENTTHREADED = 0x2
COINIT_MULTITHREADED = 0x0
RPC_E_CHANGED_MODE = 0x80010106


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


def vf(o, i, rt, at):
    vt = ctypes.cast(PF(o), POINTER(c_void_p))[0]
    fp = ctypes.cast(vt + i * sizeof(c_void_p), POINTER(c_void_p))[0]
    return WINFUNCTYPE(rt, *at)(fp)


def hx(e):
    return "0x%08X" % (e & 0xFFFFFFFF)


def attempt(tag):
    fac = c_void_p()
    r = dxgi.CreateDXGIFactory1(byref(gi("{770AAE78-F26F-4DBA-A829-253C83D1B387}")), byref(fac))
    f = ctypes.cast(fac, POINTER(F1))
    ap = c_void_p()
    vf(f, 12, ctypes.c_long, (c_void_p, c_uint, c_void_p))(PF(f), c_uint(0), byref(ap))
    ad = ctypes.cast(ap, POINTER(A1))
    op = c_void_p()
    rr = vf(ad, 7, ctypes.c_long, (c_void_p, c_uint, c_void_p))(PF(ad), c_uint(0), byref(op))
    if rr < 0:
        print("  [%s] EnumOutputs -> %s" % (tag, hx(rr)))
        return
    o = ctypes.cast(op, POINTER(O1))
    p1 = c_void_p()
    rq = vf(o, 0, ctypes.c_long, (c_void_p, c_void_p, c_void_p))(
        PF(o), byref(gi("{00CDDEA8-939B-4B83-A340-A685226666CC}")), byref(p1))
    if rq < 0:
        print("  [%s] QI Output1 -> %s" % (tag, hx(rq)))
        return
    o1 = ctypes.cast(p1, POINTER(O11))
    dev = c_void_p()
    lv = (c_int * 1)(0xB000)
    rd = d3d11.D3D11CreateDevice(c_void_p(None), 1, c_void_p(None), c_uint(0x20),
                                 ctypes.cast(lv, c_void_p), c_uint(1), c_uint(7),
                                 byref(dev), None, None)
    if rd < 0:
        print("  [%s] device -> %s" % (tag, hx(rd)))
        return
    dupl = c_void_p()
    rj = vf(o1, 13, ctypes.c_long, (c_void_p, c_void_p, c_void_p))(PF(o1), PF(dev), byref(dupl))
    print("  [%s] DuplicateOutput -> %s" % (tag, hx(rj)))
    if rj >= 0 and dupl:
        vf(dupl, 2, ctypes.c_long, (c_void_p,))(PF(dupl))
    vf(dev, 2, ctypes.c_long, (c_void_p,))(PF(dev))


def main():
    print("pid=%d session=%s" % (os.getpid(), os.environ.get("SESSIONNAME")))
    aware = c_int(-1)
    r = shcore.GetProcessDpiAwareness(c_void_p(None), byref(aware))
    print("GetProcessDpiAwareness -> %s value=%d" % (hx(r), aware.value))

    print("--- before any CoInitializeEx (python already inited STA) ---")
    attempt("pre-STA")

    print("--- try CoInitializeEx(MULTITHREADED) in a fresh thread ---")

    def child():
        rc = ole32.CoInitializeEx(None, COINIT_MULTITHREADED)
        print("  child CoInitializeEx(MTA) -> %s" % hx(rc))
        attempt("MTA-thread")

    t = threading.Thread(target=child)
    t.start()
    t.join()

    print("--- try CoInitializeEx(MTA) again in another fresh thread ---")

    def child2():
        rc = ole32.CoUninitialize()
        rc2 = ole32.CoInitializeEx(None, COINIT_MULTITHREADED)
        print("  child2 CoInitializeEx(MTA) -> %s" % hx(rc2))
        # 再加一个 DPI awareness 变化（DPI aware 进程里桌面坐标不同）
        attempt("MTA-thread-2")

    t2 = threading.Thread(target=child2)
    t2.start()
    t2.join()

    print("--- main thread: try CoInitializeEx(MTA) after CoUninitialize ---")
    rc0 = ole32.CoUninitialize()
    print("  CoUninitialize -> 0x%08X" % (rc0 & 0xFFFFFFFF))
    rc1 = ole32.CoInitializeEx(None, COINIT_MULTITHREADED)
    print("  CoInitializeEx(MTA) -> %s" % hx(rc1))
    attempt("main-MTA")
    print("done")


if __name__ == "__main__":
    main()
