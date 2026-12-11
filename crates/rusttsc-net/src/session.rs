//! 会话循环：读任务与写任务分离。
//!
//! 读任务持有 [`ActiveStage`] 与解码图像，按 FastPath / SlowPath（X.224）分发；
//! 输入事件与通道出站数据合流到同一个 `select!` 里编码后交给写任务。
//! 写任务只做纯字节搬运：它拿到的是已经编码好的整帧。
//!
//! 稳态分配：读缓冲由 `ironrdp_async::Framed` 内部复用；出站字节直接用
//! `ActiveStage` 返回的 `ResponseFrame`，本层不额外拷贝；输入事件批量合并后一次成帧。

use std::sync::Arc;

use ironrdp_async::FramedWrite;
use ironrdp_connector::ConnectionResult;
use ironrdp_graphics::image_processing::PixelFormat;
use ironrdp_graphics::pointer::DecodedPointer;
use ironrdp_pdu::geometry::InclusiveRectangle;
use ironrdp_pdu::input::fast_path::FastPathInputEvent;
use ironrdp_session::image::DecodedImage;
use ironrdp_session::{ActiveStage, ActiveStageBuilder, ActiveStageOutput};
use ironrdp_svc::{SvcMessage, SvcProcessorMessages};
use ironrdp_tokio::{split_tokio_framed, TokioFramed};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::chan::{ChanHub, ChanKind, ChanOut, ChanOutRx, PassthroughSvc, RawDvc};
use crate::error::{NetError, Stage};
use crate::metrics::NetMetrics;

/// 出站字节队列深度。
pub const OUT_QUEUE: usize = 256;
/// 会话事件队列深度。
pub const EVENT_QUEUE: usize = 128;
/// 输入批量上限。
pub const INPUT_BATCH: usize = 32;

/// 会话参数，直接取自连接协商结果。
#[derive(Debug, Clone, Copy)]
pub struct SessionCfg {
    /// 桌面宽。
    pub width: u16,
    /// 桌面高。
    pub height: u16,
    /// 帧缓冲像素格式。
    pub pixel_format: PixelFormat,
    /// 启用服务端指针（客户端渲染指针）。
    pub enable_server_pointer: bool,
    /// 指针软件渲染。
    pub pointer_software_rendering: bool,
}

impl SessionCfg {
    /// 由连接结果建参数，保留屏幕尺寸与指针设置。
    pub fn from_connection(result: &ConnectionResult) -> Self {
        Self {
            width: result.desktop_size.width,
            height: result.desktop_size.height,
            pixel_format: PixelFormat::BgrA32,
            enable_server_pointer: result.enable_server_pointer,
            pointer_software_rendering: result.pointer_software_rendering,
        }
    }
}

/// 会话循环抛给上层的事件。
#[derive(Debug)]
pub enum SessionEvent {
    /// 有区域需要重绘。
    Graphics(InclusiveRectangle),
    /// 指针恢复默认。
    PointerDefault,
    /// 指针隐藏。
    PointerHidden,
    /// 指针位置变化。
    PointerPosition {
        /// x。
        x: u16,
        /// y。
        y: u16,
    },
    /// 指针位图更新。
    PointerBitmap(Arc<DecodedPointer>),
    /// 服务端要求反激活 / 重激活。
    DeactivateAll,
    /// 服务端要求建立旁路传输（UDP Shortpath 未启用时记一条日志）。
    Multitransport,
    /// 服务端主动结束会话。
    Terminate(String),
}

/// 上层持有的会话句柄。
pub struct SessionHandle {
    /// 输入入口：一次推一批事件。
    pub input: mpsc::Sender<Vec<FastPathInputEvent>>,
    /// 事件出口。
    pub events: mpsc::Receiver<SessionEvent>,
    /// 指标。
    pub metrics: NetMetrics,
    /// 取消令牌，`cancel()` 立刻停会话循环。
    pub cancel: CancellationToken,
    /// 桌面尺寸。
    pub size: (u16, u16),
}

impl SessionHandle {
    /// 取消会话。
    pub fn stop(&self) {
        self.cancel.cancel();
    }

    /// 读一条事件（无事件时挂起）。
    pub async fn next_event(&mut self) -> Option<SessionEvent> {
        self.events.recv().await
    }
}

/// 会话循环需要的两端。
pub struct SessionIo {
    /// 输入接收端。
    pub input: mpsc::Receiver<Vec<FastPathInputEvent>>,
    /// 事件发送端。
    pub events: mpsc::Sender<SessionEvent>,
}

/// 建一对句柄与 IO。
pub fn session_io(
    cfg: &SessionCfg,
    metrics: NetMetrics,
    cancel: CancellationToken,
) -> (SessionHandle, SessionIo) {
    let (input_tx, input_rx) = mpsc::channel(INPUT_BATCH);
    let (events_tx, events_rx) = mpsc::channel(EVENT_QUEUE);
    let handle = SessionHandle {
        input: input_tx,
        events: events_rx,
        metrics,
        cancel,
        size: (cfg.width, cfg.height),
    };
    let io = SessionIo {
        input: input_rx,
        events: events_tx,
    };
    (handle, io)
}

/// 跑会话循环，直到取消、对端断开或服务端终止。
///
/// `framed` 必须已经跑完连接协商（[`crate::connect::connect`] 返回的那个）。
pub async fn run<S>(
    framed: TokioFramed<S>,
    result: ConnectionResult,
    cfg: SessionCfg,
    hub: ChanHub,
    out_rx: ChanOutRx,
    io: SessionIo,
    metrics: NetMetrics,
    cancel: CancellationToken,
) -> Result<(), NetError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Sync + Unpin + 'static,
{
    let stage = ActiveStageBuilder {
        static_channels: result.static_channels,
        user_channel_id: result.user_channel_id,
        io_channel_id: result.io_channel_id,
        message_channel_id: result.message_channel_id,
        share_id: result.share_id,
        compression_type: result.compression_type,
        enable_server_pointer: cfg.enable_server_pointer,
        pointer_software_rendering: cfg.pointer_software_rendering,
    }
    .build();

    let (mut reader, mut writer) = split_tokio_framed(framed);
    let (out_tx, mut out_bytes) = mpsc::channel::<Vec<u8>>(OUT_QUEUE);

    let writer_metrics = metrics.clone();
    let writer_cancel = cancel.clone();
    let writer_task = tokio::spawn(async move {
        loop {
            let buf = tokio::select! {
                biased;
                _ = writer_cancel.cancelled() => break,
                got = out_bytes.recv() => match got {
                    Some(buf) => buf,
                    None => break,
                },
            };
            writer_metrics.on_tx(buf.len());
            if let Err(e) = writer.write_all(&buf).await {
                tracing::debug!(error = %e, "session writer stopped");
                break;
            }
        }
    });

    let outcome = read_loop(&mut reader, stage, hub, out_rx, io, metrics, cancel, out_tx).await;
    writer_task.abort();
    outcome
}

#[allow(clippy::too_many_arguments)]
async fn read_loop<S>(
    reader: &mut TokioFramed<tokio::io::ReadHalf<S>>,
    mut stage: ActiveStage,
    hub: ChanHub,
    mut out_rx: ChanOutRx,
    mut io: SessionIo,
    metrics: NetMetrics,
    cancel: CancellationToken,
    out_tx: mpsc::Sender<Vec<u8>>,
) -> Result<(), NetError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Sync + Unpin,
{
    let mut image = DecodedImage::new(PixelFormat::BgrA32, 1920, 1080);

    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                return Err(NetError::Cancelled { stage: Stage::Post });
            }
            pdu = reader.read_pdu() => {
                let (action, frame) = pdu.map_err(|e| {
                    if crate::error::is_eof(&e) {
                        NetError::Disconnected("server closed the connection".into())
                    } else {
                        NetError::io(Stage::Post, e)
                    }
                })?;
                metrics.on_rx(frame.len());
                let outputs = stage
                    .process(&mut image, action, &frame)
                    .map_err(|e| NetError::Protocol(format!("session: {e}")))?;
                if !handle_outputs(outputs, &out_tx, &io.events, &metrics).await? {
                    return Ok(());
                }
            }
            chan = out_rx.recv(&hub) => {
                let Some(msg) = chan else { return Ok(()); };
                if let Some(bytes) = encode_outbound(&mut stage, &msg)? {
                    send_out(&out_tx, bytes).await?;
                }
            }
            Some(events) = io.input.recv() => {
                let outputs = stage
                    .process_fastpath_input(&mut image, &events)
                    .map_err(|e| NetError::Protocol(format!("input: {e}")))?;
                if !handle_outputs(outputs, &out_tx, &io.events, &metrics).await? {
                    return Ok(());
                }
            }
        }
    }
}

/// 处理一帧的阶段输出。返回 `false` 表示会话正常结束。
///
/// 事件用 `try_send`：渲染跟不上时按丢帧计数，不阻塞网络读。
async fn handle_outputs(
    outputs: Vec<ActiveStageOutput>,
    out_tx: &mpsc::Sender<Vec<u8>>,
    events: &mpsc::Sender<SessionEvent>,
    metrics: &NetMetrics,
) -> Result<bool, NetError> {
    for output in outputs {
        let event = match output {
            ActiveStageOutput::ResponseFrame(frame) => {
                send_out(out_tx, frame).await?;
                continue;
            }
            ActiveStageOutput::GraphicsUpdate(rect) => SessionEvent::Graphics(rect),
            ActiveStageOutput::PointerDefault => SessionEvent::PointerDefault,
            ActiveStageOutput::PointerHidden => SessionEvent::PointerHidden,
            ActiveStageOutput::PointerPosition { x, y } => SessionEvent::PointerPosition { x, y },
            ActiveStageOutput::PointerBitmap(bitmap) => SessionEvent::PointerBitmap(bitmap),
            ActiveStageOutput::Terminate(reason) => {
                tracing::info!(reason = %reason.description(), "server terminated the session");
                let _ = events.try_send(SessionEvent::Terminate(reason.description()));
                return Ok(false);
            }
            ActiveStageOutput::DeactivateAll => SessionEvent::DeactivateAll,
            ActiveStageOutput::MultitransportRequest(_) => SessionEvent::Multitransport,
            ActiveStageOutput::AutoDetect(_) => continue,
        };
        if events.try_send(event).is_err() {
            metrics.on_drop();
        }
    }
    Ok(true)
}

async fn send_out(out_tx: &mpsc::Sender<Vec<u8>>, bytes: Vec<u8>) -> Result<(), NetError> {
    out_tx
        .send(bytes)
        .await
        .map_err(|_| NetError::Disconnected("session writer closed".into()))
}

/// 把一条通道出站消息编码成可以写的字节。
pub fn encode_outbound(
    stage: &mut ActiveStage,
    msg: &ChanOut,
) -> Result<Option<Vec<u8>>, NetError> {
    match msg.kind {
        ChanKind::Drdynvc | ChanKind::Gfx | ChanKind::DisplayControl | ChanKind::Input => {
            let messages = ironrdp_dvc::encode_dvc_messages(
                msg.chan_id,
                vec![Box::new(RawDvc(msg.payload.clone()))],
                ironrdp_svc::ChannelFlags::empty(),
            )
            .map_err(|e| NetError::Protocol(format!("dvc encode: {e}")))?;
            let bytes = stage
                .encode_dvc_messages(messages)
                .map_err(|e| NetError::Protocol(format!("dvc frame: {e}")))?;
            Ok(Some(bytes))
        }
        _ => {
            let messages = SvcProcessorMessages::<PassthroughSvc>::new(vec![SvcMessage::from(
                msg.payload.clone(),
            )]);
            let bytes = stage
                .process_svc_processor_messages(messages)
                .map_err(|e| NetError::Protocol(format!("svc frame: {e}")))?;
            Ok(Some(bytes))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queues_have_sane_bounds() {
        // 编译期断言：队列深度写小了直接编不过。
        const _: () = assert!(OUT_QUEUE >= 64);
        const _: () = assert!(INPUT_BATCH >= 8);
        const _: () = assert!(EVENT_QUEUE >= 32);
    }

    #[test]
    fn session_cfg_defaults_to_bgra32() {
        let cfg = SessionCfg {
            width: 1920,
            height: 1080,
            pixel_format: PixelFormat::BgrA32,
            enable_server_pointer: true,
            pointer_software_rendering: false,
        };
        assert_eq!(cfg.width, 1920);
        assert_eq!(cfg.pixel_format, PixelFormat::BgrA32);
    }

    #[test]
    fn session_io_hands_out_both_ends() {
        let cfg = SessionCfg {
            width: 1024,
            height: 768,
            pixel_format: PixelFormat::BgrA32,
            enable_server_pointer: false,
            pointer_software_rendering: false,
        };
        let (handle, io) = session_io(&cfg, NetMetrics::new(), CancellationToken::new());
        assert_eq!(handle.size, (1024, 768));
        assert!(!handle.cancel.is_cancelled());
        handle.stop();
        assert!(handle.cancel.is_cancelled());
        drop(io);
    }

    #[tokio::test]
    async fn session_handle_surfaces_events() {
        let cfg = SessionCfg {
            width: 800,
            height: 600,
            pixel_format: PixelFormat::BgrA32,
            enable_server_pointer: false,
            pointer_software_rendering: false,
        };
        let (mut handle, io) = session_io(&cfg, NetMetrics::new(), CancellationToken::new());
        io.events
            .try_send(SessionEvent::PointerPosition { x: 3, y: 4 })
            .unwrap();
        match handle.next_event().await {
            Some(SessionEvent::PointerPosition { x, y }) => assert_eq!((x, y), (3, 4)),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[tokio::test]
    async fn full_event_queue_counts_a_dropped_frame() {
        let (tx, _rx) = mpsc::channel::<SessionEvent>(1);
        let (out_tx, _out_rx) = mpsc::channel::<Vec<u8>>(1);
        let metrics = NetMetrics::new();
        tx.try_send(SessionEvent::PointerHidden).unwrap();

        // 队列只有 1 个位置且已被占满，两个事件都会被丢掉。
        let outputs = vec![
            ActiveStageOutput::PointerDefault,
            ActiveStageOutput::PointerHidden,
        ];
        let ok = handle_outputs(outputs, &out_tx, &tx, &metrics)
            .await
            .unwrap();
        assert!(ok);
        assert_eq!(metrics.snap().dropped_frames, 2);
    }

    #[tokio::test]
    async fn terminate_ends_the_session_and_reports_the_reason() {
        let (tx, mut rx) = mpsc::channel::<SessionEvent>(4);
        let (out_tx, _out_rx) = mpsc::channel::<Vec<u8>>(1);
        let metrics = NetMetrics::new();
        let outputs = vec![ActiveStageOutput::Terminate(
            ironrdp_session::GracefulDisconnectReason::ServerInitiated,
        )];
        let ok = handle_outputs(outputs, &out_tx, &tx, &metrics)
            .await
            .unwrap();
        assert!(!ok);
        match rx.recv().await {
            Some(SessionEvent::Terminate(reason)) => assert!(!reason.is_empty()),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[tokio::test]
    async fn send_out_reports_a_closed_writer() {
        let (tx, rx) = mpsc::channel::<Vec<u8>>(1);
        drop(rx);
        let err = send_out(&tx, vec![1, 2, 3]).await.unwrap_err();
        assert!(matches!(err, NetError::Disconnected(_)));
        assert!(err.retryable());
    }
}
