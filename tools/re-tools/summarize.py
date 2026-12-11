# 从仓库根运行：python tools/re-tools/summarize.py；路径基准见 _paths.py。
import os
# -*- coding: utf-8 -*-
# 从 tables-found.tsv 生成可读清单 + .rdp 键候选
import re, os
from _paths import RE_MINE
O = RE_MINE
txt = open(os.path.join(O, 'tables-found.tsv'), encoding='utf-8').read().split('\n')
groups = []
cur = None
for ln in txt:
    if ln.startswith('## '):
        cur = [ln, []]
        groups.append(cur)
    elif cur is not None and '\t' in ln:
        a, b = ln.strip().split('\t', 1)
        try: cur[1].append((int(a, 16), b))
        except ValueError: pass

def show(pred, title, minitems=4):
    print('#### %s' % title)
    for hdr, items in groups:
        if len(items) < minitems: continue
        if not pred(hdr, items): continue
        print(hdr)
        print('    ', ' | '.join(b for _, b in items))
    print()

isname = re.compile(r'^[A-Za-z0-9][A-Za-z0-9 _\-\.:&/\[\]%,]{1,63}$')
def clean(items):
    return [(o, s) for o, s in items if isname.match(s) and not s.endswith('.') and len(s) >= 3 and not s.startswith('0x')]

print('== 全部 ≥8 项的段 ==')
for hdr, items in groups:
    c = clean(items)
    if len(c) >= 8:
        print('%s  -> %d 名字' % (hdr, len(c)))
        print('    ', ' | '.join(s for _, s in c))
        print()

# .rdp 键候选：混合大小写名字 + 明确小写键
KEYSET = []
for hdr, items in groups:
    if 'mstsc.exe U16' in hdr or 'mstscax.dll U16' in hdr or 'mstscax.dll ASC' in hdr:
        for off, s in clean(items):
            KEYSET.append((hdr.split(' ')[0], hdr.split(' ')[1], off, s))
open(os.path.join(O, 'name-table-items.tsv'), 'w', encoding='utf-8').write(
    '\n'.join('%s\t%s\t0x%X\t%s' % r for r in KEYSET))
print('name-table-items.tsv rows=', len(KEYSET))
