//! 剪贴板重定向（CLIPRDR）：文本双向同步。
//!
//! 只接 CF_UNICODETEXT。位图与文件列表未实现（见 GAPS.md），配置默认也关着，
//! 免得给客户端广告一个做不到的格式。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ironrdp::cliprdr::backend::{ClipboardMessage, CliprdrBackend, CliprdrBackendFactory};
use ironrdp::cliprdr::pdu::{
    ClipboardFormat, ClipboardFormatId, ClipboardGeneralCapabilityFlags, FileContentsRequest,
    FileContentsResponse, FileDescriptor, FormatDataRequest, FormatDataResponse, LockDataId,
    OwnedFormatDataResponse,
};
use ironrdp_server::{CliprdrServerFactory, ServerEvent, ServerEventSender};
use tokio::sync::mpsc::UnboundedSender;
use tracing::{debug, warn};

use crate::config::ClipCfg;

/// 剪贴板统计。
#[derive(Debug, Default)]
pub struct ClipStats {
    /// 服务端 → 客户端 的文本次数。
    pub sent: AtomicU64,
    /// 客户端 → 服务端 的文本次数。
    pub received: AtomicU64,
    /// 未实现的格式请求次数。
    pub unsupported: AtomicU64,
}

/// 剪贴板事件发送端（由 RdpServer 注入）。
type Sender = Arc<Mutex<Option<UnboundedSender<ServerEvent>>>>;

/// 剪贴板工厂。
pub struct ClipFactory {
    cfg: ClipCfg,
    sender: Sender,
    stats: Arc<ClipStats>,
}

impl ClipFactory {
    /// 新建。
    pub fn new(cfg: ClipCfg, stats: Arc<ClipStats>) -> Self {
        Self {
            cfg,
            sender: Arc::new(Mutex::new(None)),
            stats,
        }
    }

    /// 统计句柄。
    pub fn stats(&self) -> Arc<ClipStats> {
        Arc::clone(&self.stats)
    }

    /// 绑定事件发送端（内部可变，多个连接共用一个工厂实例）。
    pub fn attach_sender(&self, sender: UnboundedSender<ServerEvent>) {
        if let Ok(mut g) = self.sender.lock() {
            *g = Some(sender);
        }
    }
}

impl ServerEventSender for ClipFactory {
    fn set_sender(&mut self, sender: UnboundedSender<ServerEvent>) {
        self.attach_sender(sender);
    }
}

impl CliprdrBackendFactory for ClipFactory {
    fn build_cliprdr_backend(&self) -> Box<dyn CliprdrBackend> {
        Box::new(ClipBackend {
            text: self.cfg.text,
            enabled: self.cfg.enabled,
            sender: Arc::clone(&self.sender),
            stats: Arc::clone(&self.stats),
            remote_formats: Vec::new(),
            pending_text: false,
        })
    }
}

impl CliprdrServerFactory for ClipFactory {}

/// 文本剪贴板后端。
#[derive(Debug)]
pub struct ClipBackend {
    enabled: bool,
    text: bool,
    sender: Sender,
    stats: Arc<ClipStats>,
    remote_formats: Vec<ClipboardFormat>,
    pending_text: bool,
}

impl ClipBackend {
    fn emit(&self, message: ClipboardMessage) {
        let Ok(g) = self.sender.lock() else { return };
        let Some(tx) = g.as_ref() else {
            debug!("clipboard sender not attached yet");
            return;
        };
        if let Err(e) = tx.send(ServerEvent::Clipboard(message)) {
            warn!(error = %e, "clipboard event send failed");
        }
    }

    fn text_format() -> ClipboardFormat {
        ClipboardFormat::new(ClipboardFormatId::CF_UNICODETEXT)
    }
}

impl ironrdp::core::AsAny for ClipBackend {
    fn as_any(&self) -> &dyn core::any::Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn core::any::Any {
        self
    }
}

impl CliprdrBackend for ClipBackend {
    fn temporary_directory(&self) -> &str {
        // 只有文件列表传输会用它；当前未实现文件列表。
        "C:\\Windows\\Temp"
    }

    fn client_capabilities(&self) -> ClipboardGeneralCapabilityFlags {
        ClipboardGeneralCapabilityFlags::empty()
    }

    fn on_ready(&mut self) {
        if self.enabled && self.text {
            self.on_request_format_list();
        }
    }

    fn on_request_format_list(&mut self) {
        if !(self.enabled && self.text) {
            return;
        }
        let formats = crate::clip::local_formats();
        if formats.is_empty() {
            return;
        }
        self.emit(ClipboardMessage::SendInitiateCopy(formats));
    }

    fn on_process_negotiated_capabilities(
        &mut self,
        _capabilities: ClipboardGeneralCapabilityFlags,
    ) {
        debug!("cliprdr capabilities negotiated");
    }

    fn on_remote_copy(&mut self, available_formats: &[ClipboardFormat]) {
        self.remote_formats = available_formats.to_vec();
        if !(self.enabled && self.text) {
            return;
        }
        if available_formats
            .iter()
            .any(|f| f.id == ClipboardFormatId::CF_UNICODETEXT)
        {
            self.emit(ClipboardMessage::SendInitiatePaste(
                ClipboardFormatId::CF_UNICODETEXT,
            ));
            self.pending_text = true;
            self.stats.received.fetch_add(1, Ordering::Relaxed);
        } else {
            self.stats.unsupported.fetch_add(1, Ordering::Relaxed);
            debug!("remote clipboard has no unicode text format");
        }
    }

    fn on_format_data_request(&mut self, request: FormatDataRequest) {
        if request.format != ClipboardFormatId::CF_UNICODETEXT || !(self.enabled && self.text) {
            self.stats.unsupported.fetch_add(1, Ordering::Relaxed);
            self.emit(ClipboardMessage::SendFormatData(
                OwnedFormatDataResponse::new_error(),
            ));
            return;
        }
        match crate::clip::read_text() {
            Ok(Some(text)) => {
                let data: Vec<u8> = text
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .flat_map(u16::to_le_bytes)
                    .collect();
                self.stats.sent.fetch_add(1, Ordering::Relaxed);
                self.emit(ClipboardMessage::SendFormatData(
                    OwnedFormatDataResponse::new_data(data),
                ));
            }
            Ok(None) => {
                self.emit(ClipboardMessage::SendFormatData(
                    OwnedFormatDataResponse::new_error(),
                ));
            }
            Err(e) => {
                warn!(error = %e, "read local clipboard failed");
                self.emit(ClipboardMessage::SendFormatData(
                    OwnedFormatDataResponse::new_error(),
                ));
            }
        }
    }

    fn on_format_data_response(&mut self, response: FormatDataResponse<'_>) {
        if !self.pending_text || !(self.enabled && self.text) {
            return;
        }
        self.pending_text = false;
        if response.is_error() {
            debug!("remote returned clipboard error");
            return;
        }
        let units: Vec<u16> = response
            .data()
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|u| *u != 0)
            .collect();
        let text = String::from_utf16_lossy(&units);
        if let Err(e) = crate::clip::write_text(&text) {
            warn!(error = %e, "write local clipboard failed");
        }
    }

    fn on_file_contents_request(&mut self, _request: FileContentsRequest) {
        self.stats.unsupported.fetch_add(1, Ordering::Relaxed);
    }

    fn on_file_contents_response(&mut self, _response: FileContentsResponse<'_>) {
        self.stats.unsupported.fetch_add(1, Ordering::Relaxed);
    }

    fn on_lock(&mut self, _data_id: LockDataId) {}

    fn on_unlock(&mut self, _data_id: LockDataId) {}

    fn on_remote_file_list(&mut self, _files: &[FileDescriptor], _clip_data_id: Option<u32>) {
        self.stats.unsupported.fetch_add(1, Ordering::Relaxed);
    }
}

/// 本机剪贴板当前支持的重定向格式。
pub fn local_formats() -> Vec<ClipboardFormat> {
    vec![ClipBackend::text_format()]
}

/// 读本机剪贴板文本。
pub fn read_text() -> crate::Result<Option<String>> {
    #[cfg(windows)]
    {
        crate::win::clip_win::read_text()
    }
    #[cfg(not(windows))]
    {
        Ok(None)
    }
}

/// 写本机剪贴板文本。
pub fn write_text(text: &str) -> crate::Result<()> {
    #[cfg(windows)]
    {
        crate::win::clip_win::write_text(text)
    }
    #[cfg(not(windows))]
    {
        let _ = text;
        Err(crate::ServerError::Unsupported(
            "clipboard requires Windows".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_formats_is_text() {
        let f = local_formats();
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].id, ClipboardFormatId::CF_UNICODETEXT);
    }

    #[test]
    fn utf16_encoding_has_terminator() {
        let text = "hi";
        let data: Vec<u8> = text
            .encode_utf16()
            .chain(std::iter::once(0))
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(data.len(), 6);
        assert_eq!(u16::from_le_bytes([data[0], data[1]]), b'h' as u16);
        assert_eq!(u16::from_le_bytes([data[4], data[5]]), 0);
    }

    #[test]
    fn backend_without_sender_does_not_panic() {
        let mut b = ClipBackend {
            enabled: true,
            text: true,
            sender: Arc::new(Mutex::new(None)),
            stats: Arc::new(ClipStats::default()),
            remote_formats: Vec::new(),
            pending_text: false,
        };
        b.on_request_format_list();
        b.on_remote_copy(&[ClipboardFormat::new(ClipboardFormatId::CF_HDROP)]);
        assert_eq!(b.stats.unsupported.load(Ordering::Relaxed), 1);
    }
}
