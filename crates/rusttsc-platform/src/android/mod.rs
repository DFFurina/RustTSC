//! Android 平台实现：剪贴板要走 JNI，阶段 1 先给内存占位。

use crate::audio::{AudioOut, NullAudio};
use crate::clip::Clipboard;
use crate::disp::DisplayEnum;
use crate::power::PowerSave;
use crate::secret::{MemStore, SecureStore};

/// JNI 剪贴板未接入，先用进程内实现。
pub fn clipboard() -> Box<dyn Clipboard> {
    Box::new(crate::stub::MemClip::new())
}

/// Android 的屏幕参数由 android-activity 提供。
pub fn displays() -> Box<dyn DisplayEnum> {
    Box::new(crate::stub::NoDisp)
}

/// 阶段 3 接 AAudio / OpenSL ES。
pub fn audio_out() -> Box<dyn AudioOut> {
    Box::new(NullAudio::default())
}

/// Android Keystore 未接入。
pub fn secure_store() -> Box<dyn SecureStore> {
    Box::new(MemStore::new())
}

/// 用 FLAG_KEEP_SCREEN_ON 实现，需要 JNI。
pub fn power_save() -> Box<dyn PowerSave> {
    Box::new(crate::stub::NoPower)
}

/// Android 由系统按 densityDpi 缩放，这里不做事。
pub fn init_dpi_awareness() {}
