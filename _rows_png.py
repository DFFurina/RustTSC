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

print('rows with a distinct colour profile (sampled every 37 px):')
prev = None
for y in range(h):
    row = raw[y * stride + 1:(y + 1) * stride]
    prof = tuple(row[i:i + 3] for i in range(0, len(row), 37 * 3))
    if prof != prev:
        print('  y=%4d' % y, [list(p) for p in prof[:14]])
        prev = prof
