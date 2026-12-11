//! 像素格式转换。x86_64 上走 SSE2（见 `simd`），其它架构走同语义的标量循环。
//!
//! 约定：`u32` 像素小端落在内存里就是 B,G,R,A，softbuffer 要求最高 8 位为 0，
//! 所以所有写 `u32` 的地方都把 alpha 清成 0。

pub use crate::simd::masked_row_copy;

/// 4 字节源像素在内存里的排布，帧缓冲只认这个，不直接依赖 ironrdp 的类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SrcLayout {
    /// B,G,R,A：与帧缓冲同一序，可以整行按 u32 掩码搬。
    Bgra,
    /// R,G,B,A：要交换 R/B。
    Rgba,
    /// 大端排布（ARgb32/XRgb32/ABgr32/XBgr32），读进来先 `swap_bytes`。
    Marshalled,
}

impl SrcLayout {
    /// `(swap, marshalled)`，给 [`crate::frame::FrameBuf::blit_clamped`] 用。
    pub const fn flags(self) -> (bool, bool) {
        match self {
            Self::Bgra => (false, false),
            Self::Rgba => (true, false),
            Self::Marshalled => (false, true),
        }
    }
}

/// BGRA8888 字节流 → u32 帧缓冲。
pub fn load_bgra_u32(
    dst: &mut [u32],
    dstride: usize,
    src: &[u8],
    sstride: usize,
    w: usize,
    h: usize,
) {
    #[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
    if simd_ok() {
        crate::simd::load_bgra_u32(dst, dstride, src, sstride, w, h);
        return;
    }
    scalar::load_bgra_u32(dst, dstride, src, sstride, w, h);
}

/// u32 帧缓冲 → BGRA8888 字节流。
pub fn store_bgra_u32(
    dst: &mut [u8],
    dstride: usize,
    src: &[u32],
    sstride: usize,
    w: usize,
    h: usize,
) {
    #[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
    if simd_ok() {
        crate::simd::store_bgra_u32(dst, dstride, src, sstride, w, h);
        return;
    }
    scalar::store_bgra_u32(dst, dstride, src, sstride, w, h);
}

/// RGB565 → u32。
pub fn rgb565_to_u32(
    dst: &mut [u32],
    dstride: usize,
    src: &[u16],
    sstride: usize,
    w: usize,
    h: usize,
) {
    #[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
    if simd_ok() {
        crate::simd::rgb565_to_u32(dst, dstride, src, sstride, w, h);
        return;
    }
    scalar::rgb565_to_u32(dst, dstride, src, sstride, w, h);
}

/// u32 → RGB565。
pub fn u32_to_rgb565(
    dst: &mut [u16],
    dstride: usize,
    src: &[u32],
    sstride: usize,
    w: usize,
    h: usize,
) {
    scalar::u32_to_rgb565(dst, dstride, src, sstride, w, h);
}

/// 运行期能否用 SSE2；x86_64 恒为真，i686 才需要探测。
#[cfg(any(target_arch = "x86_64", target_arch = "x86"))]
#[inline]
pub(crate) fn simd_ok() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        true
    }
    #[cfg(target_arch = "x86")]
    {
        std::arch::is_x86_feature_detected!("sse2")
    }
}

/// 5 位/6 位分量扩展到 8 位。
#[inline]
pub(crate) const fn expand5(v: u32) -> u32 {
    (v << 3) | (v >> 2)
}

/// 同上，6 位。
#[inline]
pub(crate) const fn expand6(v: u32) -> u32 {
    (v << 2) | (v >> 4)
}

/// 标量实现，同时作为 SSE2 的对照基准。
pub mod scalar {
    use super::{expand5, expand6};

    /// 行数上限，防止 stride 与缓冲长度不匹配时越界。
    fn rows(dst_len: usize, dstride: usize, src_len: usize, sstride: usize, h: usize) -> usize {
        if dstride == 0 || sstride == 0 {
            return 0;
        }
        h.min(dst_len / dstride).min(src_len / sstride)
    }

    /// BGRA8888 字节 → u32。
    pub fn load_bgra_u32(
        dst: &mut [u32],
        dstride: usize,
        src: &[u8],
        sstride: usize,
        w: usize,
        h: usize,
    ) {
        let n = rows(dst.len(), dstride, src.len(), sstride, h);
        for y in 0..n {
            let srow = &src[y * sstride..y * sstride + w * 4];
            let drow = &mut dst[y * dstride..y * dstride + w];
            for (d, s) in drow.iter_mut().zip(srow.chunks_exact(4)) {
                let v = u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
                *d = v & 0x00ff_ffff;
            }
        }
    }

    /// u32 → BGRA8888 字节。
    pub fn store_bgra_u32(
        dst: &mut [u8],
        dstride: usize,
        src: &[u32],
        sstride: usize,
        w: usize,
        h: usize,
    ) {
        let n = rows(dst.len(), dstride, src.len(), sstride, h);
        for y in 0..n {
            let srow = &src[y * sstride..y * sstride + w];
            let drow = &mut dst[y * dstride..y * dstride + w * 4];
            for (d, s) in drow.chunks_exact_mut(4).zip(srow.iter()) {
                d.copy_from_slice(&(s & 0x00ff_ffff).to_le_bytes());
            }
        }
    }

    /// RGB565 → u32。
    pub fn rgb565_to_u32(
        dst: &mut [u32],
        dstride: usize,
        src: &[u16],
        sstride: usize,
        w: usize,
        h: usize,
    ) {
        let n = rows(dst.len(), dstride, src.len(), sstride, h);
        for y in 0..n {
            let srow = &src[y * sstride..y * sstride + w];
            let drow = &mut dst[y * dstride..y * dstride + w];
            for (d, s) in drow.iter_mut().zip(srow.iter()) {
                let v = *s as u32;
                *d = (expand5(v >> 11) << 16) | (expand6((v >> 5) & 0x3f) << 8) | expand5(v & 0x1f);
            }
        }
    }

    /// u32 → RGB565。
    pub fn u32_to_rgb565(
        dst: &mut [u16],
        dstride: usize,
        src: &[u32],
        sstride: usize,
        w: usize,
        h: usize,
    ) {
        let n = rows(dst.len(), dstride, src.len(), sstride, h);
        for y in 0..n {
            let srow = &src[y * sstride..y * sstride + w];
            let drow = &mut dst[y * dstride..y * dstride + w];
            for (d, s) in drow.iter_mut().zip(srow.iter()) {
                let v = *s;
                *d =
                    (((v >> 19) & 0x1f) << 11 | ((v >> 10) & 0x3f) << 5 | ((v >> 3) & 0x1f)) as u16;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_bgra(w: usize, h: usize) -> Vec<u8> {
        let mut v = vec![0u8; w * h * 4];
        for (i, p) in v.chunks_exact_mut(4).enumerate() {
            p[0] = (i % 251) as u8;
            p[1] = ((i * 7) % 253) as u8;
            p[2] = ((i * 13) % 255) as u8;
            p[3] = 0xff;
        }
        v
    }

    #[test]
    fn bgra_load_store_roundtrip() {
        let (w, h) = (37usize, 9usize);
        let src = sample_bgra(w, h);
        let mut mid = vec![0u32; w * h];
        load_bgra_u32(&mut mid, w, &src, w * 4, w, h);

        assert!(
            mid.iter().all(|p| p >> 24 == 0),
            "alpha channel must stay zero"
        );
        let mut back = vec![0u8; w * h * 4];
        store_bgra_u32(&mut back, w * 4, &mid, w, w, h);
        for i in 0..w * h {
            assert_eq!(&back[i * 4..i * 4 + 3], &src[i * 4..i * 4 + 3], "pixel {i}");
            assert_eq!(back[i * 4 + 3], 0, "alpha at {i}");
        }
    }

    #[test]
    fn rgb565_matches_reference() {
        let (w, h) = (16usize, 4usize);
        let mut src = vec![0u16; w * h];
        for (i, s) in src.iter_mut().enumerate() {
            *s = ((i * 4093) % 65536) as u16;
        }
        let mut fast = vec![0u32; w * h];
        let mut slow = vec![0u32; w * h];
        rgb565_to_u32(&mut fast, w, &src, w, w, h);
        scalar::rgb565_to_u32(&mut slow, w, &src, w, w, h);
        assert_eq!(fast, slow);
        let mut back = vec![0u16; w * h];
        u32_to_rgb565(&mut back, w, &fast, w, w, h);
        assert_eq!(back, src);
    }
}
