# 从仓库根运行：python tools/re-tools/rawfind.py；路径基准见 _paths.py。
# -*- coding: utf-8 -*-
# 原始字节级搜索：确认关键字符串是否以 ASCII/UTF-16/其他编码存在
import re, sys, os
from _paths import SAMPLE_MSTSC, SAMPLE_MSTSCAX, SAMPLE_MSTSCAX_MUI, SAMPLE_MSTSC_MUI
FILES = [SAMPLE_MSTSC, SAMPLE_MSTSCAX,
         SAMPLE_MSTSC_MUI, SAMPLE_MSTSCAX_MUI]
NEEDLES = [b'screen mode id', b'full address', b'alternate shell', b'desktopwidth',
           b'audiomode', b'redirectclipboard', b'use multimon', b'bandwidthautodetect',
           b'keyboardhook', b'session bpp', b'compression:i', b':i:2', b':s:', b'gatewayhostname',
           b'remoteapplicationmode', b'rdpdr', b'cliprdr', b'drdynvc', b'rdpsnd', b'rail',
           b'RDPLOCATION', b'rfx', b'avc444', b'h264', b'RemoteFX', b'EGFX', b'udp']
for f in FILES:
    b = open(f, 'rb').read()
    lo = b.lower()
    print('=' * 72); print(os.path.basename(f), len(b))
    for nd in NEEDLES:
        n = nd.lower()
        a = lo.count(n)              # 任意大小写 ASCII
        u = lo.count(n.decode().encode('utf-16-le').replace(b'\x00\x0b', b'\x00\x0b')) if False else b.lower().count(n.decode().encode('utf-16-le'))
        # UTF-16LE 小写搜索：把 search 转成小写 utf16
        utf16 = n.decode('ascii').encode('utf-16-le')
        cnt16 = b.lower().count(utf16)
        if a or cnt16:
            # 首个 ASCII 命中
            i = lo.find(n)
            ctx = b[max(0, i-40):i+60] if i >= 0 else b''
            print('  %-24s ascii=%d utf16=%d' % (nd.decode(), a, cnt16))
            if a:
                print('      ctx@0x%X: %s' % (i, ctx.decode('latin1').replace('\r','\\r').replace('\n','\\n')))
