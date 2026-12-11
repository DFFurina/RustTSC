//! Linux / macOS 平台实现：剪贴板走系统命令行工具，其余能力先用空实现。

mod clip;

use crate::audio::{AudioOut, NullAudio};
use crate::clip::Clipboard;
use crate::disp::DisplayEnum;
use crate::power::PowerSave;
use crate::secret::{MemStore, SecureStore};

/// pbcopy / wl-copy / xclip 自动选择。
pub fn clipboard() -> Box<dyn Clipboard> {
    Box::new(clip::CmdClip::new())
}

/// 交给 winit 的显示器信息，这里不重复实现。
pub fn displays() -> Box<dyn DisplayEnum> {
    Box::new(crate::stub::NoDisp)
}

/// 阶段 3 接 CoreAudio / ALSA-Pulse，当前空实现。
pub fn audio_out() -> Box<dyn AudioOut> {
    Box::new(NullAudio::default())
}

/// 平台钥匙串未接入，先用内存表。
pub fn secure_store() -> Box<dyn SecureStore> {
    Box::new(MemStore::new())
}

/// 阶段 3 接 systemd-inhibit / IOPMAssertion，当前空实现。
pub fn power_save() -> Box<dyn PowerSave> {
    Box::new(crate::stub::NoPower)
}

/// macOS 靠窗口属性，Linux 靠 winit 的 scale factor，这里不做事。
pub fn init_dpi_awareness() {}
