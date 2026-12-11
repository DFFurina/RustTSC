//! rusttsc-core 错误类型。

/// 会话状态机的全部错误。不含 IO，IO 错误由调用方在 `step` 外处理。
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum CoreError {
    /// 编解码失败，或字节序列长度不足。
    #[error("wire codec error: {0}")]
    Wire(String),
    /// 收到的 PDU 类型当前状态不接受。
    #[error("unexpected pdu {got} while in {state}")]
    UnexpectedPdu {
        state: &'static str,
        got: &'static str,
    },
    /// 状态跳转不合法。
    #[error("invalid transition: {from} -> {to}")]
    BadTransition {
        from: &'static str,
        to: &'static str,
    },
    /// 某一阶段等待输入超时。
    #[error("stage {stage} timed out after {elapsed_ms} ms (limit {limit_ms} ms)")]
    Timeout {
        stage: &'static str,
        elapsed_ms: u64,
        limit_ms: u64,
    },
    /// 服务端在协商阶段拒绝了连接。
    #[error("server refused negotiation: failure code {code:#010x}")]
    NegotiationFailure { code: u32 },
    /// 缺少构造该 PDU 所需的会话数据。
    #[error("missing session data: {0}")]
    MissingData(&'static str),
    /// 能力协商结果与本地配置冲突。
    #[error("capability negotiation failed: {0}")]
    Caps(String),
    /// 通道相关错误。
    #[error("channel error: {0}")]
    Channel(String),
    /// 连接被对端或本地主动关闭。
    #[error("connection closed: {0}")]
    Closed(&'static str),
}

/// `CoreError` 的简写。
pub type CoreResult<T> = Result<T, CoreError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_display_is_english() {
        let e = CoreError::UnexpectedPdu {
            state: "McsConnectResponse",
            got: "X224Confirm",
        };
        assert_eq!(
            e.to_string(),
            "unexpected pdu X224Confirm while in McsConnectResponse"
        );
    }

    #[test]
    fn timeout_message_carries_budget() {
        let e = CoreError::Timeout {
            stage: "X224Confirm",
            elapsed_ms: 12_000,
            limit_ms: 10_000,
        };
        assert!(e.to_string().contains("10000 ms"));
    }
}
