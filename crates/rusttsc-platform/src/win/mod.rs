//! Windows 平台实现。整棵子树是本仓库唯一允许 `unsafe` 的地方（Win32 FFI）。
#![allow(unsafe_code)]

mod audio;
mod clip;
mod disp;
mod power;
mod secret;

use crate::audio::AudioOut;
use crate::clip::Clipboard;
use crate::disp::DisplayEnum;
use crate::power::PowerSave;
use crate::secret::SecureStore;

/// CF_UNICODETEXT 剪贴板实现。
pub fn clipboard() -> Box<dyn Clipboard> {
    Box::new(clip::WinClip::new())
}

/// EnumDisplayMonitors 显示器枚举。
pub fn displays() -> Box<dyn DisplayEnum> {
    Box::new(disp::WinDisp)
}

/// 阶段 3 接 WASAPI，当前是空实现。
pub fn audio_out() -> Box<dyn AudioOut> {
    Box::new(audio::stub())
}

/// 默认内存实现；开 `disk-store` 后走 DPAPI 落盘。
pub fn secure_store() -> Box<dyn SecureStore> {
    secret::new_store()
}

/// SetThreadExecutionState 抑制休眠。
pub fn power_save() -> Box<dyn PowerSave> {
    Box::new(power::WinPower::default())
}

/// SetProcessDpiAwarenessContext 打开 per-monitor v2。
pub fn init_dpi_awareness() {
    disp::set_dpi_v2();
}
