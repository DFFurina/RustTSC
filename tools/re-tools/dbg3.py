# 从仓库根运行：python tools/re-tools/dbg3.py；路径基准见 _paths.py。
# -*- coding: utf-8 -*-
import re
from _paths import SAMPLE_MSTSC
b = open(SAMPLE_MSTSC,'rb').read()
off = 0x141900
seg = b[off:off+0x1000]
# 手工按 0000 切分 UTF-16
i = 0
out = []
while i < len(seg)-1:
    if seg[i] == 0 and seg[i+1] == 0:
        i += 2
        continue
    j = i
    while j < len(seg)-1 and not (seg[j] == 0 and seg[j+1] == 0):
        j += 2
    s = seg[i:j].decode('utf-16-le','replace')
    out.append((off+i, s))
    i = j
for o,s in out[:80]:
    print('0x%X\t%r' % (o,s))
