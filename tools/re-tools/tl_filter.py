# 从仓库根运行：python tools/re-tools/tl_filter.py；路径基准见 _paths.py。
import os
# -*- coding: utf-8 -*-
# 过滤 typelib 名字表：接口 / 方法 / 属性 / CoClass
import re, os
from _paths import RE_MINE
O = RE_MINE
lines = [l.strip() for l in open(os.path.join(O, 'typelib-mstscax.txt'), encoding='utf-8')]
NAMERX = re.compile(r'^[A-Za-z_][A-Za-z0-9_]{2,63}$')
names = [l for l in lines if NAMERX.match(l)]
ifaces = [l for l in names if re.match(r'^I[A-Z][A-Za-z0-9]*$', l)]
methods = [l for l in names if re.match(r'^(get_|put_|Set|Get)[A-Za-z0-9_]+$', l)]
classes = [l for l in names if re.match(r'^[A-Za-z][A-Za-z0-9]*(Class|Object|Control)$', l)]
other = [l for l in names if l not in ifaces and l not in methods and l not in classes]
guids = [l for l in lines if re.match(r'^\{?[0-9A-Fa-f]{8}-', l)]
out = []
out.append('# mstscax.dll TYPELIB 名字表（文件偏移 7884184 起 78484 字节）')
out.append('总字符串 %d，合法名字 %d' % (len(lines), len(names)))
out.append('')
out.append('## 接口 (%d)' % len(ifaces))
out.append(', '.join(sorted(set(ifaces))))
out.append('')
out.append('## 属性访问器 (%d)' % len(methods))
out.append(', '.join(sorted(set(methods))))
out.append('')
out.append('## 类/控件 (%d)' % len(classes))
out.append(', '.join(sorted(set(classes))))
out.append('')
out.append('## 其他名字 (%d)' % len(other))
out.append(', '.join(sorted(set(other))))
out.append('')
out.append('## GUID 文本 (%d)' % len(guids))
out.append(', '.join(sorted(set(guids))))
open(os.path.join(O, 'typelib-summary.txt'), 'w', encoding='utf-8').write('\n'.join(out))
print('\n'.join(out[:12]))
print('...')
print('ifaces:', len(set(ifaces)), 'methods:', len(set(methods)), 'classes:', len(set(classes)), 'guid:', len(set(guids)))
print('manifest:')
print(open(os.path.join(O, 'manifest-mstscax.xml'), encoding='utf-8', errors='replace').read()[:1100])
