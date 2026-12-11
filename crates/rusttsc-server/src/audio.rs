//! 音频重定向（RDPSND）：格式协商 + 可选本机回放。
//!
//! 本模块只做协商（服务端广告 PCM 格式、选择客户端也支持的格式）与统计；
//! 服务端没有音频采集源（WASAPI loopback 未实现，见 GAPS.md），因此默认不产生波形数据。
//! 本机回放能力（waveOut）由 `play_pcm` 提供，供自检与后续音源接入。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ironrdp::rdpsnd::pdu::{AudioFormat, WaveFormat};
use ironrdp::rdpsnd::server::NegotiatedFormat;
use ironrdp_server::{RdpsndServerHandler, ServerEvent, ServerEventSender, SoundServerFactory};
use tokio::sync::mpsc::UnboundedSender;
use tracing::{debug, info};

use crate::config::AudioCfg;

/// 音频统计。
#[derive(Debug, Default)]
pub struct AudioStats {
    /// 广告的格式数。
    pub formats: AtomicU64,
    /// 协商出的格式序号。
    pub selected: AtomicU64,
    /// 已发往客户端的波形块数。
    pub waves: AtomicU64,
}

type Sender = Arc<Mutex<Option<UnboundedSender<ServerEvent>>>>;

/// 音频工厂。
pub struct AudioFactory {
    cfg: AudioCfg,
    sender: Sender,
    stats: Arc<AudioStats>,
}

impl AudioFactory {
    /// 新建。
    pub fn new(cfg: AudioCfg, stats: Arc<AudioStats>) -> Self {
        Self {
            cfg,
            sender: Arc::new(Mutex::new(None)),
            stats,
        }
    }

    /// 统计句柄。
    pub fn stats(&self) -> Arc<AudioStats> {
        Arc::clone(&self.stats)
    }

    /// 绑定事件发送端（内部可变，多个连接共用一个工厂实例）。
    pub fn attach_sender(&self, sender: UnboundedSender<ServerEvent>) {
        if let Ok(mut g) = self.sender.lock() {
            *g = Some(sender);
        }
    }
}

impl ServerEventSender for AudioFactory {
    fn set_sender(&mut self, sender: UnboundedSender<ServerEvent>) {
        self.attach_sender(sender);
    }
}

impl SoundServerFactory for AudioFactory {
    fn build_backend(&self) -> Box<dyn RdpsndServerHandler> {
        Box::new(SoundHandler::new(self.cfg.clone(), Arc::clone(&self.stats)))
    }
}

/// 服务端音频处理器。
#[derive(Debug)]
pub struct SoundHandler {
    cfg: AudioCfg,
    formats: Vec<AudioFormat>,
    stats: Arc<AudioStats>,
    /// 已选定格式的 (采样率, 声道数)。
    chosen: Option<(u32, u16)>,
}

impl SoundHandler {
    /// 按配置构造广告格式。
    pub fn new(cfg: AudioCfg, stats: Arc<AudioStats>) -> Self {
        let block = crate::audio::block_align(&cfg);
        let byte_rate = crate::audio::byte_rate(&cfg);
        let formats = vec![
            AudioFormat {
                format: WaveFormat::PCM,
                n_channels: cfg.channels,
                n_samples_per_sec: cfg.sample_rate,
                n_avg_bytes_per_sec: byte_rate,
                n_block_align: block,
                bits_per_sample: 16,
                data: None,
            },
            AudioFormat {
                format: WaveFormat::PCM,
                n_channels: 1,
                n_samples_per_sec: 22050,
                n_avg_bytes_per_sec: 22050 * 2,
                n_block_align: 2,
                bits_per_sample: 16,
                data: None,
            },
        ];
        stats.formats.store(formats.len() as u64, Ordering::Relaxed);
        Self {
            cfg,
            formats,
            stats,
            chosen: None,
        }
    }

    /// 已选格式。
    pub fn chosen(&self) -> Option<(u32, u16)> {
        self.chosen
    }

    /// 配置。
    pub fn cfg(&self) -> &AudioCfg {
        &self.cfg
    }
}

/// 采样块大小。
pub fn block_align(cfg: &AudioCfg) -> u16 {
    cfg.channels * 2
}

/// 每秒字节数。
pub fn byte_rate(cfg: &AudioCfg) -> u32 {
    cfg.sample_rate * u32::from(block_align(cfg))
}

/// 本机回放一段 PCM。
pub fn play_pcm(pcm: &[u8], sample_rate: u32, channels: u16) -> crate::Result<()> {
    #[cfg(windows)]
    {
        crate::win::audio_win::play_pcm(pcm, sample_rate, channels, 16)
    }
    #[cfg(not(windows))]
    {
        let _ = (pcm, sample_rate, channels);
        Err(crate::ServerError::Unsupported(
            "audio playback requires Windows".into(),
        ))
    }
}

impl RdpsndServerHandler for SoundHandler {
    fn get_formats(&self) -> &[AudioFormat] {
        &self.formats
    }

    fn choose_format<'a>(
        &mut self,
        common: &'a [NegotiatedFormat],
    ) -> Option<&'a NegotiatedFormat> {
        // 服务端按 pcm/44.1k/2ch 优先，这里就是广告顺序的第一个共同格式。
        let picked = common.first();
        if let Some(f) = picked {
            info!(
                format = ?f.format().format,
                sample_rate = f.format().n_samples_per_sec,
                channels = f.format().n_channels,
                "rdpsnd format negotiated"
            );
        }
        picked
    }

    fn start(
        &mut self,
        format: &NegotiatedFormat,
    ) -> core::result::Result<(), Box<dyn ironrdp::rdpsnd::server::RdpsndError>> {
        self.chosen = Some((
            format.format().n_samples_per_sec,
            format.format().n_channels,
        ));
        self.stats.selected.store(1, Ordering::Relaxed);
        debug!("rdpsnd stream start");
        Ok(())
    }

    fn stop(&mut self) {
        self.chosen = None;
        debug!("rdpsnd stream stop");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advertises_pcm_formats() {
        let cfg = AudioCfg {
            enabled: true,
            ..AudioCfg::default()
        };
        let h = SoundHandler::new(cfg, Arc::new(AudioStats::default()));
        let f = h.get_formats();
        assert_eq!(f.len(), 2);
        assert_eq!(f[0].format, WaveFormat::PCM);
        assert_eq!(f[0].n_block_align, 4);
        assert_eq!(f[0].n_avg_bytes_per_sec, 176_400);
    }

    #[test]
    fn byte_rate_matches_block_align() {
        let cfg = AudioCfg::default();
        assert_eq!(block_align(&cfg), 4);
        assert_eq!(byte_rate(&cfg), cfg.sample_rate * 4);
    }
}
