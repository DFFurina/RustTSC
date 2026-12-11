//! 平台层：把剪贴板、显示器枚举、音频输出、凭据保管、防休眠收敛成一组 trait。
//!
//! 用法：`let mut cb = rusttsc_platform::clipboard(); cb.set_text("hi")?;`
//! 每个平台只在本 crate 里出现 `#[cfg(target_os)]`，上层不感知。

mod err;
mod stub;

pub mod audio;
pub mod clip;
pub mod disp;
pub mod power;
pub mod secret;

#[cfg(windows)]
mod win;

#[cfg(target_os = "android")]
mod android;

#[cfg(all(unix, not(target_os = "android")))]
mod unix;

#[cfg(not(any(windows, unix)))]
mod other;

#[cfg(target_os = "android")]
use android as plat;
#[cfg(not(any(windows, unix)))]
use other as plat;
#[cfg(all(unix, not(target_os = "android")))]
use unix as plat;
#[cfg(windows)]
use win as plat;

pub use err::PlatformError;

/// 取当前平台的剪贴板实现。
pub fn clipboard() -> Box<dyn clip::Clipboard> {
    plat::clipboard()
}

/// 取当前平台的显示器枚举实现。
pub fn displays() -> Box<dyn disp::DisplayEnum> {
    plat::displays()
}

/// 取当前平台的音频输出实现。
pub fn audio_out() -> Box<dyn audio::AudioOut> {
    plat::audio_out()
}

/// 取当前平台的凭据保管实现。
pub fn secure_store() -> Box<dyn secret::SecureStore> {
    plat::secure_store()
}

/// 取当前平台的防休眠实现。
pub fn power_save() -> Box<dyn power::PowerSave> {
    plat::power_save()
}

/// 让当前进程进入 per-monitor DPI v2 感知，需在创建窗口前调用。
/// 非 Windows 平台是空操作。
pub fn init_dpi_awareness() {
    plat::init_dpi_awareness();
}

#[cfg(test)]
mod tests {
    use super::secret::SecureStore;
    use super::*;
    use std::sync::{Mutex, MutexGuard, OnceLock};

    /// 串行化会碰真实 Win32 全局状态的测试。
    ///
    /// 剪贴板是**全进程共享**的：`factories_build` 与
    /// `windows_clipboard_text_roundtrip` 都会做 EmptyClipboard + SetClipboardData
    /// 与 GetClipboardData。测试默认并发跑，两个线程同时持有并移交同一个全局块就会
    /// 破坏堆——CI 上表现为 `STATUS_HEAP_CORRUPTION` 把整个测试进程带走，本机因为
    /// 调度不同一直没复现。
    fn win32_lock() -> MutexGuard<'static, ()> {
        static L: OnceLock<Mutex<()>> = OnceLock::new();
        L.get_or_init(|| Mutex::new(()))
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn factories_build() {
        let _g = win32_lock();
        let mut cb = clipboard();
        let _ = cb.set_text("rusttsc");
        let _ = cb.get_text();
        let mut d = displays();
        let mons = d.list().unwrap_or_default();
        for m in &mons {
            assert!(m.w > 0 && m.h > 0);
        }
        let mut s = secure_store();
        s.put("k", b"v").expect("put");
        assert_eq!(s.get("k").expect("get").as_deref(), Some(&b"v"[..]));
        s.del("k").expect("del");
        let mut p = power_save();
        let _ = p.inhibit(false);
        let _ = p.release();
    }

    #[test]
    fn mem_store_roundtrip() {
        let mut s = secret::MemStore::new();
        assert!(s.get("none").expect("get").is_none());
        s.put("a", b"123").expect("put");
        s.put("a", b"456").expect("put");
        assert_eq!(s.get("a").expect("get").as_deref(), Some(&b"456"[..]));
        assert_eq!(s.len(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn windows_monitors_are_real() {
        let _g = win32_lock();
        let mon = displays().list().expect("enum monitors");
        println!("monitors = {mon:?}");
        assert!(!mon.is_empty());
        assert_eq!(mon.iter().filter(|m| m.primary).count(), 1);
        assert!(mon.iter().all(|m| m.dpi >= 96));
    }

    #[cfg(windows)]
    #[test]
    fn windows_clipboard_text_roundtrip() {
        let _g = win32_lock();
        let mut cb = clipboard();
        let unique = format!("rusttsc-clip-{}", std::process::id());
        cb.set_text(&unique).expect("set text");
        assert_eq!(cb.get_text().expect("get text").as_deref(), Some(&*unique));
        assert!(cb.seq().expect("seq") > 0);
    }
}
