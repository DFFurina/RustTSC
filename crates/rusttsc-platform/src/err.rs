//! 平台层错误类型。

/// 平台能力失败原因。
#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    /// 该平台/该阶段尚未实现的能力。
    #[error("platform feature not supported: {0}")]
    Unsupported(&'static str),
    /// 系统拒绝了操作（如剪贴板被别的进程占用）。
    #[error("os refused the operation: {0}")]
    Refused(&'static str),
    /// 系统调用返回错误码。
    #[error("os error {code}: {what}")]
    Os {
        /// 原始错误码（Win32 GetLastError / errno）。
        code: u32,
        /// 出错的动作。
        what: &'static str,
    },
    /// 数据不合法。
    #[error("invalid data: {0}")]
    Bad(&'static str),
    /// 子进程 IO 失败（命令行剪贴板后端）。
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}
