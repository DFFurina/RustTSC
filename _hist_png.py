import struct, zlib

b = open(r'D:\RustTSC\_cap.png', 'rb').read()
pos = 8
idat = b''
while pos + 8 <= len(b):
    ln = struct.unpack('>I', b[pos:pos + 4])[0]
    kind = b[pos + 4:pos + 8]
    if kind == b'IHDR':
        w, h = struct.unpack('>II', b[pos + 8:pos + 16])
    if kind == b'IDAT':
        idat += b[pos + 8:pos + 8 + ln]
    pos += 12 + ln

raw = zlib.decompress(idat)
stride = w * 3 + 1
hist = {}
for y in range(h):
    row = raw[y * stride + 1:(y + 1) * stride]
    for i in range(0, len(row), 3):
        key = row[i:i + 3]
        hist[key] = hist.get(key, 0) + 1

top = sorted(hist.items(), key=lambda kv: -kv[1])[:8]
print('distinct_colors', len(hist))
for c, n in top:
    print('  rgb', list(c), 'pixels', n, 'pct', round(n * 100.0 / (w * h), 2))

def px(x, y):
    o = y * stride + 1 + x * 3
    return list(raw[o:o + 3])

print('grid samples:')
for y in (0, h // 4, h // 2, 3 * h // 4, h - 1):
    print('  y=%4d' % y, [px(x, y) for x in (0, w // 4, w // 2, 3 * w // 4, w - 1)])
