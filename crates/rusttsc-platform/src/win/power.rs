//! Windows 防休眠：SetThreadExecutionState。

use windows_sys::Win32::System::Power::{
    SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
};

use crate::power::PowerSave;
use crate::PlatformError;

/// 线程级执行状态后端。
#[derive(Default)]
pub struct WinPower {
    held: bool,
}

impl PowerSave for WinPower {
    fn inhibit(&mut self, display: bool) -> Result<(), PlatformError> {
        let mut f = ES_CONTINUOUS | ES_SYSTEM_REQUIRED;
        if display {
            f |= ES_DISPLAY_REQUIRED;
        }
        // SAFETY: 设置当前线程的执行状态，无副作用风险。
        if unsafe { SetThreadExecutionState(f) } == 0 {
            return Err(PlatformError::Os {
                code: 0,
                what: "SetThreadExecutionState",
            });
        }
        self.held = true;
        Ok(())
    }

    fn release(&mut self) -> Result<(), PlatformError> {
        if !self.held {
            return Ok(());
        }
        // SAFETY: 只传 ES_CONTINUOUS 表示清除之前的请求。
        if unsafe { SetThreadExecutionState(ES_CONTINUOUS) } == 0 {
            return Err(PlatformError::Os {
                code: 0,
                what: "SetThreadExecutionState",
            });
        }
        self.held = false;
        Ok(())
    }
}
