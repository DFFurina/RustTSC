//! RustTSC 公共类型与工具 crate。
//!
//! 这里只放被两个以上 crate 依赖的东西：矩形、像素格式、帧缓冲池、
//! 字节游标、分配计数。不放业务逻辑。

pub mod alloc;
pub mod cursor;
pub mod error;
pub mod frame;
pub mod geom;
pub mod pixel;
pub mod time;
pub mod util;

pub use cursor::{ReadCursor, WriteCursor};
pub use error::{CommonError, Result};
pub use frame::{Frame, FrameGuard, FramePool};
pub use geom::{Point, Rect, Size};
pub use pixel::PixelFmt;
