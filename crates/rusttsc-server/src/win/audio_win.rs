#![allow(unsafe_code)]
//! 原因：`waveOut*` 是 winmm 的 C 接口，需要 unsafe 调用与裸缓冲指针；
//! 这里只做同步回放（写一块、等播完、关闭），不常驻任何线程。

use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::{
    waveOutClose, waveOutOpen, waveOutPrepareHeader, waveOutUnprepareHeader, waveOutWrite,
    CALLBACK_NULL, HWAVEOUT, WAVEFORMATEX, WAVEHDR, WAVE_MAPPER, WHDR_DONE,
};

use crate::error::{Result, ServerError};

/// 同步回放一段 PCM（16 位）。
///
/// 调用会阻塞到播放完成或超时（按缓冲长度 + 1 秒估算）。
pub fn play_pcm(pcm: &[u8], sample_rate: u32, channels: u16, bits: u16) -> Result<()> {
    if pcm.is_empty() {
        return Ok(());
    }
    let block_align = channels * bits / 8;
    let fmt = WAVEFORMATEX {
        wFormatTag: 1,
        nChannels: channels,
        nSamplesPerSec: sample_rate,
        nAvgBytesPerSec: sample_rate * u32::from(block_align),
        nBlockAlign: block_align,
        wBitsPerSample: bits,
        cbSize: 0,
    };

    unsafe {
        let mut h: HWAVEOUT = HWAVEOUT::default();
        let r = waveOutOpen(Some(&mut h), WAVE_MAPPER, &fmt, None, None, CALLBACK_NULL);
        if r != 0 {
            return Err(ServerError::Audio(format!("waveOutOpen failed: {r}")));
        }
        let mut data = pcm.to_vec();
        let mut hdr = WAVEHDR {
            lpData: windows::core::PSTR(data.as_mut_ptr().cast()),
            dwBufferLength: data.len() as u32,
            ..Default::default()
        };
        let hdr_size = std::mem::size_of::<WAVEHDR>() as u32;
        if waveOutPrepareHeader(h, &mut hdr, hdr_size) != 0 {
            let _ = waveOutClose(h);
            return Err(ServerError::Audio("waveOutPrepareHeader failed".into()));
        }
        if waveOutWrite(h, &mut hdr, hdr_size) != 0 {
            let _ = waveOutUnprepareHeader(h, &mut hdr, hdr_size);
            let _ = waveOutClose(h);
            return Err(ServerError::Audio("waveOutWrite failed".into()));
        }

        let dur = Duration::from_millis(
            (data.len() as u64 * 1000
                / u64::from(sample_rate.max(1))
                / u64::from(block_align.max(1)))
                + 1000,
        );
        let deadline = Instant::now() + dur;
        // dwFlags 由驱动写内存，Rust 看不到写操作，用 loop + break 轮询。
        loop {
            if hdr.dwFlags & WHDR_DONE != 0 || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = waveOutUnprepareHeader(h, &mut hdr, hdr_size);
        let _ = waveOutClose(h);
    }
    Ok(())
}

/// 当前默认输出设备是否可用。
pub fn output_available(sample_rate: u32, channels: u16) -> bool {
    let block_align = channels * 2;
    let fmt = WAVEFORMATEX {
        wFormatTag: 1,
        nChannels: channels,
        nSamplesPerSec: sample_rate,
        nAvgBytesPerSec: sample_rate * u32::from(block_align),
        nBlockAlign: block_align,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    unsafe {
        let mut h: HWAVEOUT = HWAVEOUT::default();
        let r = waveOutOpen(Some(&mut h), WAVE_MAPPER, &fmt, None, None, CALLBACK_NULL);
        if r != 0 {
            return false;
        }
        let _ = waveOutClose(h);
        true
    }
}
