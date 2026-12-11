//! 各平台共用的空实现：某个能力还没接入时，保证上层能编译、能跑测试。
#![allow(dead_code)] // 部分平台只用到其中几个类型

use crate::clip::Clipboard;
use crate::disp::{DisplayEnum, MonitorInfo};
use crate::power::PowerSave;
use crate::PlatformError;

/// 进程内文本剪贴板，能力未接入前的占位。
#[derive(Default)]
pub struct MemClip {
    text: Option<String>,
    seq: u32,
}

impl MemClip {
    /// 空剪贴板。
    pub fn new() -> Self {
        Self::default()
    }
}

impl Clipboard for MemClip {
    fn get_text(&mut self) -> Result<Option<String>, PlatformError> {
        Ok(self.text.clone())
    }

    fn set_text(&mut self, s: &str) -> Result<(), PlatformError> {
        self.seq = self.seq.wrapping_add(1);
        self.text = Some(s.to_string());
        Ok(())
    }

    fn seq(&mut self) -> Result<u32, PlatformError> {
        Ok(self.seq)
    }
}

/// 不提供枚举能力的显示器后端。
pub struct NoDisp;

impl DisplayEnum for NoDisp {
    fn list(&mut self) -> Result<Vec<MonitorInfo>, PlatformError> {
        Err(PlatformError::Unsupported("display enumeration"))
    }
}

/// 不提供电源抑制的后端。
pub struct NoPower;

impl PowerSave for NoPower {
    fn inhibit(&mut self, _display: bool) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported("power save inhibit"))
    }

    fn release(&mut self) -> Result<(), PlatformError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mem_clip_roundtrip() {
        let mut c = MemClip::new();
        assert_eq!(c.get_text().expect("get"), None);
        c.set_text("hi").expect("set");
        assert_eq!(c.get_text().expect("get").as_deref(), Some("hi"));
        assert_eq!(c.seq().expect("seq"), 1);
    }
}
