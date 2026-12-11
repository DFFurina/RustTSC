# 从仓库根运行：python tools/re-tools/miner.py；路径基准见 _paths.py。
# -*- coding: utf-8 -*-
# 挖矿：.rdp 键 / 注册表路径 / 虚拟通道 / ETW / DLL 名 / 错误模板 / RTTI 类名
import os, re, json, collections, sys
from _paths import RE_DATA, RE_MINE

D = RE_DATA
OD = RE_MINE
os.makedirs(OD, exist_ok=True)

FILES = {
 'mstsc_exe': ['mstsc_exe.utf16.txt', 'mstsc_exe.ascii.txt'],
 'mstscax_dll': ['mstscax_dll.utf16.txt', 'mstscax_dll.ascii.txt'],
 'mstsc_exe_mui': ['mstsc_exe_mui.utf16.txt', 'mstsc_exe_mui.ascii.txt'],
 'mstscax_dll_mui': ['mstscax_dll_mui.utf16.txt', 'mstscax_dll_mui.ascii.txt'],
}

def load(name):
    out = []
    for fn in FILES[name]:
        p = os.path.join(D, fn)
        src = 'U16' if '.utf16.' in fn else 'A'
        with open(p, encoding='utf-8') as f:
            for line in f:
                line = line.rstrip('\n')
                if '\t' not in line: continue
                off, s = line.split('\t', 1)
                out.append((src, off, s))
    return out

data = {k: load(k) for k in FILES}

def write(fn, rows, header=''):
    with open(os.path.join(OD, fn), 'w', encoding='utf-8') as f:
        if header: f.write(header + '\n')
        for r in rows:
            f.write(('\t'.join(str(x) for x in r) if isinstance(r, (list, tuple)) else r) + '\n')
    print('WROTE', fn, len(rows))

def uniq(pairs):
    """pairs: (key, evidence) -> 去重并聚合证据"""
    d = collections.OrderedDict()
    for k, ev in pairs:
        d.setdefault(k, [])
        if ev not in d[k] and len(d[k]) < 6: d[k].append(ev)
    return d

# ---------- A) .rdp 键名 ----------
LOW_MULTI = re.compile(r'^[a-z0-9]+( [a-z0-9]+){1,4}$')
KEYVAL = re.compile(r'^[a-z0-9]+( [a-z0-9]+)*:[a-z]:')
rdp_like = []
for tag, rows in data.items():
    for src, off, s in rows:
        if LOW_MULTI.match(s) and 4 <= len(s) <= 42:
            rdp_like.append((s, '%s %s %s' % (tag, src, off)))
        elif KEYVAL.match(s):
            rdp_like.append((s, '%s %s %s' % (tag, src, off)))
d = uniq(rdp_like)
write('rdp-keys-lowercase-multiword.tsv', [[k, ' | '.join(v)] for k, v in sorted(d.items())],
      '# 候选 .rdp 键（全小写多词/键值串），来源 文件 编码 偏移')

# ---------- B) 注册表路径 ----------
REG = re.compile(r'(SOFTWARE\\\\|SOFTWARE\\|System\\CurrentControlSet|HKEY_|HKCU|HKLM|CurrentVersion\\|Policies\\)', re.I)
regs = []
for tag, rows in data.items():
    for src, off, s in rows:
        if re.search(r'\\\\(SOFTWARE|System|Control|Microsoft|Policies)', s) or re.match(r'^(HKEY_|HKLM|HKCU)', s) or ('SOFTWARE' in s and '\\' in s):
            if 6 <= len(s) <= 260 and ('\\' in s):
                regs.append((s.strip(), '%s %s %s' % (tag, src, off)))
d = uniq(regs)
write('registry-paths.tsv', [[k, ' | '.join(v)] for k, v in sorted(d.items())],
      '# 注册表路径候选')

# ---------- C) 虚拟通道 ----------
CHANNELS = ['rdpdr', 'rdpsnd', 'snddbg', 'cliprdr', 'drdynvc', 'rail', 'rdpgrfx', 'udp', 'rdpecam',
            'tsmf', 'rdpsnd', 'tsmf', 'rdpudd', 'Microsoft::Windows::RDS::DisplayControl',
            'Microsoft::Windows::RDS::Input', 'Microsoft::Windows::RDS::Video', 'RDPLOCATION',
            'Microsoft::Windows::RDS::Graphics', 'Microsoft::Windows::RDS::Telemetry',
            'Microsoft::Windows::RDS::RemoteApp', 'Microsoft::Windows::RDS::Camera',
            'Microsoft::Windows::RDS::VideoCapture', 'Microsoft::Windows::RDS::AudioCapture',
            'Microsoft::Windows::RDS::AuthRedirection', 'Microsoft::Windows::RDS::RemoteProgram',
            'Microsoft::Windows::RDS::Echo', 'Microsoft::Windows::RDS::Pnp', 'echo', 'rdpinp',
            'tsmf', 'encomsp', 'remotefx', 'rdpvchan', 'pnprdr', 'termsrv', 'drprov']
chan = []
for tag, rows in data.items():
    for src, off, s in rows:
        if re.match(r'^(Microsoft::Windows::RDS::[\w]+)$', s) or s.strip() in ('rdpdr','rdpsnd','cliprdr','drdynvc','rail','rdpgrfx','RDPLOCATION','rdpecam','encomsp','tsmf','udp','echo'):
            chan.append((s.strip(), '%s %s %s' % (tag, src, off)))
        elif re.search(r'(RDPDR|CLIPRDR|DRDYNVC|RDPSND|RDPLOCATION|RDPGRFX|RDECAM)', s) and len(s) < 80:
            chan.append((s.strip(), '%s %s %s' % (tag, src, off)))
        elif re.search(r'\b(channel|Channel)\b', s) and len(s) < 120:
            chan.append((s.strip(), '%s %s %s' % (tag, src, off)))
d = uniq(chan)
write('virtual-channels-raw.tsv', [[k, ' | '.join(v)] for k, v in sorted(d.items())],
      '# 虚拟通道相关字符串（原样保留）')

# ---------- D) ETW / Provider ----------
etw = []
for tag, rows in data.items():
    for src, off, s in rows:
        if re.search(r'(Microsoft-Windows-[\w\-]+)', s) and len(s) < 200:
            etw.append((s.strip(), '%s %s %s' % (tag, src, off)))
        elif re.search(r'(ETW|Etw|EventTrace|provider|Provider)', s) and len(s) < 90 and re.search(r'guid|GUID|Trace|Provider|Session|Etw', s):
            etw.append((s.strip(), '%s %s %s' % (tag, src, off)))
d = uniq(etw)
write('etw-providers-raw.tsv', [[k, ' | '.join(v)] for k, v in sorted(d.items())],
      '# ETW Provider 相关字符串')

# ---------- E) DLL 名 ----------
DLLRE = re.compile(r'^[\w\-. ]{2,60}\.(dll|DLL|ocx|OCX|sys|SYS|exe|EXE)$')
dlls = []
for tag, rows in data.items():
    for src, off, s in rows:
        if DLLRE.match(s.strip()):
            dlls.append((s.strip(), '%s %s %s' % (tag, src, off)))
        elif re.search(r'[\w\-]+\.(dll|DLL)\b', s) and len(s) < 120:
            for m in re.finditer(r'[\w\-]{2,60}\.(?:dll|DLL)', s):
                dlls.append((m.group(), '%s %s %s (in: %s)' % (tag, src, off, s[:60])))
d = uniq(dlls)
write('dll-names.tsv', [[k, ' | '.join(v)] for k, v in sorted(d.items())], '# DLL 名候选')

# ---------- F) RTTI / C++ 类名 ----------
rtti = []
for tag, rows in data.items():
    for src, off, s in rows:
        if s.startswith('.?AV') or s.startswith('.?AU') or s.startswith('??_7'):
            rtti.append((s.strip(), '%s %s %s' % (tag, src, off)))
d = uniq(rtti)
write('rtti-class-names.tsv', [[k, ' | '.join(v)] for k, v in sorted(d.items())], '# MSVC RTTI 名字（.?AV=类）')

# ---------- G) 错误/日志/跟踪模板 ----------
errs = []
for tag, rows in data.items():
    for src, off, s in rows:
        if len(s) > 12 and re.search(r'(failed|Failed|Unable|Cannot|invalid|Invalid|not supported|error|Error|Warning|warning)', s) \
           and re.search(r'(put_|get_|IMs|RDP|Rdp|rdp|Ts|TS|cert|Cert|Cred|cred|Gateway|Redirection|channel|Channel)', s) \
           and len(s) < 220:
            errs.append((s.strip(), '%s %s %s' % (tag, src, off)))
d = uniq(errs)
write('error-log-templates.tsv', [[k, ' | '.join(v)] for k, v in sorted(d.items())], '# 错误/日志模板候选')

# ---------- H) 所有 put_/get_ 属性名（COM 兼容层基线） ----------
prop = []
for tag, rows in data.items():
    for src, off, s in rows:
        for m in re.finditer(r'\b(?:put|get|Set|Get)_([A-Z][A-Za-z0-9_]{2,40})', s):
            prop.append((m.group(1), '%s %s %s' % (tag, src, off)))
        if re.match(r'^[A-Z][A-Za-z0-9_]{3,40}$', s) and s not in ('TODO',):
            prop.append((s, '%s %s %s' % (tag, src, off)))
d = uniq(prop)
write('com-property-candidates.tsv', [[k, ' | '.join(v)] for k, v in sorted(d.items())],
      '# COM 属性/方法名候选（put_/get_/PascalCase）')
print('done')
