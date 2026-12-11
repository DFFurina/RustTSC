# 从仓库根运行：python tools/re-tools/tables.py；路径基准见 _paths.py。
import os
# -*- coding: utf-8 -*-
# 提取「名字表」：连续的 UTF-16 / ASCII 短字符串数组（属性名、.rdp 键名、通道名）
import re, os, sys, json, struct
from _paths import RE_MINE
from _paths import SAMPLE_MSTSC, SAMPLE_MSTSCAX, SAMPLE_MSTSCAX_MUI, SAMPLE_MSTSC_MUI

OUT = RE_MINE
os.makedirs(OUT, exist_ok=True)

def is_name(s):
    if not (2 <= len(s) <= 64): return False
    return bool(re.match(r'^[A-Za-z0-9][A-Za-z0-9 _\-\.:&/\[\]]*$', s))

def scan_utf16_runs(b, min_run=6, min_len=3):
    """UTF-16LE 名字表：连续 N 个 0000 结尾的短名（两种字节对齐都试）"""
    best = {}
    for phase in (0, 1):
        for run in _scan_utf16_runs_phase(b, min_run, phase):
            st = run[0]
            if st not in best or len(run[2]) > len(best[st][2]):
                best[st] = run
    return sorted(best.values())

def _scan_utf16_runs_phase(b, min_run, phase):
    runs = []
    i = phase
    n = len(b)
    while i < n - 4:
        if not (0x20 <= b[i] <= 0x7e and b[i+1] == 0):
            i += 1; continue
        names = []
        j = i
        while j < n - 3:
            k = j
            while k < n - 1 and 0x20 <= b[k] <= 0x7e and b[k+1] == 0:
                k += 2
            if k == j: break
            if k >= n - 1: break
            if b[k] != 0 or b[k+1] != 0: break
            s = b[j:k].decode('latin1')
            if not is_name(s): break
            names.append((j, s))
            j = k + 2
        if len(names) >= min_run:
            runs.append((i, j, names))
            i = j
        else:
            i += 1
    return runs

def scan_ascii_runs(b, min_run=6):
    runs = []
    for m in re.finditer(rb'(?:[A-Za-z][A-Za-z0-9_]{2,40}\x00){5,}', b):
        names = []
        j = m.start()
        while j < m.end():
            e = b.find(b'\x00', j)
            names.append((j, b[j:e].decode('latin1')))
            j = e + 1
        runs.append((m.start(), m.end(), names))
    return runs

def guid_before(b, off, back=40):
    """在表起点附近找 GUID 结构（16 字节，Data1 是任意 DWORD，Data2/3 常见值，Data4 随机）"""
    res = []
    for k in range(max(0, off-back), off):
        g = b[k:k+16]
        if len(g) < 16: continue
        d1 = struct.unpack_from('<I', g, 0)[0]
        d2 = struct.unpack_from('<H', g, 4)[0]
        d3 = struct.unpack_from('<H', g, 6)[0]
        if d2 in (0, 1, 2, 3, 0xFFFF) or True:
            res.append((k, '%08X-%04X-%04X-%s' % (d1, d2, d3, g[8:16].hex().upper())))
    return res[-3:]

def dump(fn, path, tag):
    b = open(path, 'rb').read()
    lines = ['# 名字表提取: %s (%d bytes)' % (os.path.basename(path), len(b)), '']
    u = scan_utf16_runs(b)
    a = scan_ascii_runs(b)
    lines.append('## UTF-16 表 (%d 个连续段，共 %d 项)' % (len(u), sum(len(x[2]) for x in u)))
    for st, en, names in u:
        lines.append('--- 段 @0x%X..0x%X (%d 项) ---' % (st, en, len(names)))
        for off, s in names:
            lines.append('0x%08X\t%s' % (off, s))
    lines.append('')
    lines.append('## ASCII 表 (%d 个连续段，共 %d 项)' % (len(a), sum(len(x[2]) for x in a)))
    for st, en, names in a:
        lines.append('--- 段 @0x%X..0x%X (%d 项) ---' % (st, en, len(names)))
        for off, s in names:
            lines.append('0x%08X\t%s' % (off, s))
    open(os.path.join(OUT, fn), 'w', encoding='utf-8').write('\n'.join(lines))
    print('WROTE', fn, 'utf16_segments=%d items=%d | ascii_segments=%d items=%d' % (
        len(u), sum(len(x[2]) for x in u), len(a), sum(len(x[2]) for x in a)))
    return u, a

if __name__ == '__main__':
    dump('name-tables-mstsc.txt', SAMPLE_MSTSC, 'mstsc')
    dump('name-tables-mstscax.txt', SAMPLE_MSTSCAX, 'mstscax')
    dump('name-tables-mstsc-mui.txt', SAMPLE_MSTSC_MUI, 'muiexe')
    dump('name-tables-mstscax-mui.txt', SAMPLE_MSTSCAX_MUI, 'muiaxdll')
