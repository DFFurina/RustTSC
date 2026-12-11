# 从仓库根运行：python tools/re-tools/dbg4.py；路径基准见 _paths.py。
import os
# -*- coding: utf-8 -*-
import io, sys
from _paths import RE_DATA
from _paths import SAMPLE_MSTSC
sys.stdout.reconfigure(encoding='utf-8')
p = os.path.join(RE_DATA, "mstsc_exe.utf16.txt")
txt = open(p, encoding='utf-8').read()
for nd in ['Screen Mode ID', 'Full Address', 'Alternate Shell', 'DesktopWidth', 'MRU0', 'Use Redirection Server Name']:
    print(repr(nd), 'in file:', nd in txt)
# 直接用同样的抽提逻辑对 0x141900 区域跑一遍，看输出什么
b = open(SAMPLE_MSTSC,'rb').read()
def utf16_strings(b, minlen=4):
    out=[]; i=0; n=len(b)-1; cur=bytearray(); start=0
    while i < n:
        c = b[i] | (b[i+1] << 8)
        if (0x20 <= c <= 0xD7FF) or (0xE000 <= c <= 0xFFFD) or c in (9,10,13):
            if not cur: start=i
            cur += b[i:i+2]; i += 2
        else:
            if len(cur) >= minlen*2: out.append((start, cur.decode('utf-16-le','replace')))
            cur = bytearray(); i += 1
    return out
res = utf16_strings(b)
print('total', len(res))
hit = [r for r in res if 0x141000 <= r[0] <= 0x144000]
print('in region 0x141000-0x144000:', len(hit))
for o,s in hit[:40]:
    print('  0x%X %r' % (o, s[:60]))
