//! 其它目标（wasm 等）：全部能力退回占位实现，保证能编译。

use crate::audio::{AudioOut, NullAudio};
use crate::clip::Clipboard;
use crate::disp::DisplayEnum;
use crate::power::PowerSave;
use crate::secret::{MemStore, SecureStore};

/// 进程内文本剪贴板。
pub fn clipboard() -> Box<dyn Clipboard> {
    Box::new(crate::stub::MemClip::new())
}

/// 不支持枚举显示器。
pub fn displays() -> Box<dyn DisplayEnum> {
    Box::new(crate::stub::NoDisp)
}

/// 空音频输出。
pub fn audio_out() -> Box<dyn AudioOut> {
    Box::new(NullAudio::default())
}

/// 内存凭据表。
pub fn secure_store() -> Box<dyn SecureStore> {
    Box::new(MemStore::new())
}

/// 不支持抑制休眠。
pub fn power_save() -> Box<dyn PowerSave> {
    Box::new(crate::stub::NoPower)
}

/// 无 DPI 概念。
pub fn init_dpi_awareness() {}
