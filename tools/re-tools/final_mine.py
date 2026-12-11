# 从仓库根运行：python tools/re-tools/final_mine.py；路径基准见 _paths.py。
# -*- coding: utf-8 -*-
# 收尾挖矿：名字表(gap<=8)、TS_PROP/IID/CLSID 令牌、注册表、命令行参数
import os, re, json, collections
from _paths import RE_DATA, RE_MINE
D = RE_DATA
O = RE_MINE
os.makedirs(O, exist_ok=True)

def load(fn):
    rows = []
    rx = re.compile(r'^(0x[0-9A-Fa-f]{8})\t(.*)$')
    with open(os.path.join(D, fn), encoding='utf-8') as f:
        for line in f:
            m = rx.match(line.rstrip('\n'))
            if not m: continue
            rows.append((int(m.group(1), 16), m.group(2)))
    return rows

SRC = {
 'mstsc.exe':      dict(u=load('mstsc_exe.utf16.txt'),  a=load('mstsc_exe.ascii.txt')),
 'mstscax.dll':    dict(u=load('mstscax_dll.utf16.txt'), a=load('mstscax_dll.ascii.txt')),
 'mstsc.exe.mui':  dict(u=load('mstsc_exe_mui.utf16.txt'), a=load('mstsc_exe_mui.ascii.txt')),
 'mstscax.dll.mui':dict(u=load('mstscax_dll_mui.utf16.txt'), a=load('mstscax_dll_mui.ascii.txt')),
}

def tables(items, align, gapmax, minrun=4):
    items = sorted(items)
    runs = []; cur = []
    for off, s in items:
        if align and off % align != 0:
            if len(cur) >= minrun: runs.append(cur)
            cur = []
            continue
        if cur:
            po, ps = cur[-1]
            pe = po + len(ps) * 2 + 2 if align else po + len(ps) + 1
            if 0 <= off - pe <= gapmax:
                cur.append((off, s))
            else:
                if len(cur) >= minrun: runs.append(cur)
                cur = [(off, s)]
        else:
            cur = [(off, s)]
    if len(cur) >= minrun: runs.append(cur)
    return runs

def is_name(s):
    return 2 <= len(s) <= 64 and bool(re.match(r'^[A-Za-z0-9][A-Za-z0-9 _\-\.:&/\[\]%,]+$', s)) and not s.endswith('.')

with open(os.path.join(O, 'tables-found.tsv'), 'w', encoding='utf-8') as f:
    f.write('# 名字表（8/4 字节对齐 + gap<=8 的连续短串），来源 编码 段起止 项\n')
    for name, d in SRC.items():
        for kind, items, align, gap in (('U16', d['u'], 8, 8), ('ASC', d['a'], 4, 4)):
            for run in tables(items, align, gap):
                vals = [(o, s) for o, s in run if is_name(s)]
                if len(vals) < 4: continue
                f.write('## %s %s @0x%X..0x%X (%d 项, 其中名字 %d)\n' % (
                    name, kind, run[0][0], run[-1][0], len(run), len(vals)))
                for o, s in run:
                    f.write('  0x%08X\t%s\n' % (o, s))
print('tables done')

# ---- 令牌采集 ----
pats = {
 'TS_PROP':   re.compile(r'TS_PROP_[A-Z0-9_]{3,60}'),
 'TS_CAPSET': re.compile(r'TS_CAPSETTYPE_[A-Z0-9_]{3,40}'),
 'TS_EVENT':  re.compile(r'TS_EVENT_[A-Z0-9_]{3,50}'),
 'UTREG':     re.compile(r'UTREG_[A-Z0-9_]{3,60}'),
 'RDCLIENT':  re.compile(r'RDCLIENT_[A-Z0-9_]{3,50}'),
 'IID':       re.compile(r'IID_[A-Za-z0-9_]{3,60}'),
 'CLSID':     re.compile(r'CLSID_[A-Za-z0-9_]{3,60}'),
 'IInterface':re.compile(r'\bI(?:Ms|WTS|Rdp|RDP|TS|RemoteDesktop|VirtualChannel|Tsc|RdpClient)[A-Za-z0-9]{2,50}'),
 'TSHOST':    re.compile(r'TS_HOST_[A-Z0-9_]{3,40}'),
}
tok = collections.defaultdict(lambda: collections.defaultdict(list))
for name, d in SRC.items():
    for kind, items in (('U16', d['u']), ('ASC', d['a'])):
        for off, s in items:
            for pname, rx in pats.items():
                for m in rx.finditer(s):
                    v = m.group()
                    if len(tok[pname][v]) < 4:
                        tok[pname][v].append('%s %s 0x%X' % (name, kind, off))
with open(os.path.join(O, 'tokens.tsv'), 'w', encoding='utf-8') as f:
    for pname in pats:
        f.write('## %s (%d)\n' % (pname, len(tok[pname])))
        for v in sorted(tok[pname]):
            f.write('  %s\t%s\n' % (v, ' | '.join(tok[pname][v])))
print('tokens done', {k: len(v) for k, v in tok.items()})

# ---- 注册表 ----
reg = collections.defaultdict(list)
REGRX = re.compile(r'(?:SOFTWARE|Software|System|SYSTEM)\\[\\A-Za-z0-9 _\-\.\{\}]+')
KEYS = ['Terminal Server Client','RemoteDesktop','Policies\\Microsoft\\Windows NT','HKEY_CURRENT_USER',
        'HKEY_LOCAL_MACHINE','UsernameHint','CertHash','MRU','Default','Servers','tsclient','Client\\Default',
        'Registry','RegOpenKey','RegQueryValue','RegSetValue','RegCreateKey','Terminal Services Client',
        'WinSta0','RDP','SideBySide','Workspace','\\Software\\']
for name, d in SRC.items():
    for kind, items in (('U16', d['u']), ('ASC', d['a'])):
        for off, s in items:
            for m in REGRX.finditer(s):
                reg[m.group()].append('%s %s 0x%X (in: %s)' % (name, kind, off, s[:80]))
            for k in KEYS:
                if k in s and ('\\' in s or k in ('UsernameHint', 'CertHash', 'Servers', 'Default')):
                    reg[k + ' [token]'].append('%s %s 0x%X (in: %s)' % (name, kind, off, s[:100]))
with open(os.path.join(O, 'registry-paths.tsv'), 'w', encoding='utf-8') as f:
    f.write('# 注册表相关（路径 + 关键 token）\n')
    for k in sorted(reg):
        f.write('%s\t%s\n' % (k, ' | '.join(reg[k][:4])))
print('registry done', len(reg))

# ---- 命令行参数 ----
cli = collections.defaultdict(list)
CLIRX = re.compile(r'(?<![A-Za-z0-9])(?:/|-{1,2})([A-Za-z][A-Za-z0-9]{1,20})\b')
for name, d in SRC.items():
    for kind, items in (('U16', d['u']), ('ASC', d['a'])):
        for off, s in items:
            if name.endswith('.mui'): continue
            for m in CLIRX.finditer(s):
                a = m.group(0)
                cli[a].append('%s %s 0x%X (in: %s)' % (name, kind, off, s[:120]))
with open(os.path.join(O, 'cli-args-raw.tsv'), 'w', encoding='utf-8') as f:
    f.write('# 疑似命令行开关（/x 或 -x）\n')
    for k in sorted(cli):
        f.write('%s\t%s\n' % (k, ' | '.join(cli[k][:3])))
print('cli done', len(cli))

# ---- MUI 资源文本（干净版）----
for src, dst in (('mstsc_exe_mui.rsrc.txt', 'mui-exe-clean.txt'), ('mstscax_dll_mui.rsrc.txt', 'mui-ax-clean.txt')):
    p = os.path.join(D, src)
    if not os.path.exists(p): continue
    t = open(p, encoding='utf-8', errors='replace').read()
    t = ''.join(ch if (ch == '\n' or ch == '\t' or ord(ch) >= 0x20) else '' for ch in t)
    open(os.path.join(O, dst), 'w', encoding='utf-8').write(t)
    print('cleaned', dst, len(t))
print('done')
