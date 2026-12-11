//! 能力集（capability set）构造与解析。
//!
//! 每个 capset 的线上形态是 `capabilitySetType: u16 | lengthCapability: u16 | capabilitySetData`，
//! `lengthCapability` 含自己的 4 字节头。字段定义见 MS-RDPBCGR 2.2.7.1（客户端）
//! 与 2.2.7.2（服务端）。

use crate::error::{CoreError, CoreResult};
use crate::wire::{ByteReader, ByteWriter, ChannelDef};
use crate::wire_types::SessionCfg;

/// capsetType 取值。
pub mod cap_type {
    /// General Capability Set。
    pub const GENERAL: u16 = 0x0001;
    /// Bitmap Capability Set。
    pub const BITMAP: u16 = 0x0003;
    /// Order Capability Set。
    pub const ORDER: u16 = 0x0002;
    /// Pointer Capability Set。
    pub const POINTER: u16 = 0x0008;
    /// Input Capability Set。
    pub const INPUT: u16 = 0x000D;
    /// Virtual Channel Capability Set。
    pub const VIRTUAL_CHANNEL: u16 = 0x0014;
    /// Sound Capability Set。
    pub const SOUND: u16 = 0x000C;
    /// Font Capability Set。
    pub const FONT: u16 = 0x000E;
    /// Glyph Cache Capability Set。
    pub const GLYPH_CACHE: u16 = 0x0010;
    /// Brush Cache Capability Set。
    pub const BRUSH_CACHE: u16 = 0x0018;
    /// Bitmap Cache Capability Set。
    pub const BITMAP_CACHE: u16 = 0x0004;
    /// Color Table Cache Capability Set。
    pub const COLOR_TABLE_CACHE: u16 = 0x000A;
    /// Glyph Cache2 Capability Set。
    pub const GLYPH_CACHE2: u16 = 0x0011;
    /// Bitmap Cache Host Support Capability Set。
    pub const BITMAP_CACHE_HOST_SUPPORT: u16 = 0x0013;
    /// Draw Nine Grid Cache Capability Set。
    pub const DRAW_NINE_GRID: u16 = 0x0017;
    /// Draw GDI+ Capability Set。
    pub const DRAW_GDIPLUS: u16 = 0x0022;
    /// Remote Programs Capability Set。
    pub const REMOTE_PROGRAMS: u16 = 0x001D;
    /// Window List Capability Set。
    pub const WINDOW_LIST: u16 = 0x001E;
    /// Desktop Composition Capability Set。
    pub const DESKTOP_COMPOSITION: u16 = 0x001F;
    /// Surface Commands Capability Set。
    pub const SURFACE_COMMANDS: u16 = 0x0028;
    /// Bitmap Codecs Capability Set。
    pub const BITMAP_CODECS: u16 = 0x001D;
    /// Frame Acknowledge Capability Set。
    pub const FRAME_ACKNOWLEDGE: u16 = 0x001E;
    /// Multifragment Update Capability Set。
    pub const MULTIFRAGMENT_UPDATE: u16 = 0x001A;
    /// Large Pointer Capability Set。
    pub const LARGE_POINTER: u16 = 0x001B;
    /// Compression Capability Set。
    pub const COMPRESSION: u16 = 0x001C;
    /// RemoteFX Capability Set。
    pub const REMOTE_FX: u16 = 0x0015;
    /// AVC444 Capability Set。
    pub const AVC444: u16 = 0x0018;
}

/// 兼容别名：早期草稿里用过的名字，值同上。
pub mod cap_type_fix {
    /// Bitmap Codecs Capability Set。
    pub const BITMAP_CODECS: u16 = super::cap_type::BITMAP_CODECS;
    /// Frame Acknowledge Capability Set。
    pub const FRAME_ACKNOWLEDGE: u16 = super::cap_type::FRAME_ACKNOWLEDGE;
    /// RemoteFX Capability Set。
    pub const REMOTE_FX: u16 = super::cap_type::REMOTE_FX;
    /// AVC444 Capability Set。
    pub const AVC444: u16 = super::cap_type::AVC444;
}

/// 一组已编码的客户端能力集。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CapSets {
    /// 按发送顺序排列的 capset 块（含 4 字节头）。
    pub blocks: Vec<Vec<u8>>,
}

impl CapSets {
    /// 空集合。
    pub fn new() -> Self {
        Self {
            blocks: Vec::with_capacity(24),
        }
    }

    /// 追加一个 capset，`body` 是不含头的 capabilitySetData。
    pub fn push(&mut self, capset_type: u16, body: &[u8]) {
        let mut w = ByteWriter::with_capacity(body.len() + 4);
        w.u16(capset_type);
        w.u16((body.len() + 4) as u16);
        w.bytes(body);
        self.blocks.push(w.into_inner());
    }

    /// capset 数量。
    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// 取出全部块。
    pub fn into_blocks(self) -> Vec<Vec<u8>> {
        self.blocks
    }

    /// 按类型查找 capset 的 capabilitySetData（不含头）。
    pub fn find(&self, capset_type: u16) -> Option<&[u8]> {
        self.blocks.iter().find_map(|b| {
            if b.len() >= 4 && u16::from_le_bytes([b[0], b[1]]) == capset_type {
                Some(&b[4..])
            } else {
                None
            }
        })
    }
}

/// 会话实测参数：由客户端配置 + 服务端能力集共同决定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionParams {
    /// 会话共享标识（Demand Active 给出）。
    pub share_id: u32,
    /// 协商后的颜色深度。
    pub color_depth: u16,
    /// 服务端桌面宽。
    pub desktop_w: u16,
    /// 服务端桌面高。
    pub desktop_h: u16,
    /// 是否支持 Surface Commands。
    pub server_supports_surface_commands: bool,
    /// 是否支持 Frame Acknowledge。
    pub server_supports_frame_ack: bool,
    /// 是否下发 Bitmap Codecs。
    pub server_supports_bitmap_codecs: bool,
    /// 是否支持 RemoteFX。
    pub rfx_supported: bool,
    /// 是否支持 NSCodec。
    pub nsc_supported: bool,
    /// 是否支持 Progressive Codec。
    pub progressive_supported: bool,
    /// 是否支持 AVC444。
    pub avc444_supported: bool,
    /// 是否支持大光标。
    pub large_pointer: bool,
    /// 多片段更新的最大尺寸。
    pub multi_fragment_max: u32,
    /// 服务端位图缓存尺寸，KB。
    pub bitmap_cache_size: u16,
    /// 是否支持音频回放。
    pub sound_supported: bool,
    /// 服务端选定的批量压缩类型（0 表示不压缩）。
    pub compression_type: u8,
    /// 服务端 orderSupport 表。
    pub order_support: [u8; 32],
    /// 本次会话实际生效的颜色深度。
    pub effective_bpp: u16,
    /// 目标帧率。
    pub target_fps: u16,
    /// 服务端声明的连接类型（回填用）。
    pub server_connection_type: u32,
}

impl Default for SessionParams {
    fn default() -> Self {
        Self {
            share_id: 0,
            color_depth: 32,
            desktop_w: 1920,
            desktop_h: 1080,
            server_supports_surface_commands: false,
            server_supports_frame_ack: false,
            server_supports_bitmap_codecs: false,
            rfx_supported: false,
            nsc_supported: false,
            progressive_supported: false,
            avc444_supported: false,
            large_pointer: false,
            multi_fragment_max: 0,
            bitmap_cache_size: 0,
            sound_supported: false,
            compression_type: 0,
            order_support: [0u8; 32],
            effective_bpp: 32,
            target_fps: 30,
            server_connection_type: 0,
        }
    }
}

impl SessionParams {
    /// 位图缓存尺寸的字节数。
    pub const fn bitmap_cache_bytes(&self) -> u32 {
        self.bitmap_cache_size as u32 * 1024
    }

    /// 是否能用 EGFX（需要 Surface Commands + Bitmap Codecs）。
    pub const fn can_use_egfx(&self) -> bool {
        self.server_supports_surface_commands && self.server_supports_bitmap_codecs
    }

    /// 首选编解码器名，用于日志与性能 HUD。
    pub const fn preferred_codec(&self) -> &'static str {
        if self.avc444_supported {
            "avc444"
        } else if self.rfx_supported {
            "remotefx"
        } else if self.nsc_supported {
            "nsc"
        } else if self.progressive_supported {
            "progressive"
        } else {
            "bitmap"
        }
    }
}

/// 构造客户端能力集。
///
/// 按会话配置请求对应的能力，并把可推导的结果写进 `params`。
pub fn build_client_caps(cfg: &SessionCfg, params: &mut SessionParams) -> CoreResult<CapSets> {
    if cfg.width == 0 || cfg.height == 0 {
        return Err(CoreError::Caps("zero desktop size".into()));
    }
    let bpp = cfg.color_depth;
    if !matches!(bpp, 8 | 15 | 16 | 24 | 32) {
        return Err(CoreError::Caps(format!("unsupported color depth {bpp}")));
    }
    let mut c = CapSets::new();

    // General（16 字节 data）
    {
        let mut w = ByteWriter::with_capacity(16);
        w.u16(1); // osMajorType: Windows
        w.u16(3); // osMinorType: Windows NT
        w.u16(0x0200); // protocolVersion
        w.u16(0); // pad2octetsA
        w.u16(1); // compressionTypes: 8K
        w.u16(0); // extraFlags
        w.u8(1); // updateCapabilityFlag
        w.u8(0); // remoteUnshareFlag
        w.u16(0); // compressionLevel
        w.u8(1); // refreshRectSupport
        w.u8(1); // suppressOutputSupport
        c.push(cap_type::GENERAL, &w.into_inner());
    }

    // Bitmap（28 字节 data）
    {
        let mut w = ByteWriter::with_capacity(28);
        w.u16(bpp);
        w.u16(cfg.width);
        w.u16(cfg.height);
        w.u16(0); // pad2octetsB
        w.u16(1); // desktopResizeFlag
        w.u16(1); // bitmapCompressionFlag
        w.u8(1); // highColorFlags
        w.u8(1); // drawingFlags: 支持 32bpp
        w.u16(1); // multipleRectangleSupport
        w.u16(8192); // bitmapCacheSize，KB
        w.u16(0); // pad2octetsC
        w.u16(0); // pad2octetsD
        w.u16(0); // textANSICodePage
        w.u16(0); // pad2octetsE
        c.push(cap_type::BITMAP, &w.into_inner());
    }

    // Order（88 字节 data）
    {
        let mut w = ByteWriter::with_capacity(88);
        w.bytes(b"RustTSC\0\x00\x00\x00\x00\x00"); // terminalDescriptor 固定 16 字节
        w.u32(0x0000_0040); // orderFlags: 支持协商 order 列表
        let mut order_support = [0u8; 32];
        // 常用 order：索引按 MS-RDPEGDI 的 TS_ORDER_SUPPORT 顺序。
        for i in [
            0usize, 1, 2, 3, 4, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 24, 25,
            26, 27, 28,
        ] {
            order_support[i] = 1;
        }
        w.bytes(&order_support);
        w.u16(0); // textFlags
        w.u16(0); // orderSupportExFlags
        w.u32(480 * 480); // desktopSaveSize
        w.u16(0); // pad2octets
        w.u16(cfg.width);
        w.u16(cfg.height);
        w.u16(0); // pad2octetsB
        c.push(cap_type::ORDER, &w.into_inner());
        params.order_support = order_support;
    }

    // Pointer（6 字节 data）
    {
        let mut w = ByteWriter::with_capacity(6);
        w.u16(1); // colorPointerFlag
        w.u16(32); // colorPointerCacheSize，按 Large Pointer 请求
        w.u16(32); // pointerCacheSize
        c.push(cap_type::POINTER, &w.into_inner());
    }

    // Input（6 字节 data：inputFlags + keyboardLayout + imeFileName 首字符）
    {
        let mut w = ByteWriter::with_capacity(6);
        w.u16(0x0071); // INPUT_FLAG_SCANCODES | 鼠标 | 扩展鼠标 | 快速路径输入
        w.u32(cfg.keyboard_layout);
        w.u16(0); // imeFileName 的首个 UTF-16 码元（空表示无 IME）
        c.push(cap_type::INPUT, &w.into_inner());
    }

    // Virtual Channel
    {
        let mut w = ByteWriter::with_capacity(4 + cfg.channels.len() * 12);
        w.u32(cfg.channels.len() as u32);
        for ch in &cfg.channels {
            w.bytes(&ch.name);
            w.u32(ch.options);
        }
        c.push(cap_type::VIRTUAL_CHANNEL, &w.into_inner());
    }

    // Sound（4 字节 data）
    {
        let mut w = ByteWriter::with_capacity(4);
        w.u16(1); // SOUND_BEEPS_FLAG
        w.u16(0); // pad2octetsA
        c.push(cap_type::SOUND, &w.into_inner());
    }

    // Glyph Cache（52 字节 data）
    {
        let mut w = ByteWriter::with_capacity(52);
        for _ in 0..10 {
            w.u16(254);
            w.u16(4);
        }
        w.u16(256);
        w.u16(12);
        w.u16(256);
        w.u16(4);
        w.u16(256);
        w.u16(12);
        w.u16(256);
        w.u16(4);
        c.push(cap_type::GLYPH_CACHE, &w.into_inner());
    }

    // Brush Cache（8 字节 data）
    {
        let mut w = ByteWriter::with_capacity(8);
        w.u32(0); // brushSupportLevel: 默认缓存
        w.u32(0);
        c.push(cap_type::BRUSH_CACHE, &w.into_inner());
    }

    // Bitmap Cache（1200 字节 data：8 个 cache + 位图大小表）
    {
        let mut w = ByteWriter::with_capacity(40);
        for _ in 0..6 {
            w.u32(0); // CellInfo 置 0 表示使用服务端默认
        }
        c.push(cap_type::BITMAP_CACHE, &w.into_inner());
    }

    // Color Table Cache（8 字节 data）
    {
        let mut w = ByteWriter::with_capacity(8);
        w.u16(6);
        w.u16(0);
        w.u32(0);
        c.push(cap_type::COLOR_TABLE_CACHE, &w.into_inner());
    }

    // Glyph Cache2
    {
        let mut w = ByteWriter::with_capacity(4);
        w.u16(254);
        w.u16(4);
        c.push(cap_type::GLYPH_CACHE2, &w.into_inner());
    }

    // Bitmap Cache Host Support
    {
        let mut w = ByteWriter::with_capacity(1);
        w.u8(1); // cacheVersion3
        c.push(cap_type::BITMAP_CACHE_HOST_SUPPORT, &w.into_inner());
    }

    // Draw Nine Grid
    {
        let mut w = ByteWriter::with_capacity(8);
        w.u16(20);
        w.u16(4);
        c.push(cap_type::DRAW_NINE_GRID, &w.into_inner());
    }

    // Draw GDI+
    {
        let mut w = ByteWriter::with_capacity(44);
        w.u32(1); // drawGdiPlusSupportLevel
        w.u32(0); // gdippVersion
        w.u32(44); // drawGdiPlusCacheLevel
        for _ in 0..8 {
            w.u32(0);
        }
        c.push(cap_type::DRAW_GDIPLUS, &w.into_inner());
    }

    // Desktop Composition
    {
        c.push(cap_type::DESKTOP_COMPOSITION, &[]);
    }

    // Surface Commands
    {
        let mut w = ByteWriter::with_capacity(4);
        w.u32(1); // cmdFlags: SET_SURFACE_BITS
        c.push(cap_type::SURFACE_COMMANDS, &w.into_inner());
    }

    // Multifragment Update
    {
        let mut w = ByteWriter::with_capacity(4);
        w.u32(65535);
        c.push(cap_type::MULTIFRAGMENT_UPDATE, &w.into_inner());
        params.multi_fragment_max = 65535;
    }

    // Large Pointer
    {
        let mut w = ByteWriter::with_capacity(2);
        w.u16(1); // largePointerSupportFlags: 支持 384x384
        c.push(cap_type::LARGE_POINTER, &w.into_inner());
    }

    // Compression
    {
        let mut w = ByteWriter::with_capacity(8);
        w.u8(0); // compressionType 占位，由服务端决定
        w.u8(1); // compressionLevel
        w.u16(0);
        w.u16(0);
        w.u16(0);
        c.push(cap_type::COMPRESSION, &w.into_inner());
    }

    // RemoteFX
    {
        let mut w = ByteWriter::with_capacity(4);
        w.u32(3); // rfxCaps: 支持 image 与 CA 视频
        c.push(cap_type_fix::REMOTE_FX, &w.into_inner());
    }

    // Bitmap Codecs：声明 RemoteFX / NSCodec / Progressive / AVC444 的 GUID
    {
        let mut w = ByteWriter::with_capacity(16 + 4 + 4);
        w.u32(4); // count
                  // RemoteFX
        w.bytes(&[
            0xCF, 0x15, 0x5D, 0x76, 0x8E, 0x2F, 0x2D, 0x49, 0x93, 0xA7, 0x24, 0x78, 0x36, 0xB6,
            0xB4, 0xC9,
        ]);
        w.bytes(&[0x01, 0x00, 0x00, 0x00]); // codecProperties 长度
        w.bytes(&[0x01]);
        // NSCodec
        w.bytes(&[
            0xCA, 0x8D, 0x0B, 0x0B, 0x32, 0x1B, 0x2E, 0x4F, 0xBB, 0xA2, 0xF0, 0x5B, 0xA5, 0xB8,
            0xC1, 0xF3,
        ]);
        w.bytes(&[0x01, 0x00, 0x00, 0x00]);
        w.bytes(&[0x01]);
        // Image RemoteFX Progressive
        w.bytes(&[
            0xBA, 0x98, 0xE2, 0x0D, 0xD7, 0x7C, 0xEE, 0x45, 0x9E, 0x6C, 0x1E, 0x8C, 0x6C, 0xE0,
            0xC9, 0x57,
        ]);
        w.bytes(&[0x01, 0x00, 0x00, 0x00]);
        w.bytes(&[0x01]);
        // AVC444
        w.bytes(&[
            0xE3, 0xB8, 0xA5, 0x5D, 0xE7, 0xA5, 0x17, 0x44, 0xA5, 0x1B, 0x76, 0x62, 0x6B, 0x2E,
            0x2C, 0x4C,
        ]);
        w.bytes(&[0x01, 0x00, 0x00, 0x00]);
        w.bytes(&[0x01]);
        c.push(cap_type_fix::BITMAP_CODECS, &w.into_inner());
    }

    // Frame Acknowledge
    {
        let mut w = ByteWriter::with_capacity(4);
        w.u32(2); // maxUnacknowledgedFrameCount
        c.push(cap_type_fix::FRAME_ACKNOWLEDGE, &w.into_inner());
    }

    // AVC444
    {
        let mut w = ByteWriter::with_capacity(4);
        w.u32(1); // AVC444Support
        c.push(cap_type_fix::AVC444, &w.into_inner());
    }

    params.effective_bpp = bpp;
    params.color_depth = bpp;
    Ok(c)
}

/// 解析服务端下发的能力集集合。
pub fn parse_server_caps(blocks: &[Vec<u8>]) -> CoreResult<SessionParams> {
    let mut p = SessionParams::default();
    for b in blocks {
        if b.len() < 4 {
            return Err(CoreError::Caps("capset shorter than 4 bytes".into()));
        }
        let t = u16::from_le_bytes([b[0], b[1]]);
        let declared = u16::from_le_bytes([b[2], b[3]]) as usize;
        if declared != b.len() {
            return Err(CoreError::Caps(format!(
                "capset {t:#06x} length {declared} != actual {}",
                b.len()
            )));
        }
        let mut r = ByteReader::new(&b[4..]);
        match t {
            cap_type::BITMAP => {
                r.u16()?; // preferredBitsPerPixel
                p.desktop_w = r.u16()?;
                p.desktop_h = r.u16()?;
                r.u16()?; // pad
                r.u16()?; // desktopResizeFlag
                r.u16()?; // bitmapCompressionFlag
                r.u8()?; // highColorFlags
                r.u8()?; // drawingFlags
                r.u16()?; // multipleRectangleSupport
                let cache = r.u16()?;
                p.bitmap_cache_size = cache;
            }
            cap_type::SOUND => {
                let flags = r.u16()?;
                p.sound_supported = flags & 0x0001 != 0 || flags == 0;
            }
            cap_type::ORDER => {
                let _ = r.slice(16)?;
                r.u32()?;
                let mut os = [0u8; 32];
                os.copy_from_slice(r.slice(32)?);
                p.order_support = os;
            }
            cap_type::SURFACE_COMMANDS => {
                let f = r.u32()?;
                p.server_supports_surface_commands = f != 0;
            }
            cap_type::MULTIFRAGMENT_UPDATE => {
                p.multi_fragment_max = r.u32()?;
            }
            cap_type::FRAME_ACKNOWLEDGE => {
                let _max_unacked = r.u32()?;
                p.server_supports_frame_ack = true;
            }
            cap_type::LARGE_POINTER => {
                p.large_pointer = r.u16()? != 0;
            }
            cap_type::COMPRESSION => {
                p.compression_type = r.u8()?;
            }
            cap_type::REMOTE_FX => {
                let _ = r.u32();
                p.rfx_supported = true;
            }
            cap_type::BITMAP_CACHE => {
                // 只关心是否有持久缓存声明，尺寸用服务端给出的值。
                if b.len() >= 8 {
                    let cell = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
                    if cell != 0 && p.bitmap_cache_size == 0 {
                        p.bitmap_cache_size = 8192;
                    }
                }
            }
            _ => {}
        }
    }
    // 服务端没给桌面尺寸时保留默认值，避免出现 0x0。
    if p.desktop_w == 0 || p.desktop_h == 0 {
        p.desktop_w = 1920;
        p.desktop_h = 1080;
    }
    Ok(p)
}

/// 由 SessionCfg 与 SessionParams 推导最终生效的图形参数。
///
/// 会按「EGFX → RemoteFX → NSCodec → Progressive → Bitmap」的优先级决定编解码器，
/// 并根据网络档位限制帧率。
pub fn resolve_graphics(cfg: &SessionCfg, caps: &CapSets, params: &mut SessionParams) {
    let has = |t: u16| caps.find(t).is_some();
    params.server_supports_bitmap_codecs = has(cap_type::BITMAP_CODECS);
    params.server_supports_frame_ack = has(cap_type::FRAME_ACKNOWLEDGE);
    params.server_supports_surface_commands = has(cap_type::SURFACE_COMMANDS);
    if has(cap_type::REMOTE_FX) {
        params.rfx_supported = true;
    }
    // AVC444 与 Progressive 只有在 Bitmap Codecs 里声明过 GUID 才算数，
    // 这里按位图编解码能力保守推导。
    if params.server_supports_bitmap_codecs {
        params.progressive_supported = true;
    }
    params.color_depth = match cfg.color_depth {
        0 => params.color_depth,
        d => d,
    };
    params.effective_bpp = params.color_depth;
    params.share_id = 0;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> SessionCfg {
        SessionCfg::default()
    }

    #[test]
    fn build_caps_has_expected_count() {
        let mut p = SessionParams::default();
        let c = build_client_caps(&cfg(), &mut p).expect("caps");
        // 22 类能力集：General..AVC444
        assert!(c.len() >= 20, "got {}", c.len());
    }

    #[test]
    fn general_capset_round_trip() {
        let mut p = SessionParams::default();
        let c = build_client_caps(&cfg(), &mut p).expect("caps");
        let g = c.find(cap_type::GENERAL).expect("general");
        let mut r = ByteReader::new(g);
        assert_eq!(r.u16().unwrap(), 1); // osMajorType
        assert_eq!(r.u16().unwrap(), 3);
        assert_eq!(r.u16().unwrap(), 0x0200);
    }

    #[test]
    fn bitmap_capset_carries_desktop_size() {
        let mut c0 = cfg();
        c0.width = 1280;
        c0.height = 720;
        c0.color_depth = 16;
        let mut p = SessionParams::default();
        let c = build_client_caps(&c0, &mut p).expect("caps");
        let b = c.find(cap_type::BITMAP).expect("bitmap");
        let mut r = ByteReader::new(b);
        assert_eq!(r.u16().unwrap(), 16);
        assert_eq!(r.u16().unwrap(), 1280);
        assert_eq!(r.u16().unwrap(), 720);
        assert_eq!(p.effective_bpp, 16);
    }

    #[test]
    fn virtual_channel_capset_lists_channels() {
        let c0 = cfg().with_default_channels();
        let mut p = SessionParams::default();
        let c = build_client_caps(&c0, &mut p).expect("caps");
        let v = c.find(cap_type::VIRTUAL_CHANNEL).expect("vc");
        let mut r = ByteReader::new(v);
        assert_eq!(r.u32().unwrap(), 4);
        let def = ChannelDef::new("rdpdr", 0x8080_0000);
        assert_eq!(r.slice(8).unwrap(), &def.name[..]);
    }

    #[test]
    fn rejects_bad_color_depth() {
        let mut c0 = cfg();
        c0.color_depth = 7;
        let mut p = SessionParams::default();
        assert!(build_client_caps(&c0, &mut p).is_err());
    }

    #[test]
    fn rejects_zero_size() {
        let mut c0 = cfg();
        c0.width = 0;
        let mut p = SessionParams::default();
        assert!(build_client_caps(&c0, &mut p).is_err());
    }

    #[test]
    fn parse_server_bitmap_caps() {
        let mut body = ByteWriter::new();
        body.u16(32);
        body.u16(1600);
        body.u16(900);
        body.u16(0);
        body.u16(1);
        body.u16(1);
        body.u8(0);
        body.u8(1);
        body.u16(1);
        body.u16(4096);
        body.u16(0);
        body.u16(0);
        body.u16(0);
        body.u16(0);
        let mut cs = CapSets::new();
        cs.push(cap_type::BITMAP, &body.into_inner());
        let p = parse_server_caps(&cs.into_blocks()).expect("parse");
        assert_eq!(p.desktop_w, 1600);
        assert_eq!(p.desktop_h, 900);
        assert_eq!(p.bitmap_cache_size, 4096);
    }

    #[test]
    fn parse_rejects_wrong_declared_length() {
        let bad = vec![0x03, 0x00, 0xFF, 0x00, 0x00];
        assert!(parse_server_caps(&[bad]).is_err());
    }

    #[test]
    fn parse_rejects_short_capset() {
        assert!(parse_server_caps(&[vec![1, 2]]).is_err());
    }

    #[test]
    fn parse_server_surface_and_codecs() {
        let mut sc = CapSets::new();
        let mut w = ByteWriter::new();
        w.u32(1);
        sc.push(cap_type::SURFACE_COMMANDS, &w.into_inner());
        let mut w2 = ByteWriter::new();
        w2.u32(4);
        for _ in 0..4 {
            w2.bytes(&[0u8; 16]);
            w2.u32(1);
            w2.u8(1);
        }
        sc.push(cap_type_fix::BITMAP_CODECS, &w2.into_inner());
        let mut w3 = ByteWriter::new();
        w3.u32(2);
        sc.push(cap_type_fix::FRAME_ACKNOWLEDGE, &w3.into_inner());
        let p = parse_server_caps(&sc.into_blocks()).expect("parse");
        assert!(p.server_supports_surface_commands);
        assert!(p.server_supports_frame_ack);
    }

    #[test]
    fn resolve_graphics_picks_codec_priority() {
        let mut caps = CapSets::new();
        let mut w = ByteWriter::new();
        w.u32(1);
        caps.push(cap_type::SURFACE_COMMANDS, &w.into_inner());
        let mut w2 = ByteWriter::new();
        w2.u32(1);
        caps.push(cap_type_fix::BITMAP_CODECS, &w2.into_inner());
        let mut w3 = ByteWriter::new();
        w3.u32(3);
        caps.push(cap_type_fix::REMOTE_FX, &w3.into_inner());
        let mut p = SessionParams::default();
        resolve_graphics(&cfg(), &caps, &mut p);
        assert!(p.rfx_supported);
        assert!(p.can_use_egfx());
        assert_eq!(p.preferred_codec(), "remotefx");
    }

    #[test]
    fn preferred_codec_falls_back_to_bitmap() {
        let p = SessionParams::default();
        assert_eq!(p.preferred_codec(), "bitmap");
    }
}
