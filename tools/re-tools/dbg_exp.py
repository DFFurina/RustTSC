# 从仓库根运行：python tools/re-tools/dbg_exp.py；路径基准见 _paths.py。
import os
# -*- coding: utf-8 -*-
import sys, struct
sys.path.insert(0, r'TOOLS_DIR')
from pe import PE, u16, u32, cstr
from _paths import SAMPLE_MSTSC, SAMPLE_MSTSCAX
TOOLS_DIR = os.path.dirname(os.path.abspath(__file__))
for path in [SAMPLE_MSTSCAX, SAMPLE_MSTSC]:
    pe = PE(path)
    b = pe.b
    print('=' * 70)
    print(path)
    print('data dirs:')
    for i, (rva, size) in enumerate(pe.ddirs):
        if rva or size:
            print('  [%2d] rva=0x%-8X size=0x%-8X off=%s' % (i, rva, size, hex(pe.rva2off(rva)) if pe.rva2off(rva) is not None else '-'))
    rva, size = pe.dd(0)
    if not rva:
        print('no exports'); continue
    o = pe.rva2off(rva)
    raw = b[o:o+40]
    print('raw export dir bytes:', raw.hex(' '))
    fields = dict(Characteristics=u32(b, o), TimeDateStamp=u32(b, o+4),
                  MajorVersion=u16(b, o+8), MinorVersion=u16(b, o+10),
                  Name=u32(b, o+12), Base=u32(b, o+16),
                  NumberOfFunctions=u32(b, o+20), NumberOfNames=u32(b, o+24),
                  AddressOfFunctions=u32(b, o+28), AddressOfNames=u32(b, o+32),
                  AddressOfNameOrdinals=u32(b, o+36))
    for k, v in fields.items():
        print('  %-22s = 0x%X (%d)' % (k, v, v))
    print('  module name =', repr(cstr(b, pe.rva2off(fields['Name']))))
    nf, nn = fields['NumberOfFunctions'], fields['NumberOfNames']
    base = fields['Base']
    if nf < 2000 and nn < 2000:
        eat = pe.rva2off(fields['AddressOfFunctions'])
        enpt = pe.rva2off(fields['AddressOfNames'])
        eot = pe.rva2off(fields['AddressOfNameOrdinals'])
        print('  eat_off=%s enpt_off=%s eot_off=%s' % (hex(eat) if eat else eat, hex(enpt) if enpt else enpt, hex(eot) if eot else eot))
        addrs = [u32(b, eat+i*4) for i in range(nf)]
        names = []
        for i in range(nn):
            nr = u32(b, enpt+i*4)
            oi = u16(b, eot+i*2)
            names.append((cstr(b, pe.rva2off(nr)), oi+base))
        print('  names:', names)
        named = dict((va, n) for n, va in names)
        for i, a in enumerate(addrs):
            print('   ord %-4d rva=0x%-8X name=%s' % (base+i, a, named.get(base+i, '-')))
