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

use crate::chan::{
    ChanHub, ChanKind, ChanOut, ChanOutRx, DisplayChan, PassthroughSvc, RawDvc,
};
use crate::error::{NetError, Stage};
use crate::metrics::NetMetrics;

/// 出站字节队列深度。
pub const OUT_QUEUE: usize = 256;
/// 会话事件队列深度。
pub const EVENT_QUEUE: usize = 128;
/// 输入批量上限。
pub const INPUT_BATCH: usize = 32;
/// 动态分辨率请求队列深度。
pub const DISPLAY_QUEUE: usize = 8;

/// 一次「把远端桌面改成这个尺寸」的请求。
///
/// 由 GUI 按窗口尺寸生成，会话循环把它编成 `DISPLAYCONTROL_MONITOR_LAYOUT_PDU`
/// 从 DisplayControl 通道发出去。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisplayReq {
    /// 目标宽，物理像素。
    pub width: u32,
    /// 目标高，物理像素。
    pub height: u32,
    /// 折算物理尺寸用的 DPI，0 按 96。
    pub dpi: u32,
}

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
    /// 动态分辨率请求入口：窗口尺寸变化时推一条进来。
    pub display: mpsc::Sender<DisplayReq>,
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

/// 帧捕获钩子：每次收到 GraphicsUpdate 后被调一次，能拿到当前整幅解码图像。
///
/// 调用发生在读循环热路径上，实现里不要做锁等待、拷贝或写文件重活。
pub trait FrameTap {
    /// `rect` 是本次更新的脏矩形，`image` 是累积后的整幅画布。
    fn on_frame(&mut self, image: &DecodedImage, rect: &InclusiveRectangle);
}

/// 会话循环需要的两端。
pub struct SessionIo {
    /// 输入接收端。
    pub input: mpsc::Receiver<Vec<FastPathInputEvent>>,
    /// 事件发送端。
    pub events: mpsc::Sender<SessionEvent>,
    /// 帧捕获钩子，None 表示不取像素。外部构造点用 `..Default::default()` 可以省略它。
    pub tap: Option<Box<dyn FrameTap + Send>>,
    /// 动态分辨率请求接收端。
    pub display: mpsc::Receiver<DisplayReq>,
    /// DisplayControl 通道状态，由调用方在连上后从 [`crate::Connected`] 取来填入。
    pub display_chan: DisplayChan,
}

impl Default for SessionIo {
    fn default() -> Self {
        // mpsc 的两端没有 Default，这里用容量 1 占位；真正会话必须走 session_io()。
        let (input_tx, input) = mpsc::channel(1);
        let (events, _events_rx) = mpsc::channel(1);
        let (display_tx, display) = mpsc::channel(1);
        drop(input_tx);
        drop(display_tx);
        Self {
            input,
            events,
            tap: None,
            display,
            display_chan: DisplayChan::new(),
        }
    }
}

/// 建一对句柄与 IO。
pub fn session_io(
    cfg: &SessionCfg,
    metrics: NetMetrics,
    cancel: CancellationToken,
) -> (SessionHandle, SessionIo) {
    let (input_tx, input_rx) = mpsc::channel(INPUT_BATCH);
    let (events_tx, events_rx) = mpsc::channel(EVENT_QUEUE);
    let (display_tx, display_rx) = mpsc::channel(DISPLAY_QUEUE);
    let handle = SessionHandle {
        input: input_tx,
        events: events_rx,
        metrics,
        cancel,
        size: (cfg.width, cfg.height),
        display: display_tx,
    };
    let io = SessionIo {
        input: input_rx,
        events: events_tx,
        tap: None,
        display: display_rx,
        display_chan: DisplayChan::new(),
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

    let outcome = read_loop(
        &mut reader,
        stage,
        hub,
        out_rx,
        io,
        metrics,
        cancel,
        out_tx,
        cfg,
    )
    .await;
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
    cfg: SessionCfg,
) -> Result<(), NetError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Send + Sync + Unpin,
{
    // 画布尺寸必须跟协商结果一致，否则解码器按错误步长写会串行。
    let mut image = DecodedImage::new(cfg.pixel_format, cfg.width, cfg.height);
    // DisplayControl 的通道号只有服务端发 Create 时才知道，发送前要查这一份。
    let display_chan = io.display_chan.clone();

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
                tap_frames(&mut io.tap, &image, &outputs);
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
            Some(req) = io.display.recv() => {
                send_monitor_layout(&mut stage, &display_chan, req, &out_tx).await?;
            }
            Some(events) = io.input.recv() => {
                let outputs = stage
                    .process_fastpath_input(&mut image, &events)
                    .map_err(|e| NetError::Protocol(format!("input: {e}")))?;
                tap_frames(&mut io.tap, &image, &outputs);
                if !handle_outputs(outputs, &out_tx, &io.events, &metrics).await? {
                    return Ok(());
                }
            }
        }
    }
}

/// 把本轮输出里的脏矩形交给帧捕获钩子。
fn tap_frames<'i>(
    tap: &mut Option<Box<dyn FrameTap + Send>>,
    image: &'i DecodedImage,
    outputs: &'i [ActiveStageOutput],
) {
    let Some(tap) = tap.as_deref_mut() else {
        return;
    };
    for output in outputs {
        if let ActiveStageOutput::GraphicsUpdate(rect) = output {
            tap.on_frame(image, rect);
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

/// 把一条 [`DisplayReq`] 编成 `DISPLAYCONTROL_MONITOR_LAYOUT_PDU` 并从 DisplayControl 通道发出去。
///
/// 通道还没被服务端打开时直接丢：没有通道号就发不出去，而且窗口拖完还会有下一次请求。
async fn send_monitor_layout(
    stage: &mut ActiveStage,
    chan: &DisplayChan,
    req: DisplayReq,
    out_tx: &mpsc::Sender<Vec<u8>>,
) -> Result<(), NetError> {
    let Some(chan_id) = chan.chan_id() else {
        tracing::debug!(
            width = req.width,
            height = req.height,
            "display control channel is not open yet, monitor layout dropped"
        );
        return Ok(());
    };
    let payload = crate::chan::monitor_layout_bytes(chan, req.width, req.height, req.dpi)?;
    let msg = ChanOut {
        kind: ChanKind::DisplayControl,
        chan_id,
        payload,
    };
    if let Some(bytes) = encode_outbound(stage, &msg)? {
        send_out(out_tx, bytes).await?;
        tracing::debug!(
            chan_id,
            width = req.width,
            height = req.height,
            "monitor layout sent"
        );
    }
    Ok(())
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
    use std::sync::Mutex;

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
    fn image_canvas_follows_the_requested_portrait_size() {
        // 竖屏请求：画布必须按 cfg 尺寸建，不能是写死的 1920x1080。
        let cfg = SessionCfg {
            width: 1080,
            height: 2340,
            pixel_format: PixelFormat::BgrA32,
            enable_server_pointer: false,
            pointer_software_rendering: false,
        };
        let image = DecodedImage::new(cfg.pixel_format, cfg.width, cfg.height);
        assert_eq!((image.width(), image.height()), (1080, 2340));
        assert_eq!(image.bytes_per_pixel(), 4);
        assert_eq!(image.stride(), 1080 * 4);
        assert_eq!(image.data().len(), 1080 * 2340 * 4);
    }

    #[test]
    fn tap_is_off_by_default_and_defaultable() {
        let io = SessionIo::default();
        assert!(io.tap.is_none());
    }

    #[test]
    fn default_io_has_no_display_channel() {
        let io = SessionIo::default();
        assert!(io.display.is_closed(), "占位端点不该被读到");
        assert!(!io.display_chan.is_open());
    }

    #[test]
    fn session_io_hands_out_a_display_request_channel() {
        let cfg = SessionCfg {
            width: 1024,
            height: 768,
            pixel_format: PixelFormat::BgrA32,
            enable_server_pointer: false,
            pointer_software_rendering: false,
        };
        let (handle, mut io) = session_io(&cfg, NetMetrics::new(), CancellationToken::new());
        let req = DisplayReq {
            width: 1280,
            height: 800,
            dpi: 96,
        };
        assert!(handle.display.try_send(req).is_ok());
        assert_eq!(io.display.try_recv().unwrap(), req);
        // 通道状态由调用方从 Connected 填进来，默认是未打开。
        assert!(!io.display_chan.is_open());
    }

    #[test]
    fn display_request_queue_is_bounded() {
        let cfg = SessionCfg {
            width: 800,
            height: 600,
            pixel_format: PixelFormat::BgrA32,
            enable_server_pointer: false,
            pointer_software_rendering: false,
        };
        let (handle, _io) = session_io(&cfg, NetMetrics::new(), CancellationToken::new());
        let req = DisplayReq {
            width: 1920,
            height: 1080,
            dpi: 144,
        };
        for i in 0..DISPLAY_QUEUE {
            assert!(handle.display.try_send(req).is_ok(), "第 {i} 条应当入队");
        }
        assert!(
            handle.display.try_send(req).is_err(),
            "队列满要直接失败，不能阻塞 UI 线程"
        );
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

    #[derive(Default)]
    struct TapLog {
        frames: usize,
        rects: Vec<InclusiveRectangle>,
        seen_size: (u16, u16),
    }

    struct CountingTap {
        log: Arc<Mutex<TapLog>>,
    }

    impl FrameTap for CountingTap {
        fn on_frame(&mut self, image: &DecodedImage, rect: &InclusiveRectangle) {
            let mut log = self.log.lock().unwrap();
            log.frames += 1;
            log.rects.push(rect.clone());
            log.seen_size = (image.width(), image.height());
        }
    }

    #[test]
    fn tap_only_fires_for_graphics_updates() {
        let cfg = SessionCfg {
            width: 640,
            height: 480,
            pixel_format: PixelFormat::BgrA32,
            enable_server_pointer: false,
            pointer_software_rendering: false,
        };
        let image = DecodedImage::new(cfg.pixel_format, cfg.width, cfg.height);
        let rect = InclusiveRectangle {
            left: 4,
            top: 8,
            right: 11,
            bottom: 15,
        };
        let outputs = vec![
            ActiveStageOutput::PointerHidden,
            ActiveStageOutput::GraphicsUpdate(rect.clone()),
            ActiveStageOutput::PointerDefault,
        ];

        let log = Arc::new(Mutex::new(TapLog::default()));
        let mut tap: Option<Box<dyn FrameTap + Send>> =
            Some(Box::new(CountingTap { log: log.clone() }));
        tap_frames(&mut tap, &image, &outputs);
        assert_eq!(
            log.lock().unwrap().frames,
            1,
            "only GraphicsUpdate reaches the tap"
        );
        assert_eq!(log.lock().unwrap().rects, vec![rect]);
        assert_eq!(log.lock().unwrap().seen_size, (640, 480));
    }

    #[test]
    fn tap_frames_is_a_noop_without_a_tap() {
        let image = DecodedImage::new(PixelFormat::BgrA32, 8, 8);
        let outputs = vec![ActiveStageOutput::GraphicsUpdate(InclusiveRectangle {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        })];
        let mut tap: Option<Box<dyn FrameTap + Send>> = None;
        tap_frames(&mut tap, &image, &outputs);
        assert!(tap.is_none());
    }
}
