//! CLI 错误类型。

use crate::args::ArgError;

/// CLI 顶层错误。
#[derive(Debug, thiserror::Error)]
pub enum CliError {
    /// 参数错误。
    #[error("{0}")]
    Args(#[from] ArgError),
    /// .rdp 文件读写失败。
    #[error("rdp file: {0}")]
    RdpFile(String),
    /// 会话核心错误。
    #[error("session: {0}")]
    Session(String),
    /// 网络错误。
    #[error("network: {0}")]
    Net(String),
    /// IO 错误。
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// 连接计划不可用。
    #[error("connect plan: {0}")]
    Plan(String),
}

/// 简写。
pub type Result<T> = core::result::Result<T, CliError>;
