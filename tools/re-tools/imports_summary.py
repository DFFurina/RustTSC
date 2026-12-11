# 从仓库根运行：python tools/re-tools/imports_summary.py；路径基准见 _paths.py。
import os
# -*- coding: utf-8 -*-
import json
from _paths import RE_DATA
for tag in (os.path.join(RE_DATA, "mstsc.pe.json"), os.path.join(RE_DATA, "mstscax.pe.json")):
    d = json.load(open(tag, encoding='utf-8'))
    print('==', tag, 'size=%d' % d['size'])
    tot = 0
    for i in d['imports']:
        tot += len(i['funcs'])
        print('  %-42s %d' % (i['dll'], len(i['funcs'])))
    print('  TOTAL %d in %d dlls' % (tot, len(d['imports'])))
    print('  delay:', [(i['dll'], len(i['funcs'])) for i in d['delay_imports']])
    ex = d['exports']
    if ex.get('present'):
        print('  exports:', [ (it['ordinal'], it['name']) for it in ex['items']])
    r = d['resources']
    print('  rsrc items:', r.get('count'))
    for row in r.get('tree', []):
        print('    ', row['path'], row['size'])
