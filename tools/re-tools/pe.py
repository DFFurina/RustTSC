# 从仓库根运行：python tools/re-tools/pe.py；路径基准见 _paths.py。
# -*- coding: utf-8 -*-
# PE 结构解析器：头/节表/导入表/延迟导入/导出表/资源目录
# 用法: python pe.py <file> <out_dir> [tag]
import sys, os, struct, json, collections

def u16(b, o): return struct.unpack_from('<H', b, o)[0]
def u32(b, o): return struct.unpack_from('<I', b, o)[0]
def i32(b, o): return struct.unpack_from('<i', b, o)[0]
def u64(b, o): return struct.unpack_from('<Q', b, o)[0]

def cstr(b, o, limit=512):
    if o is None: return ''
    e = b.find(b'\x00', o)
    if e < 0 or e - o > limit: e = min(len(b), o + limit)
    return b[o:e].decode('utf-8', 'replace')

MACHINE = {0x14c: 'I386', 0x8664: 'AMD64', 0x1c0: 'ARM', 0xaa64: 'ARM64'}
SUBSYS = {1: 'NATIVE', 2: 'WINDOWS_GUI', 3: 'WINDOWS_CUI', 9: 'WINDOWS_CE_GUI'}
DLLCHAR = {0x0001: 'HIGH_ENTROPY_VA', 0x0020: 'DYNAMIC_BASE', 0x0040: 'FORCE_INTEGRITY',
           0x0080: 'NX_COMPAT', 0x0100: 'NO_ISOLATION', 0x0200: 'NO_SEH', 0x0400: 'NO_BIND',
           0x0800: 'APPCONTAINER', 0x1000: 'WDM_DRIVER', 0x2000: 'GUARD_CF', 0x4000: 'TERMINAL_SERVER_AWARE'}
SCNCHAR = {0x00000008: 'TYPE_NO_PAD', 0x00000020: 'CNT_CODE', 0x00000040: 'CNT_INITIALIZED_DATA',
           0x00000080: 'CNT_UNINITIALIZED_DATA', 0x00000100: 'LNK_OTHER', 0x00000200: 'LNK_INFO',
           0x00000800: 'LNK_REMOVE', 0x00001000: 'LNK_COMDAT', 0x00008000: 'GPREL',
           0x01000000: 'LNK_NRELOC_OVFL', 0x02000000: 'MEM_DISCARDABLE', 0x04000000: 'MEM_NOT_CACHED',
           0x08000000: 'MEM_NOT_PAGED', 0x10000000: 'MEM_SHARED', 0x20000000: 'MEM_EXECUTE',
           0x40000000: 'MEM_READ', 0x80000000: 'MEM_WRITE'}
RESTYPE = {1: 'CURSOR', 2: 'BITMAP', 3: 'ICON', 4: 'MENU', 5: 'DIALOG', 6: 'STRING',
           7: 'FONTDIR', 8: 'FONT', 9: 'ACCELERATOR', 10: 'RCDATA', 11: 'MESSAGETABLE',
           12: 'GROUP_CURSOR', 14: 'GROUP_ICON', 16: 'VERSION', 17: 'DLGINCLUDE',
           19: 'PLUGPLAY', 20: 'VXD', 21: 'ANICURSOR', 22: 'ANIICON', 23: 'HTML', 24: 'MANIFEST'}

class PE:
    def __init__(self, path):
        self.path = path
        self.b = open(path, 'rb').read()
        b = self.b
        self.dos_off = 0
        if b[:2] != b'MZ': raise SystemExit('not MZ')
        e_lfanew = u32(b, 0x3c)
        self.e_lfanew = e_lfanew
        if b[e_lfanew:e_lfanew+4] != b'PE\0\0': raise SystemExit('not PE')
        coff = e_lfanew + 4
        self.coff = coff
        self.machine = u16(b, coff)
        self.nsections = u16(b, coff + 2)
        self.timestamp = u32(b, coff + 4)
        self.ptr_symtab = u32(b, coff + 8)
        self.nsyms = u32(b, coff + 12)
        self.size_opt = u16(b, coff + 16)
        self.characteristics = u16(b, coff + 18)
        self.opt = coff + 20
        self.magic = u16(b, self.opt)
        self.pe32plus = (self.magic == 0x20b)
        o = self.opt
        self.linker = (u16(b, o+2), u16(b, o+3))
        self.size_code = u32(b, o+4)
        self.size_init = u32(b, o+8)
        self.size_uninit = u32(b, o+12)
        self.entry = u32(b, o+16)
        self.base_code = u32(b, o+20)
        if self.pe32plus:
            self.image_base = u64(b, o+24)
            self.sect_align = u32(b, o+32); self.file_align = u32(b, o+36)
            ddir_at = o + 112
        else:
            self.image_base = u32(b, o+28)
            self.sect_align = u32(b, o+32); self.file_align = u32(b, o+36)
            ddir_at = o + 96
        self.subsystem = u16(b, o + (68 if self.pe32plus else 68))
        self.dllchar = u16(b, o + (70 if self.pe32plus else 70))
        self.ddir_at = ddir_at
        self.ddirs = []
        for i in range(16):
            self.ddirs.append((u32(b, ddir_at + i*8), u32(b, ddir_at + i*8 + 4)))
        # sections
        st = coff + 20 + self.size_opt
        self.sections = []
        for i in range(self.nsections):
            off = st + i*40
            nm = b[off:off+8].rstrip(b'\x00').decode('latin1')
            s = dict(idx=i, name=nm, vsize=u32(b, off+8), va=u32(b, off+12),
                     rawsize=u32(b, off+16), rawptr=u32(b, off+20),
                     reloc=u32(b, off+24), nreloc=u16(b, off+32),
                     characteristics=u32(b, off+36))
            s['raw_end'] = s['rawptr'] + s['rawsize']
            self.sections.append(s)

    def rva2off(self, rva):
        for s in self.sections:
            if s['va'] <= rva < s['va'] + max(s['vsize'], s['rawsize']):
                d = rva - s['va']
                if d < s['rawsize']: return s['rawptr'] + d
        return None
    def rva2sec(self, rva):
        for s in self.sections:
            if s['va'] <= rva < s['va'] + max(s['vsize'], s['rawsize']): return s
        return None
    def dd(self, i): return self.ddirs[i]

    def imports(self):
        out = []
        rva = self.dd(1)[0]
        if not rva: return out
        o = self.rva2off(rva)
        while True:
            oft = u32(self.b, o); name_rva = u32(self.b, o+12); ft = u32(self.b, o+16)
            if oft == 0 and name_rva == 0 and ft == 0: break
            dll = cstr(self.b, self.rva2off(name_rva))
            funcs = []
            thunk = oft or ft
            to = self.rva2off(thunk)
            k = 0
            while True:
                if self.pe32plus:
                    v = u64(self.b, to + k*8)
                else:
                    v = u32(self.b, to + k*4)
                if v == 0: break
                if self.pe32plus:
                    hi = v >> 63
                else:
                    hi = v >> 31
                if hi:
                    funcs.append(('ord', v & 0xffff))
                else:
                    funcs.append(('name', cstr(self.b, (self.rva2off(v & 0x7fffffff) or 0) + 2)))
                k += 1
                if k > 20000: break
            out.append(dict(dll=dll, desc_rva=rva, thunk_rva=thunk, funcs=funcs))
            o += 20
            if len(out) > 500: break
        return out

    def delay_imports(self):
        out = []
        rva = self.dd(13)[0]
        if not rva: return out
        o = self.rva2off(rva)
        if o is None: return out
        while True:
            attrs = u32(self.b, o)
            name_rva = u32(self.b, o+4)
            if name_rva == 0: break
            dll = cstr(self.b, self.rva2off(name_rva))
            int_rva = u32(self.b, o+16)
            iat_rva = u32(self.b, o+8)
            # VA-encoded fields when attrs bit0 set
            base = self.image_base if (attrs & 1) else 0
            if base:
                name_rva -= 0; # relative already
            thunk = int_rva if int_rva else iat_rva
            to = self.rva2off(thunk if not (attrs & 1) else thunk)
            funcs = []
            if to:
                k = 0
                while True:
                    if self.pe32plus: v = u64(self.b, to + k*8)
                    else: v = u32(self.b, to + k*4)
                    if v == 0: break
                    hi = (v >> 63) if self.pe32plus else (v >> 31)
                    if hi: funcs.append(('ord', v & 0xffff))
                    else:
                        off = self.rva2off(v & 0x7fffffff)
                        funcs.append(('name', cstr(self.b, (off or 0) + 2) if off else '?'))
                    k += 1
                    if k > 5000: break
            out.append(dict(dll=dll, funcs=funcs))
            o += 32
            if len(out) > 200: break
        return out

    def exports(self):
        rva, size = self.dd(0)
        if not rva:
            return dict(present=False)
        o = self.rva2off(rva)
        name = cstr(self.b, self.rva2off(u32(self.b, o+12)))
        base = u32(self.b, o+16)
        ne = u32(self.b, o+20); nnames = u32(self.b, o+24)
        eat = self.rva2off(u32(self.b, o+28))
        enpt = self.rva2off(u32(self.b, o+32))
        eot = self.rva2off(u32(self.b, o+36))
        addrs = [u32(self.b, eat + i*4) for i in range(ne)]
        names = []
        for i in range(nnames):
            nr = u32(self.b, enpt + i*4)
            oi = u16(self.b, eot + i*2)
            names.append((cstr(self.b, self.rva2off(nr)), oi + base))
        named = {va: nm for nm, va in names}
        items = []
        for i, a in enumerate(addrs):
            ordv = base + i
            if a == 0: continue
            kind = 'code/data'
            target = None
            if rva <= a < rva + size:
                target = 'FORWARD -> ' + cstr(self.b, self.rva2off(a))
                kind = 'forwarder'
            elif a == 0:
                kind = 'empty (hole)'
            items.append(dict(ordinal=ordv, name=named.get(ordv), rva=a, kind=kind, target=target))
        return dict(present=True, name=name, base=base, nfunctions=ne, nnames=nnames,
                    items=items)

    def resources(self):
        rva, size = self.dd(2)
        if not rva: return dict(present=False, tree=[])
        base_off = self.rva2off(rva)
        rows = []
        def walk(off, path):
            n_named = u16(self.b, off+12); n_id = u16(self.b, off+14)
            for i in range(n_named + n_id):
                ent = off + 16 + i*8
                name_or_id = u32(self.b, ent)
                sub = u32(self.b, ent+4)
                if name_or_id & 0x80000000:
                    noff = base_off + (name_or_id & 0x7fffffff)
                    ln = u16(self.b, noff)
                    label = self.b[noff+2:noff+2+ln*2].decode('utf-16-le', 'replace')
                    is_named = True
                else:
                    label = name_or_id; is_named = False
                if sub & 0x80000000:
                    walk(base_off + (sub & 0x7fffffff), path + [(label, is_named)])
                else:
                    de = base_off + sub
                    drva = u32(self.b, de); dsize = u32(self.b, de+4)
                    rows.append(dict(path=path + [(label, is_named)], size=dsize, rva=drva,
                                     offset=self.rva2off(drva)))
        walk(base_off, [])
        return dict(present=True, base_rva=rva, size=size, count=len(rows), tree=rows)

def dump(pe, out_dir, tag):
    os.makedirs(out_dir, exist_ok=True)
    b = pe.b
    out = []
    A = out.append
    A('# PE 结构报告: %s' % os.path.basename(pe.path))
    A('')
    A('文件大小: %d bytes (0x%X)' % (len(b), len(b)))
    A('SHA-256: %s' % __import__('hashlib').sha256(b).hexdigest().upper())
    A('e_lfanew(PE 头偏移): 0x%X' % pe.e_lfanew)
    A('Machine: 0x%X (%s)' % (pe.machine, MACHINE.get(pe.machine, '?')))
    A('NumberOfSections: %d' % pe.nsections)
    A('TimeDateStamp: 0x%08X' % pe.timestamp)
    A('SizeOfOptionalHeader: 0x%X' % pe.size_opt)
    A('Characteristics: 0x%04X' % pe.characteristics)
    A('Magic: 0x%X (%s)' % (pe.magic, 'PE32+' if pe.pe32plus else 'PE32'))
    A('LinkerVersion: %d.%d' % pe.linker)
    A('SizeOfCode=0x%X(数据目录前) SizeOfInitializedData=0x%X SizeOfUninitializedData=0x%X' % (pe.size_code, pe.size_init, pe.size_uninit))
    A('AddressOfEntryPoint(RVA)=0x%X' % pe.entry)
    A('ImageBase=0x%X  SectionAlignment=0x%X  FileAlignment=0x%X' % (pe.image_base, pe.sect_align, pe.file_align))
    A('Subsystem: %d (%s)' % (pe.subsystem, SUBSYS.get(pe.subsystem, '?')))
    A('DllCharacteristics: 0x%04X [%s]' % (pe.dllchar, ', '.join(v for k, v in DLLCHAR.items() if pe.dllchar & k)))
    A('')
    A('## 数据目录')
    A('')
    NAMES = ['Export', 'Import', 'Resource', 'Exception', 'Security', 'BaseReloc', 'Debug',
             'Architecture', 'GlobalPtr', 'TLS', 'LoadConfig', 'BoundImport', 'IAT',
             'DelayImport', 'CLR', 'Reserved']
    A('| idx | 名称 | RVA | Size | 文件偏移 |')
    A('|---|---|---|---|---|')
    for i, (rva, size) in enumerate(pe.ddirs):
        if rva == 0 and size == 0: continue
        A('| %d | %s | 0x%X | 0x%X | %s |' % (i, NAMES[i], rva, size, ('0x%X' % pe.rva2off(rva)) if pe.rva2off(rva) is not None else '-'))
    A('')
    A('## 节表')
    A('')
    A('| # | Name | VirtAddr(RVA) | VirtSize | RawPtr | RawSize | 特征 |')
    A('|---|---|---|---|---|---|---|')
    for s in pe.sections:
        fl = ', '.join(v for k, v in SCNCHAR.items() if s['characteristics'] & k and k < 0x01000000)
        A('| %d | %s | 0x%X | 0x%X | 0x%X | 0x%X | 0x%08X %s |' % (
            s['idx'], s['name'], s['va'], s['vsize'], s['rawptr'], s['rawsize'], s['characteristics'], fl))
    A('')
    imp = pe.imports()
    total = sum(len(i['funcs']) for i in imp)
    A('## 导入表 (%d 个 DLL, 共 %d 个导入项)' % (len(imp), total))
    A('')
    for i in imp:
        A('### %s (%d)' % (i['dll'], len(i['funcs'])))
        A('')
        A('```')
        for kind, v in i['funcs']:
            A(str(v) if kind == 'name' else '#%d' % v)
        A('```')
        A('')
    di = pe.delay_imports()
    if di:
        A('## 延迟导入表 (%d 个 DLL)' % len(di))
        A('')
        for i in di:
            A('### %s (%d)' % (i['dll'], len(i['funcs'])))
            A('')
            A('```')
            for kind, v in i['funcs']:
                A(str(v) if kind == 'name' else '#%d' % v)
            A('```')
            A('')
    ex = pe.exports()
    A('## 导出表')
    A('')
    if not ex.get('present'):
        A('（无导出目录）')
    else:
        A('模块名: %s  序号基: %d  函数数: %d  名字数: %d' % (ex['name'], ex['base'], ex['nfunctions'], ex['nnames']))
        A('')
        A('| Ordinal | Name | RVA | Kind |')
        A('|---|---|---|---|')
        for it in ex['items']:
            A('| %d | %s | 0x%X | %s |' % (it['ordinal'], it['name'] or '-', it['rva'], it['kind']))
    A('')
    res = pe.resources()
    A('## 资源目录')
    A('')
    if not res.get('present'):
        A('（无资源）')
    else:
        A('根 RVA=0x%X  Size=0x%X  条目数=%d' % (res['base_rva'], res['size'], res['count']))
        A('')
        cnt = collections.Counter()
        for r in res['tree']:
            t = r['path'][0][0]
            tname = RESTYPE.get(t, 'ID_%d' % t) if isinstance(t, int) else t
            cnt[tname] += 1
        A('按类型统计: ' + ', '.join('%s=%d' % (k, v) for k, v in sorted(cnt.items(), key=lambda x: -x[1])))
        A('')
        A('| Type | Name/ID | Lang | Size | FileOffset |')
        A('|---|---|---|---|---|')
        for r in res['tree']:
            p = r['path']
            t, tname = p[0]
            tn = RESTYPE.get(t, 'ID_%d' % t) if isinstance(t, int) else t
            n = p[1][0] if len(p) > 1 else '-'
            if isinstance(n, int): n = 'ID_%d' % n
            lg = p[2][0] if len(p) > 2 else '-'
            A('| %s | %s | %s | %d | %s |' % (tn, n, lg, r['size'], '0x%X' % r['offset'] if r['offset'] is not None else '-'))
    txt = '\n'.join(out)
    p = os.path.join(out_dir, '%s.pe.txt' % tag)
    open(p, 'w', encoding='utf-8').write(txt)
    # JSON sidecar for further processing
    js = dict(path=pe.path, size=len(b), machine=pe.machine, nsections=pe.nsections,
              timestamp=pe.timestamp, pe32plus=pe.pe32plus, entry=pe.entry, image_base=pe.image_base,
              subsystem=pe.subsystem, sections=pe.sections, imports=imp, delay_imports=di,
              exports=ex, resources=res, ddirs=pe.ddirs)
    with open(os.path.join(out_dir, '%s.pe.json' % tag), 'w', encoding='utf-8') as f:
        json.dump(js, f, ensure_ascii=False, indent=1, default=str)
    return p

if __name__ == '__main__':
    path = sys.argv[1]; out_dir = sys.argv[2]; tag = sys.argv[3]
    pe = PE(path)
    p = dump(pe, out_dir, tag)
    print('WROTE', p)
