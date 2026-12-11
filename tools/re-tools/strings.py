# 从仓库根运行：python tools/re-tools/strings.py；路径基准见 _paths.py。
# -*- coding: utf-8 -*-
# 字符串抽取 + 资源(STRINGTABLE/DIALOG/MENU)文本抽取
# 用法: python strings.py <exe/dll> <out_dir> <tag>
import sys, os, struct, json, re, collections

def read(p): return open(p, 'rb').read()

ASCII_RE = re.compile(rb'[\x20-\x7e]{4,}')
def ascii_strings(b, minlen=4):
    out = []
    for m in re.finditer(rb'[\x20-\x7e]{%d,}' % minlen, b):
        out.append((m.start(), m.group().decode('latin1')))
    return out

def _valid_char(c):
    # 落单的高字节 ASCII（例如 0x6300 = 'c' 左移 8 位）说明当前偶数/奇数对齐错了
    if (c & 0xFF) == 0 and 0x20 <= (c >> 8) <= 0x7E:
        return False
    return (0x20 <= c <= 0xD7FF) or (0xE000 <= c <= 0xFFFD) or c in (9, 10, 13)

def utf16_strings(b, minlen=4):
    """UTF-16LE 抽取。遇到错位伪宽字符时 +1 翻转对齐，避免整段变乱码"""
    out = []
    i = 0
    n = len(b) - 1
    cur = bytearray(); start = 0
    while i < n:
        c = b[i] | (b[i+1] << 8)
        if _valid_char(c):
            if not cur: start = i
            cur += b[i:i+2]
            i += 2
        else:
            if len(cur) >= minlen * 2:
                out.append((start, cur.decode('utf-16-le', 'replace')))
            cur = bytearray()
            i += 1
    if len(cur) >= minlen * 2:
        out.append((start, cur.decode('utf-16-le', 'replace')))
    return out

# ---------- 资源解析 ----------
def parse_rsrc(pe, b):
    """返回 [(type, name, lang, data_offset, size)]"""
    rva, size = pe.dd(2)
    if not rva: return []
    base = pe.rva2off(rva)
    rows = []
    def walk(off, path):
        n_named = struct.unpack_from('<H', b, off+12)[0]
        n_id = struct.unpack_from('<H', b, off+14)[0]
        for i in range(n_named + n_id):
            ent = off + 16 + i*8
            nid = struct.unpack_from('<I', b, ent)[0]
            sub = struct.unpack_from('<I', b, ent+4)[0]
            if nid & 0x80000000:
                noff = base + (nid & 0x7fffffff)
                ln = struct.unpack_from('<H', b, noff)[0]
                label = b[noff+2:noff+2+ln*2].decode('utf-16-le', 'replace')
            else:
                label = nid
            if sub & 0x80000000:
                walk(base + (sub & 0x7fffffff), path + [label])
            else:
                de = base + sub
                drva, dsize = struct.unpack_from('<II', b, de)
                rows.append((path[0], path[1] if len(path) > 1 else None,
                             path[2] if len(path) > 2 else None, pe.rva2off(drva), dsize))
    walk(base, [])
    return rows

def parse_stringtable(data):
    """RT_STRING: 16 个字符串一块，每块前 2 字节长度(字符数)"""
    out = []
    off = 0
    block = 0
    n = len(data)
    while off + 2 <= n:
        for i in range(16):
            if off + 2 > n: break
            ln = struct.unpack_from('<H', data, off)[0]
            off += 2
            if off + ln*2 > n: ln = max(0, (n - off)//2)
            s = data[off:off+ln*2].decode('utf-16-le', 'replace')
            off += ln*2
            if s:
                out.append((block*16 + i, s))
        block += 1
    return out

def _align4(o): return (o + 3) & ~3
def _align2(o): return (o + 1) & ~1

def parse_dialog(data, dlgver=None):
    """DLGTEMPLATE / DLGTEMPLATEEX 提取 caption 与控件文本"""
    out = []
    o = 0
    n = len(data)
    if n < 4: return out
    # 判据：ex 版 style 的高位是 dlgver=1 时组成为 dlgVer(2)+signature(2)
    dlgver, sig = struct.unpack_from('<HH', data, 0)
    is_ex = (dlgver == 1 and sig == 0xFFFF)
    if is_ex:
        # dlgVer, signature, helpID, exStyle, style, cDlgItems, x,y,cx,cy + menu/class/title
        cDlg = struct.unpack_from('<H', data, 16)[0]
        o = 26
    else:
        cDlg = struct.unpack_from('<H', data, 8)[0]
        o = 18
    # menu / windowClass / title (ex: 0x0000/0xFFFF 特殊值；class 可带额外字节)
    def read_sz_or_ord(o):
        if o + 2 > n: return o, ''
        v = struct.unpack_from('<H', data, o)[0]
        if v == 0x0000: return o+2, ''
        if v == 0xFFFF: return o+4, '#%d' % struct.unpack_from('<H', data, o+2)[0]
        e = o
        while e + 1 < n and data[e:e+2] != b'\x00\x00': e += 2
        return e+2, data[o:e].decode('utf-16-le', 'replace')
    o, _menu = read_sz_or_ord(o)
    o, _cls = read_sz_or_ord(o)
    o, title = read_sz_or_ord(o)
    if title: out.append(('DIALOG_CAPTION', title))
    o = _align4(o)
    for i in range(cDlg):
        if o + 8 > n: break
        if is_ex:
            if o + 24 > n: break
            exstyle, style = struct.unpack_from('<II', data, o)
            x, y, cx, cy = struct.unpack_from('<hhhh', data, o+8)
            cid = struct.unpack_from('<I', data, o+16)[0]
            o += 24
        else:
            style, exstyle = struct.unpack_from('<II', data, o)
            x, y, cx, cy = struct.unpack_from('<hhhh', data, o+8)
            cid = struct.unpack_from('<H', data, o+16)[0]
            o += 18
        o, _cls2 = read_sz_or_ord(o)
        o, text = read_sz_or_ord(o)
        # creation data
        if o + 2 <= n:
            cb = struct.unpack_from('<H', data, o)[0]
            o += 2 + cb
        o = _align4(o)
        if text:
            out.append(('IDC_%d' % cid, text))
    return out

def parse_menu(data):
    """MENU 资源：MENUITEMTEMPLATE 扁平结构，尽量抽取字符串"""
    out = []
    o = 0; n = len(data)
    if n < 4: return out
    _ver, _hsz = struct.unpack_from('<HH', data, 0)
    o = 4
    while o + 2 <= n:
        flags = struct.unpack_from('<H', data, o)[0]
        o += 2
        if flags & 0x10:  # POPUP
            e = o
            while e + 1 < n and data[e:e+2] != b'\x00\x00': e += 2
            name = data[o:e].decode('utf-16-le', 'replace')
            o = e + 2
            if name: out.append(('MENU_POPUP', name))
        else:
            mid = struct.unpack_from('<H', data, o)[0]; o += 2
            if flags & 0x08:  # GRAYED/LAST 等：0x80 是 MF_END
                pass
            if flags & 0x80 and not (flags & 0x10):
                # 无文本项
                pass
            e = o
            while e + 1 < n and data[e:e+2] != b'\x00\x00': e += 2
            txt = data[o:e].decode('utf-16-le', 'replace')
            o = e + 2
            if txt: out.append(('MENU_ITEM_%d' % mid, txt))
        if flags & 0x80:  # MF_END
            break
    return out

RESNAME = {4: 'MENU', 5: 'DIALOG', 6: 'STRING', 9: 'ACCELERATOR', 10: 'RCDATA', 16: 'VERSION', 24: 'MANIFEST', 3: 'ICON', 14: 'GROUP_ICON', 2: 'BITMAP', 1: 'CURSOR', 12: 'GROUP_CURSOR', 11: 'MESSAGETABLE'}

if __name__ == '__main__':
    path, out_dir, tag = sys.argv[1], sys.argv[2], sys.argv[3]
    sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
    from pe import PE
    os.makedirs(out_dir, exist_ok=True)
    b = read(path)
    pe = PE(path)
    A = ascii_strings(b)
    U = utf16_strings(b)
    with open(os.path.join(out_dir, tag + '.ascii.txt'), 'w', encoding='utf-8') as f:
        for off, s in A: f.write('0x%08X\t%s\n' % (off, s))
    with open(os.path.join(out_dir, tag + '.utf16.txt'), 'w', encoding='utf-8') as f:
        for off, s in U: f.write('0x%08X\t%s\n' % (off, s))
    stats = dict(file=path, size=len(b), ascii=len(A), utf16=len(U),
                 ascii_uniq=len(set(s for _, s in A)), utf16_uniq=len(set(s for _, s in U)))
    # 资源文本
    res_lines = []
    rows = parse_rsrc(pe, b)
    strs, dlgs, menus = [], [], []
    for (rt, rn, rl, roff, rsize) in rows:
        if roff is None: continue
        d = b[roff:roff+rsize]
        if rt == 6:
            for i, s in parse_stringtable(d):
                strs.append((i, rl, s))
        elif rt == 5:
            try:
                for k, t in parse_dialog(d):
                    dlgs.append((rn, rl, k, t))
            except Exception as e:
                pass
        elif rt == 4:
            try:
                for k, t in parse_menu(d):
                    menus.append((rn, rl, k, t))
            except Exception:
                pass
    with open(os.path.join(out_dir, tag + '.rsrc.txt'), 'w', encoding='utf-8') as f:
        f.write('# 资源目录原始条目 (%d)\n' % len(rows))
        for r in rows:
            f.write('%s\t%s\t%s\toff=0x%X\tsize=%d\n' % r)
        f.write('\n# STRINGTABLE (%d)\n' % len(strs))
        for i, l, s in strs:
            f.write('IDS_%d\tlang=%s\t%s\n' % (i, l, s.replace('\n', '\\n')))
        f.write('\n# DIALOG (%d 条文本)\n' % len(dlgs))
        for rn, l, k, t in dlgs:
            f.write('dlg=%s\t%s\t%s\n' % (rn, k, t))
        f.write('\n# MENU (%d)\n' % len(menus))
        for rn, l, k, t in menus:
            f.write('menu=%s\t%s\t%s\n' % (rn, k, t))
    stats.update(resource_items=len(rows), stringtable=len(strs), dialog_texts=len(dlgs), menu_texts=len(menus))
    json.dump(stats, open(os.path.join(out_dir, tag + '.strings.json'), 'w', encoding='utf-8'), ensure_ascii=False, indent=1)
    print(json.dumps(stats, ensure_ascii=False))
