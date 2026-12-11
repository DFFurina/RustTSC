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


def px(x, y):
    o = y * stride + 1 + x * 3
    return list(raw[o:o + 3])


print('rows 0..9, x=0/960/1919:')
for y in range(10):
    print('  y=%3d' % y, [px(x, y) for x in (0, 960, 1919)])

print('col x=0, y=0/200/400/600/800/1079:')
for y in (0, 200, 400, 600, 800, 1079):
    print('  y=%4d' % y, px(0, y))
