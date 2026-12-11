import struct, zlib

p = r'D:\RustTSC\_cap.png'
b = open(p, 'rb').read()
print('size_bytes', len(b))
print('sig_ok', b[:8] == b'\x89PNG\r\n\x1a\n')

pos = 8
chunks = []
w = h = bd = ct = None
idat = b''
while pos + 8 <= len(b):
    ln = struct.unpack('>I', b[pos:pos + 4])[0]
    kind = b[pos + 4:pos + 8]
    data = b[pos + 8:pos + 8 + ln]
    crc = struct.unpack('>I', b[pos + 8 + ln:pos + 12 + ln])[0]
    ok = (zlib.crc32(kind + data) & 0xffffffff) == crc
    chunks.append((kind.decode(), ln, ok))
    if kind == b'IHDR':
        w, h, bd, ct = struct.unpack('>IIBB', data[:10])
    if kind == b'IDAT':
        idat += data
    pos += 12 + ln

print('chunks', chunks)
print('width', w, 'height', h, 'bitdepth', bd, 'colortype', ct)

raw = zlib.decompress(idat)
print('zlib_decompress_ok', True, 'raw_len', len(raw), 'expected', (w * 3 + 1) * h)
print('raw_all_zero', all(x == 0 for x in raw))
samp = list(range(0, len(raw), 997))
print('sampled_nonzero_bytes', sum(1 for i in samp if raw[i] != 0), 'of', len(samp))
print('first_row_first_pixels_RGB', list(raw[1:13]))
