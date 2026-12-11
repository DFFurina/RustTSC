# 从仓库根运行：python tools/re-tools/dbg2.py；路径基准见 _paths.py。
# -*- coding: utf-8 -*-
import re, os
from _paths import SAMPLE_MSTSC, SAMPLE_MSTSCAX
sys_enc = 'utf-8'
def find_ctx(path, needle, enc):
    b = open(path, 'rb').read()
    if enc == 'u16':
        pat = needle.encode('utf-16-le')
    else:
        pat = needle.encode('latin1')
    hits = [m.start() for m in re.finditer(re.escape(pat), b, re.I)]
    print('%s  %-20s %s hits=%d' % (os.path.basename(path), needle, enc, len(hits)))
    for h in hits[:5]:
        print('   @0x%X  %r' % (h, b[max(0,h-70):h+90]))
    return hits

P1 = SAMPLE_MSTSC
P2 = SAMPLE_MSTSCAX
for nd in ['screen mode id', 'full address', 'alternate shell', 'audiomode', 'use multimon',
           'session bpp', 'compression', 'networkautodetect', 'desktopheight']:
    find_ctx(P1, nd, 'u16')
print('#' * 60)
for nd in ['screen mode id', 'alternate shell', 'session bpp', 'remoteapplicationmode']:
    find_ctx(P2, nd, 'u16')
