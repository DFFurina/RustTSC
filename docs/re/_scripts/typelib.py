# -*- coding: utf-8 -*-
# 提取 mstscax.dll TYPELIB(78484B) 与 MANIFEST 的可读内容
import sys, os, re
sys.path.insert(0, r'D:\RustTSC\docs\re\_scripts')
from pe import PE
O = r'D:\RustTSC\docs\re\_mined'

def u16strs(b, minlen=3):
    out = []
    for m in re.finditer(rb'(?:[\x20-\x7e]\x00){%d,}' % minlen, b):
        out.append(m.group().decode('utf-16-le'))
    for m in re.finditer(rb'[\x20-\x7e]{%d,}' % minlen, b):
        out.append(m.group().decode('latin1'))
    return out

pe = PE(r'D:\RustTSC\samples\mstscax.dll')
b = pe.b
tl = b[7884184:7884184+78484]
with open(os.path.join(O, 'typelib-mstscax.txt'), 'w', encoding='utf-8') as f:
    seen = set()
    for s in u16strs(tl, 3):
        if s in seen: continue
        seen.add(s)
        f.write(s + '\n')
print('mstscax typelib unique strings:', len(seen))

mf = b[7882064:7882064+1117]
with open(os.path.join(O, 'manifest-mstscax.xml'), 'w', encoding='utf-8', errors='replace') as f:
    f.write(mf.decode('utf-8', 'replace'))
print('manifest bytes:', len(mf))

vf = b[7883184:7883184+996]
with open(os.path.join(O, 'version-mstscax.txt'), 'w', encoding='utf-8') as f:
    f.write('\n'.join(u16strs(vf, 2)))

b1 = open(r'D:\RustTSC\samples\mstsc.exe', 'rb').read()
mf1 = b1[0x1702B0:0x1702B0+944]
open(os.path.join(O, 'manifest-mstsc.xml'), 'w', encoding='utf-8', errors='replace').write(mf1.decode('utf-8', 'replace'))
print('mstsc manifest bytes:', len(mf1))
