# -*- coding: utf-8 -*-
import json
for tag in (r'D:\RustTSC\docs\re\_data\mstsc.pe.json', r'D:\RustTSC\docs\re\_data\mstscax.pe.json'):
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
