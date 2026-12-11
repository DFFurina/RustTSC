//! 防休眠 / 防息屏。远程桌面挂在前台时不能让本机先睡着。

use crate::PlatformError;

/// 电源抑制后端。
pub trait PowerSave: Send {
    /// 抑制休眠；`display` 为 true 时连屏幕也不许关。
    fn inhibit(&mut self, display: bool) -> Result<(), PlatformError>;
    /// 解除抑制。
    fn release(&mut self) -> Result<(), PlatformError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Noop;
    impl PowerSave for Noop {
        fn inhibit(&mut self, _display: bool) -> Result<(), PlatformError> {
            Ok(())
        }
        fn release(&mut self) -> Result<(), PlatformError> {
            Ok(())
        }
    }

    #[test]
    fn trait_is_object_safe() {
        let mut p: Box<dyn PowerSave> = Box::new(Noop);
        p.inhibit(true).expect("inhibit");
        p.release().expect("release");
    }
}
