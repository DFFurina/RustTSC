//! Windows API 封装层。
//!
//! 只有本目录下的文件允许出现 `unsafe`（各文件头写明原因），业务逻辑层不碰裸句柄。

pub mod account_win;
pub mod capture_win;
pub mod input_win;
