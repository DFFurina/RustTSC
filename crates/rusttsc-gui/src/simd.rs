//! x86/x86_64 的 SSE2 像素内核；其它架构（含 aarch64）走 `pixfmt::scalar`。
//!
//! 本文件是本 crate 允许 `unsafe` 的地方之一：`std::arch` 内在函数本身是 unsafe，
//! 而像素转换在热路径上，必须用它。

#![cfg_attr(any(target_arch = "x86", target_arch = "x86_64"), allow(unsafe_code))]

// aarch64 等非 x86 目标：整份 SSE2 实现不参与编译，改为转发到可移植实现。
// 少了这个分支，macOS arm64 会以「cannot find module or crate `arch`」失败。
#[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
pub use crate::pixfmt::scalar::{
    load_bgra_u32, rgb565_to_u32, store_bgra_u32, u32_to_rgb565,
};

/// 逐行搬运并清掉 alpha 字节。
///
/// 不能直接 `copy_from_slice`：本函数的契约是「搬过去并清 alpha」，
/// 直接拷贝会把源里的 alpha 一起带过去（aarch64 上就是这么漏的）。
#[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
pub fn masked_row_copy(dst: &mut [u32], src: &[u32], n: usize) {
    const MASK: u32 = 0x00ff_ffff;
    let n = n.min(dst.len()).min(src.len());
    for (d, s) in dst[..n].iter_mut().zip(&src[..n]) {
        *d = *s & MASK;
    }
}

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub mod sse2 {
    #[cfg(target_arch = "x86")]
    use core::arch::x86 as arch;
    #[cfg(target_arch = "x86_64")]
    use core::arch::x86_64 as arch;

    /// 一次处理的像素数（128 位）。
    const L4: usize = 4;

    /// 每行能安全处理的行数，避免 stride 与缓冲长度不匹配时越界。
    fn rows(dst_len: usize, dstride: usize, src_len: usize, sstride: usize, h: usize) -> usize {
        if dstride == 0 || sstride == 0 {
            return 0;
        }
        h.min(dst_len / dstride).min(src_len / sstride)
    }

    /// 清 alpha 的 32 位掩码。
    const MASK: i32 = 0x00ff_ffff;

/// BGRA8888 字节行 → u32 行，SSE2 版。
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
        let mut x = 0usize;
        // SAFETY: 循环保证 [x, x+4) 落在两行之内，读 16 字节、写 16 字节。
        unsafe {
            let mut sp = srow.as_ptr();
            let mut dp = drow.as_mut_ptr();
            let mask = arch::_mm_set1_epi32(MASK);
            while x + L4 <= w {
                let v = arch::_mm_loadu_si128(sp as *const arch::__m128i);
                arch::_mm_storeu_si128(dp as *mut arch::__m128i, arch::_mm_and_si128(v, mask));
                sp = sp.add(16);
                dp = dp.add(L4);
                x += L4;
            }
            while x < w {
                let v = u32::from_le_bytes([*sp, *sp.add(1), *sp.add(2), *sp.add(3)]);
                *dp = v & 0x00ff_ffff;
                sp = sp.add(4);
                dp = dp.add(1);
                x += 1;
            }
        }
    }
}

/// u32 行 → BGRA8888 字节行，SSE2 版。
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
        let mut x = 0usize;
        // SAFETY: 同 load_bgra_u32，读写都不超过行尾。
        unsafe {
            let mut sp = srow.as_ptr();
            let mut dp = drow.as_mut_ptr();
            let mask = arch::_mm_set1_epi32(MASK);
            while x + L4 <= w {
                let v = arch::_mm_loadu_si128(sp as *const arch::__m128i);
                arch::_mm_storeu_si128(dp as *mut arch::__m128i, arch::_mm_and_si128(v, mask));
                sp = sp.add(L4);
                dp = dp.add(16);
                x += L4;
            }
            while x < w {
                let v = *sp & 0x00ff_ffff;
                let b = v.to_le_bytes();
                core::ptr::copy_nonoverlapping(b.as_ptr(), dp, 4);
                sp = sp.add(1);
                dp = dp.add(4);
                x += 1;
            }
        }
    }
}

/// RGB565 行 → u32 行，SSE2 版。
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
        let mut x = 0usize;
        // SAFETY: 8 个 u16 一读、8 个 u32 一写，循环条件保证不越界。
        unsafe {
            let mut sp = srow.as_ptr();
            let mut dp = drow.as_mut_ptr();
            let zero = arch::_mm_setzero_si128();
            while x + 8 <= w {
                let v16 = arch::_mm_loadu_si128(sp as *const arch::__m128i);
                let lo = unpack565(arch::_mm_unpacklo_epi16(v16, zero));
                let hi = unpack565(arch::_mm_unpackhi_epi16(v16, zero));
                arch::_mm_storeu_si128(dp as *mut arch::__m128i, lo);
                arch::_mm_storeu_si128(dp.add(L4) as *mut arch::__m128i, hi);
                sp = sp.add(8);
                dp = dp.add(8);
                x += 8;
            }
            while x < w {
                let v = *sp as u32;
                *dp = (crate::pixfmt::expand5(v >> 11) << 16)
                    | (crate::pixfmt::expand6((v >> 5) & 0x3f) << 8)
                    | crate::pixfmt::expand5(v & 0x1f);
                sp = sp.add(1);
                dp = dp.add(1);
                x += 1;
            }
        }
    }
}

/// 4 个 565 值（已展成 u32）→ 4 个 0x00RRGGBB。
#[inline]
    fn unpack565(v: arch::__m128i) -> arch::__m128i {
    // SAFETY: 全是寄存器运算，无内存访问。
    unsafe {
        let m5 = arch::_mm_set1_epi32(0x1f);
        let m6 = arch::_mm_set1_epi32(0x3f);
        let r = arch::_mm_and_si128(arch::_mm_srli_epi32(v, 11), m5);
        let g = arch::_mm_and_si128(arch::_mm_srli_epi32(v, 5), m6);
        let b = arch::_mm_and_si128(v, m5);
        let r8 = arch::_mm_or_si128(arch::_mm_slli_epi32(r, 3), arch::_mm_srli_epi32(r, 2));
        let g8 = arch::_mm_or_si128(arch::_mm_slli_epi32(g, 2), arch::_mm_srli_epi32(g, 4));
        let b8 = arch::_mm_or_si128(arch::_mm_slli_epi32(b, 3), arch::_mm_srli_epi32(b, 2));
        arch::_mm_or_si128(
            arch::_mm_or_si128(arch::_mm_slli_epi32(r8, 16), arch::_mm_slli_epi32(g8, 8)),
            b8,
        )
    }
}

/// 行拷贝并清零 alpha，SSE2 版。
pub fn masked_row_copy(dst: &mut [u32], src: &[u32], n: usize) {
    let n = n.min(dst.len()).min(src.len());
    let mut i = 0usize;
    // SAFETY: i + 4 <= n 保证 16 字节读写在两侧切片内。
    unsafe {
        let mut dp = dst.as_mut_ptr();
        let mut sp = src.as_ptr();
        let mask = arch::_mm_set1_epi32(MASK);
        while i + L4 <= n {
            let v = arch::_mm_loadu_si128(sp as *const arch::__m128i);
            arch::_mm_storeu_si128(dp as *mut arch::__m128i, arch::_mm_and_si128(v, mask));
            dp = dp.add(L4);
            sp = sp.add(L4);
            i += L4;
        }
    }
    for k in i..n {
        dst[k] = src[k] & 0x00ff_ffff;
    }
}

} // mod sse2

#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub use sse2::{load_bgra_u32, masked_row_copy, rgb565_to_u32, store_bgra_u32};

#[cfg(all(test, any(target_arch = "x86", target_arch = "x86_64")))]
mod tests {
    use super::*;
    use crate::pixfmt::scalar;

    #[test]
    fn masked_copy_matches_scalar() {
        let src: Vec<u32> = (0..101u32)
            .map(|i| 0xff00_0000 | i.wrapping_mul(2_654_435_761))
            .collect();
        let mut a = vec![7u32; 101];
        let mut b = vec![7u32; 101];
        masked_row_copy(&mut a, &src, 101);
        for i in 0..101 {
            b[i] = src[i] & 0x00ff_ffff;
        }
        assert_eq!(a, b);
    }

    #[test]
    fn load_and_store_match_scalar() {
        let (w, h) = (23usize, 3usize);
        let mut src = vec![0u8; w * h * 4];
        for (i, p) in src.chunks_exact_mut(4).enumerate() {
            p[0] = (i % 251) as u8;
            p[1] = ((i * 7) % 253) as u8;
            p[2] = ((i * 13) % 255) as u8;
            p[3] = 0xff;
        }
        let mut fast = vec![0u32; w * h];
        let mut slow = vec![0u32; w * h];
        load_bgra_u32(&mut fast, w, &src, w * 4, w, h);
        scalar::load_bgra_u32(&mut slow, w, &src, w * 4, w, h);
        assert_eq!(fast, slow);

        let mut fb = vec![0u8; w * h * 4];
        let mut sb = vec![0u8; w * h * 4];
        store_bgra_u32(&mut fb, w * 4, &fast, w, w, h);
        scalar::store_bgra_u32(&mut sb, w * 4, &fast, w, w, h);
        assert_eq!(fb, sb);
    }

    #[test]
    fn rgb565_matches_scalar() {
        let (w, h) = (23usize, 3usize);
        let mut src = vec![0u16; w * h];
        for (i, s) in src.iter_mut().enumerate() {
            *s = (i as u16).wrapping_mul(2731);
        }
        let mut fast = vec![0u32; w * h];
        let mut slow = vec![0u32; w * h];
        rgb565_to_u32(&mut fast, w, &src, w, w, h);
        scalar::rgb565_to_u32(&mut slow, w, &src, w, w, h);
        assert_eq!(fast, slow);
    }
}
