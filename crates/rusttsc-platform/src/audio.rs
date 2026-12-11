//! 音频输出：接服务端音频重定向的 PCM。

use crate::PlatformError;

/// PCM 格式。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioFormat {
    /// 采样率。
    pub rate: u32,
    /// 声道数。
    pub ch: u16,
    /// 位深，当前只定义 16。
    pub bits: u16,
}

impl Default for AudioFormat {
    fn default() -> Self {
        Self {
            rate: 44100,
            ch: 2,
            bits: 16,
        }
    }
}

/// 音频输出后端。阶段 3 才真正接 WASAPI/CoreAudio/ALSA，此阶段只有空实现。
pub trait AudioOut: Send {
    /// 打开设备并设定格式。
    fn open(&mut self, fmt: AudioFormat) -> Result<(), PlatformError>;

    /// 写一段交错的 i16 PCM；返回已接受的样本数。
    fn write(&mut self, pcm: &[i16]) -> Result<usize, PlatformError>;

    /// 当前设备缓冲里的样本数，用于自适应丢帧。
    fn buffered(&self) -> usize {
        0
    }

    /// 关闭设备。
    fn close(&mut self);
}

/// 空实现：接受数据但不出声，用于无声卡环境与测试。
#[derive(Default)]
pub struct NullAudio {
    fmt: Option<AudioFormat>,
}

impl AudioOut for NullAudio {
    fn open(&mut self, fmt: AudioFormat) -> Result<(), PlatformError> {
        self.fmt = Some(fmt);
        Ok(())
    }

    fn write(&mut self, pcm: &[i16]) -> Result<usize, PlatformError> {
        Ok(pcm.len())
    }

    fn close(&mut self) {
        self.fmt = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_audio_accepts() {
        let mut a = NullAudio::default();
        a.open(AudioFormat::default()).expect("open");
        assert_eq!(a.write(&[0; 32]).expect("write"), 32);
        a.close();
    }
}
