//! 图形编解码与合成：interleaved RLE、RFX、NSCodec、progressive、缩放、色彩转换。
//!
//! 作者：DFFurina
//!
//! 分层与契约：
//! - 解码输出写进调用方给的 `&mut Frame` 或 `&mut [u8]`，热路径零分配。
//! - 需要中间状态的解码器（RLE / RFX / 渐进式）持有自己的复用缓冲，
//!   调用方跨帧复用同一个实例即可做到每帧零分配。
//! - 越界一律返回 `GfxError`，不 panic。
//!
//! 模块：
//! - [`bitmap`]：interleaved RLE 与各色深（32/24/20/16/15/8/4/1bpp）到 BGRA / RGB565。
//! - [`rfx`]：RemoteFX tile（RLGR + 量化 + 逆 DWT + YCbCr→RGB）。
//! - [`nsc`]：NSCodec（AYCoCg，有损/无损）。
//! - [`progressive`]：渐进式（CAProgressive）与 JPEG。
//! - [`surface`]：EGFX Surface Commands 与 codecId 分发。
//! - [`compose`]：GDI orders 的 ROP3 像素合成。
//! - [`scale`]：最近邻与定点双线性缩放。
//! - [`stats`]：解码耗时、每帧分配次数与丢帧统计。

pub mod bitmap;
pub mod compose;
pub mod error;
pub mod nsc;
pub mod progressive;
pub mod rfx;
pub mod rle;
pub mod scale;
pub mod stats;
pub mod surface;

pub use error::{GfxError, GfxResult};
