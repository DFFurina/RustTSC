//! 客户端错误类型。

use rusttsc_core::CoreError;

/// 客户端错误。
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    /// 会话核心错误。
    #[error("core: {0}")]
    Core(#[from] CoreError),
    /// 传输层错误。
    #[error("transport: {0}")]
    Transport(String),
    /// 会话未就绪就要求执行需要就绪的操作。
    #[error("session not ready: {0}")]
    NotReady(&'static str),
    /// 配置非法。
    #[error("config: {0}")]
    Config(String),
    /// 收到的数据无法解析。
    #[error("decode: {0}")]
    Decode(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transport_message_is_prefixed() {
        let e = ClientError::Transport("tcp reset".into());
        assert!(e.to_string().starts_with("transport:"));
    }

    #[test]
    fn core_error_converts() {
        let e: ClientError = CoreError::Closed("peer").into();
        assert!(matches!(e, ClientError::Core(_)));
    }

    #[test]
    fn not_ready_names_the_operation() {
        let e = ClientError::NotReady("send input");
        assert!(e.to_string().contains("send input"));
    }
}
