//! 跨平台图形客户端：脏区管理、几何、像素格式与渲染管线底座。
//!
//! 渲染管线的核心约定见 `docs/ARCHITECTURE.md` 第 4 节：
//! 只上传脏区、缩放不分配、热路径零分配、空闲不空转。
//!
//! 本 crate 提供可复用的渲染底座（脏区、几何、像素格式转换）；
//! 窗口与输入后端在 `rusttsc-platform`，会话数据来自 `rusttsc-client`。

pub mod dirty;
pub mod geom;
pub mod pixfmt;
pub mod simd;

pub use dirty::{Damage, MAX_RECTS};
pub use geom::Rect;
pub use pixfmt::{load_bgra_u32, rgb565_to_u32, store_bgra_u32, u32_to_rgb565};
pub use simd::masked_row_copy;
