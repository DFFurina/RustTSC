"""端到端验证：真实远端像素进窗口。

用法（先按 README 里的步骤起一个窗口模式的服务端，或用下面注释里的命令）：

    # 1) 服务端：窗口模式，采一个有标题的窗口（不需要桌面访问权限）
    #    rusttsc-server --config server.json --foreground
    #    server.json 里 capture.window_title 填窗口标题、auth.user/password 填账号
    # 2) GUI：连上，跑一段时间
    #    rusttsc-gui --host 127.0.0.1 --port 39970 --user probe --password <pw> \
    #        --cert insecure --no-nla --width 640 --height 1138 --self-test 30000
    # 3) 本脚本：抓 GUI 窗口本身并统计像素
    python tools/verify/gui_window_pixels.py

判定依据（三者缺一不可）：
- 窗口标题里 `[live]` + `TLSv1_3` + `rx` 字节数在涨，说明会话建立了；
- GUI 的 STARTUP 行里 `remote_updates` / `remote_blits` 非 0、`remote_skipped=0`，
  说明远端帧确实穿过 tap 落进了帧缓冲；
- 本脚本抓到的窗口像素里**存在非灰阶颜色**——本地测试图案是纯几何图形，
  真实窗口内容会带来彩色像素。

脚本只读窗口，不改任何状态。抓不到窗口时明确报错，不做静默成功。
"""

import ctypes
import ctypes.wintypes as w
import sys

u32 = ctypes.windll.user32
gdi = ctypes.windll.gdi32

PW_RENDERFULLCONTENT = 2


def find_gui_window() -> tuple[int, str]:
    """找可见的 RustTSC 窗口，返回 (hwnd, 标题)。找不到就退出。"""
    found: list[tuple[int, str]] = []

    @ctypes.WINFUNCTYPE(ctypes.c_bool, w.HWND, w.LPARAM)
    def cb(h, _l):
        n = u32.GetWindowTextLengthW(h)
        if n > 0:
            buf = ctypes.create_unicode_buffer(n + 1)
            u32.GetWindowTextW(h, buf, n + 1)
            if "RustTSC" in buf.value and u32.IsWindowVisible(h):
                found.append((h, buf.value))
        return True

    u32.EnumWindows(cb, 0)
    if not found:
        sys.exit("GUI window not found: run rusttsc-gui first")
    return found[0]


class BITMAPINFOHEADER(ctypes.Structure):
    """GetDIBits 的头部；biHeight 用负数表示自上而下。"""

    _fields_ = [
        ("biSize", w.DWORD),
        ("biWidth", ctypes.c_long),
        ("biHeight", ctypes.c_long),
        ("biPlanes", w.WORD),
        ("biBitCount", w.WORD),
        ("biCompression", w.DWORD),
        ("biSizeImage", w.DWORD),
        ("biXPelsPerMeter", ctypes.c_long),
        ("biYPelsPerMeter", ctypes.c_long),
        ("biClrUsed", w.DWORD),
        ("biClrImportant", w.DWORD),
    ]


def grab(hwnd: int) -> tuple[int, int, bytes]:
    """抓窗口内容，返回 (宽, 高, BGRA 字节)。"""
    r = w.RECT()
    u32.GetWindowRect(hwnd, ctypes.byref(r))
    ww, wh = r.right - r.left, r.bottom - r.top
    hdc = u32.GetWindowDC(hwnd)
    mem = gdi.CreateCompatibleDC(hdc)
    bmp = gdi.CreateCompatibleBitmap(hdc, ww, wh)
    gdi.SelectObject(mem, bmp)
    ok = u32.PrintWindow(hwnd, mem, PW_RENDERFULLCONTENT)
    if not ok:
        sys.exit("PrintWindow failed")
    bi = BITMAPINFOHEADER()
    bi.biSize = ctypes.sizeof(BITMAPINFOHEADER)
    bi.biWidth = ww
    bi.biHeight = -wh
    bi.biPlanes = 1
    bi.biBitCount = 32
    buf = ctypes.create_string_buffer(ww * wh * 4)
    rows = gdi.GetDIBits(mem, bmp, 0, wh, buf, ctypes.byref(bi), 0)
    if rows != wh:
        sys.exit(f"GetDIBits returned {rows} rows, expected {wh}")
    gdi.DeleteObject(bmp)
    gdi.DeleteDC(mem)
    u32.ReleaseDC(hwnd, hdc)
    return ww, wh, buf.raw


def main() -> None:
    hwnd, title = find_gui_window()
    print("title:", title)
    if "[live]" not in title:
        print("WARNING: window is not in the live state; pixels may be the local pattern")

    ww, wh, data = grab(hwnd)
    print(f"window size: {ww}x{wh}")

    nonzero = 0
    total = 0
    gray = 0
    colors: dict[tuple[int, int, int], int] = {}
    for y in range(0, wh, 5):
        base = y * ww * 4
        for x in range(0, ww, 5):
            o = base + x * 4
            b, g, r = data[o], data[o + 1], data[o + 2]
            total += 1
            if (b, g, r) != (0, 0, 0):
                nonzero += 1
            if b == g == r:
                gray += 1
            colors[(b, g, r)] = colors.get((b, g, r), 0) + 1

    colored = total - gray
    print(f"sampled={total} nonzero={nonzero} ({nonzero * 100.0 / total:.1f}%)")
    print(f"grayscale={gray} ({gray * 100.0 / total:.1f}%) colored={colored}")
    print("top colors (B,G,R):", sorted(colors.items(), key=lambda kv: -kv[1])[:6])

    if colored == 0:
        print("RESULT: only grayscale pixels found - this looks like the local test pattern")
        sys.exit(2)
    print("RESULT: colored pixels present, consistent with real remote content")


if __name__ == "__main__":
    main()
