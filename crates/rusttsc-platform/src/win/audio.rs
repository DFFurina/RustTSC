//! Windows 音频输出桩：阶段 3 换成 WASAPI 共享模式。

use crate::audio::NullAudio;

/// 阶段 1/2 的空实现，接口先固定下来。
pub fn stub() -> NullAudio {
    NullAudio::default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::AudioOut;

    #[test]
    fn stub_writes_back() {
        let mut a = stub();
        a.open(crate::audio::AudioFormat::default()).expect("open");
        assert_eq!(a.write(&[1, 2, 3]).expect("write"), 3);
    }
}
