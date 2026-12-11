//! interleaved RLE 解压（MS-RDPBCGR 2.2.9.2 / 3.1.9）。
//!
//! 本体在 [`crate::bitmap`] 里：那里把「解压 + 色深转换 + 贴帧」做成一条路径，
//! 避免中间缓冲。本模块只导出压缩指令集常量与裸解压入口，供协议层与测试复用。

pub use crate::bitmap::{
    decode_bitmap, decode_raw, decode_rle, BitDepth, BitmapJob, BitmapScratch, BITMAP_COMPRESSION,
    NO_BITMAP_COMPRESSION_HDR,
};

/// 压缩指令代号（MS-RDPBCGR 3.1.9 的 compression order）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrderCode {
    /// 背景 run。
    RegularBgRun,
    /// 前景 run，前景色沿用上一次设置的 fg。
    RegularFgRun,
    /// 前景/背景位图。
    RegularFgBgImage,
    /// 纯色 run。
    RegularColorRun,
    /// 原样像素 run。
    RegularColorImage,
    /// 设置前景色的前景 run。
    LiteSetFgFgRun,
    /// 设置前景色的前景/背景位图。
    LiteSetFgFgBgImage,
    /// 抖动 run，两个颜色交替。
    LiteDitheredRun,
    /// 特殊前景/背景位图 1，掩码 0x03 循环。
    SpecialFgBg1,
    /// 特殊前景/背景位图 2，掩码 0x05 循环。
    SpecialFgBg2,
    /// 单像素白。
    SpecialWhite,
    /// 单像素黑。
    SpecialBlack,
    /// 未识别。
    Unknown(u8),
}

/// 从 order header 提取指令代号，语义与解压器一致。
pub fn order_code(h: u8) -> OrderCode {
    let c = if h & 0xC0 != 0xC0 {
        h >> 5
    } else if h & 0xF0 == 0xF0 {
        h
    } else {
        h >> 4
    };
    match c {
        0x00 => OrderCode::RegularBgRun,
        0x01 => OrderCode::RegularFgRun,
        0x02 => OrderCode::RegularFgBgImage,
        0x03 => OrderCode::RegularColorRun,
        0x04 => OrderCode::RegularColorImage,
        0x0C => OrderCode::LiteSetFgFgRun,
        0x0D => OrderCode::LiteSetFgFgBgImage,
        0x0E => OrderCode::LiteDitheredRun,
        0xF0 => OrderCode::RegularBgRun,
        0xF1 => OrderCode::RegularFgRun,
        0xF2 => OrderCode::RegularFgBgImage,
        0xF3 => OrderCode::RegularColorRun,
        0xF4 => OrderCode::RegularColorImage,
        0xF6 => OrderCode::RegularFgRun,
        0xF7 => OrderCode::RegularFgBgImage,
        0xF8 => OrderCode::LiteDitheredRun,
        0xF9 => OrderCode::SpecialFgBg1,
        0xFA => OrderCode::SpecialFgBg2,
        0xFD => OrderCode::SpecialWhite,
        0xFE => OrderCode::SpecialBlack,
        other => OrderCode::Unknown(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regular_codes_are_three_bits_shifted() {
        assert_eq!(order_code(0x00), OrderCode::RegularBgRun);
        assert_eq!(order_code(0x22), OrderCode::RegularFgRun);
        assert_eq!(order_code(0x43), OrderCode::RegularFgBgImage);
        assert_eq!(order_code(0x64), OrderCode::RegularColorRun);
        assert_eq!(order_code(0x85), OrderCode::RegularColorImage);
    }

    #[test]
    fn lite_codes_are_four_bits_shifted() {
        assert_eq!(order_code(0xC1), OrderCode::LiteSetFgFgRun);
        assert_eq!(order_code(0xD2), OrderCode::LiteSetFgFgBgImage);
        assert_eq!(order_code(0xE3), OrderCode::LiteDitheredRun);
    }

    #[test]
    fn mega_and_special_codes_are_verbatim() {
        assert_eq!(order_code(0xF0), OrderCode::RegularBgRun);
        assert_eq!(order_code(0xF8), OrderCode::LiteDitheredRun);
        assert_eq!(order_code(0xF9), OrderCode::SpecialFgBg1);
        assert_eq!(order_code(0xFA), OrderCode::SpecialFgBg2);
        assert_eq!(order_code(0xFD), OrderCode::SpecialWhite);
        assert_eq!(order_code(0xFE), OrderCode::SpecialBlack);
    }

    #[test]
    fn unknown_code_is_reported() {
        assert_eq!(order_code(0xB0), OrderCode::Unknown(0x05));
        assert_eq!(order_code(0xB7), OrderCode::Unknown(0x05));
    }
}
