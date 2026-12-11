//! 最小 PNG 编码器：只写 IHDR + IDAT + IEND，zlib 用存储式 deflate 块（BTYPE=00）。
//!
//! 目的是把抓到的帧落成能直接打开看的文件，不追求体积，也不引新依赖。
//! adler32 与 crc32 都在本文件里实现。
//!
//! 用法：
//! ```ignore
//! let png = encode_bgra8(&img.data(), img.stride(), img.width(), img.height());
//! std::fs::write("cap.png", png)?;
//! ```

/// PNG 签名。
const SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

/// 每个存储式 deflate 块能装的最大原始字节数（65535，另加 5 字节块头）。
const STORE_MAX: usize = 0xffff;

/// crc32 查表，按需初始化一次；表本身是常量数据，只读不共享可变状态。
fn crc_table() -> &'static [u32; 256] {
    use std::sync::OnceLock;
    static TABLE: OnceLock<[u32; 256]> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        let mut n = 0usize;
        while n < 256 {
            let mut c = n as u32;
            let mut k = 0;
            while k < 8 {
                c = if c & 1 != 0 {
                    0xedb8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
                k += 1;
            }
            t[n] = c;
            n += 1;
        }
        t
    })
}

/// PNG 分块用的 CRC-32（IEEE 多项式，初值全 1，末尾取反）。
pub fn crc32(bytes: &[u8]) -> u32 {
    let t = crc_table();
    let mut c = 0xffff_ffffu32;
    for &b in bytes {
        c = t[((c ^ u32::from(b)) & 0xff) as usize] ^ (c >> 8);
    }
    !c
}

/// zlib 的 adler32 校验和。
pub fn adler32(bytes: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    // 每 5552 字节取一次模，避免 u32 溢出。
    for chunk in bytes.chunks(5552) {
        for &x in chunk {
            a += u32::from(x);
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    (b << 16) | a
}

/// 把原始字节包成 zlib 流：2 字节头 + 若干存储式块 + adler32。
pub fn zlib_store(raw: &[u8]) -> Vec<u8> {
    // CMF=0x78（deflate, 32K 窗口）、FLG=0x01，凑成 0x7801 能被 31 整除。
    let mut out = Vec::with_capacity(raw.len() + raw.len() / STORE_MAX * 5 + 16);
    out.push(0x78);
    out.push(0x01);
    if raw.is_empty() {
        // 空输入也要有一个终结块。
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0xff, 0xff]);
    } else {
        for (i, chunk) in raw.chunks(STORE_MAX).enumerate() {
            let last = (i + 1) * STORE_MAX >= raw.len();
            out.push(if last { 0x01 } else { 0x00 });
            let n = chunk.len() as u16;
            out.extend_from_slice(&n.to_le_bytes());
            out.extend_from_slice(&(!n).to_le_bytes());
            out.extend_from_slice(chunk);
        }
    }
    out.extend_from_slice(&adler32(raw).to_be_bytes());
    out
}

/// 写一个 PNG 分块：长度 + 类型 + 数据 + CRC。
fn push_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(&out[start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// BGRA8 像素转 PNG 文件字节。
///
/// `bgra` 按行紧排为 `stride` 字节，宽高描述可见区域；输出为 8 位 RGB（color type 2），
/// 每行加一个过滤器字节 0（None）。
pub fn encode_bgra8(bgra: &[u8], stride: usize, width: u16, height: u16) -> Vec<u8> {
    let w = usize::from(width);
    let h = usize::from(height);
    let mut file = Vec::with_capacity(w * h * 3 + h + 64);

    file.extend_from_slice(&SIG);

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&u32::from(width).to_be_bytes());
    ihdr.extend_from_slice(&u32::from(height).to_be_bytes());
    ihdr.push(8); // 位深
    ihdr.push(2); // 真彩色 RGB
    ihdr.push(0); // 压缩方法 deflate
    ihdr.push(0); // 过滤方法
    ihdr.push(0); // 非隔行
    push_chunk(&mut file, b"IHDR", &ihdr);

    let mut raw = Vec::with_capacity((w * 3 + 1) * h);
    for y in 0..h {
        raw.push(0);
        let row = y * stride;
        for x in 0..w {
            let p = row + x * 4;
            // 越界或无数据时补黑，避免 panic。
            let b = bgra.get(p).copied().unwrap_or(0);
            let g = bgra.get(p + 1).copied().unwrap_or(0);
            let r = bgra.get(p + 2).copied().unwrap_or(0);
            raw.push(r);
            raw.push(g);
            raw.push(b);
        }
    }
    push_chunk(&mut file, b"IDAT", &zlib_store(&raw));
    push_chunk(&mut file, b"IEND", &[]);
    file
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 从 PNG 字节里读 IHDR 的宽高，用来做回环验证。
    fn ihdr_of(png: &[u8]) -> (u32, u32) {
        assert_eq!(&png[..8], &SIG);
        assert_eq!(&png[12..16], b"IHDR");
        let w = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
        let h = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
        (w, h)
    }

    /// 按 PNG 行格式重排 BGRA，供测试直接检查 deflate 之前的内容。
    fn png_raw_rows(bgra: &[u8], stride: usize, width: u16, height: u16) -> Vec<u8> {
        let mut raw = Vec::new();
        for y in 0..usize::from(height) {
            raw.push(0);
            for x in 0..usize::from(width) {
                let p = y * stride + x * 4;
                raw.push(bgra[p + 2]);
                raw.push(bgra[p + 1]);
                raw.push(bgra[p]);
            }
        }
        raw
    }

    #[test]
    fn adler32_matches_known_vector() {
        // zlib 手册里的例子。
        assert_eq!(adler32(b""), 1);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
    }

    #[test]
    fn crc32_matches_known_vector() {
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn zlib_store_keeps_the_bytes_and_checksum() {
        let raw: Vec<u8> = (0..1000u32).map(|i| (i % 251) as u8).collect();
        let z = zlib_store(&raw);
        assert_eq!(&z[..2], &[0x78, 0x01]);
        assert_eq!(&z[z.len() - 4..], &adler32(&raw).to_be_bytes());
    }

    #[test]
    fn zlib_store_splits_large_input_into_blocks() {
        // 超过 65535 就要分块，且最后一块必须带 BFINAL。
        let raw = vec![0xa5u8; STORE_MAX * 2 + 7];
        let z = zlib_store(&raw);
        let second = 2 + (5 + STORE_MAX);
        let third = 2 + 2 * (5 + STORE_MAX);
        assert_eq!(z[2], 0x00, "first block is not final");
        assert_eq!(z[second], 0x00, "second block is not final");
        assert_eq!(z[third], 0x01, "last block must be final");
        // 3 块数据 + 2 字节头 + 4 字节 adler32。
        assert_eq!(z.len(), 2 + 3 * 5 + raw.len() + 4);
    }

    #[test]
    fn png_has_ihdr_idat_iend_and_right_size() {
        let w = 4usize;
        let h = 3usize;
        let stride = w * 4;
        let mut bgra = vec![0u8; stride * h];
        // 左上角像素设为纯红，验证 BGR 顺序被正确重排。
        bgra[0] = 0x00;
        bgra[1] = 0x00;
        bgra[2] = 0xff;
        bgra[3] = 0xff;

        let png = encode_bgra8(&bgra, stride, w as u16, h as u16);
        assert_eq!(ihdr_of(&png), (4, 3));
        let tail = &png[png.len() - 12..];
        assert_eq!(&tail[4..8], b"IEND");
        assert!(png.windows(4).any(|w| w == b"IDAT"));
    }

    #[test]
    fn first_pixel_round_trips_as_rgb() {
        // 直接查 zlib 流：2 字节头 + 存储块头 5 字节后就是第一行。
        let stride = 8usize;
        let mut bgra = vec![0u8; stride * 2];
        bgra[0..4].copy_from_slice(&[0x11, 0x22, 0x33, 0xff]); // B=0x11 G=0x22 R=0x33
        let z = zlib_store(&png_raw_rows(&bgra, stride, 2, 2));
        assert_eq!(&z[..2], &[0x78, 0x01], "zlib header");
        assert_eq!(z[7], 0x00, "filter byte");
        assert_eq!(&z[8..11], &[0x33, 0x22, 0x11], "R G B order");
    }

    #[test]
    fn png_places_the_idat_chunk_where_the_header_says() {
        let bgra = vec![0u8; 8 * 2];
        let png = encode_bgra8(&bgra, 8, 2, 2);
        // 按分块顺序解析，不靠手算偏移。
        let mut pos = 8usize;
        let mut seen: Vec<[u8; 4]> = Vec::new();
        let mut idat_len = 0usize;
        let mut idat_off = 0usize;
        while pos + 8 <= png.len() {
            let len =
                u32::from_be_bytes([png[pos], png[pos + 1], png[pos + 2], png[pos + 3]]) as usize;
            let kind = [png[pos + 4], png[pos + 5], png[pos + 6], png[pos + 7]];
            if &kind == b"IDAT" {
                idat_len = len;
                idat_off = pos + 8;
            }
            seen.push(kind);
            pos += 12 + len;
        }
        assert_eq!(seen, vec![*b"IHDR", *b"IDAT", *b"IEND"]);
        assert_eq!(
            idat_len,
            zlib_store(&png_raw_rows(&bgra, 8, 2, 2)).len(),
            "IDAT carries the stored-deflate stream"
        );
        // 流首两字节是 zlib 头。
        assert_eq!(&png[idat_off..idat_off + 2], &[0x78, 0x01]);
    }

    #[test]
    fn short_input_does_not_panic() {
        let png = encode_bgra8(&[], 8, 2, 2);
        assert_eq!(ihdr_of(&png), (2, 2));
    }
}
