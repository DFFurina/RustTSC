//! 输入注入：把客户端键鼠事件投到本机会话，并立刻唤醒采集。
//!
//! 客户端坐标是「协商后的桌面尺寸」，注入要送回「物理屏幕尺寸」，
//! 所以这里保存一组换算比例（见 [`InputMapper`]）。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use ironrdp_server::{KeyboardEvent, MouseEvent, RdpServerInputHandler};
use rusttsc_common::Size;

use crate::capture::Hub;

/// 输入统计。
#[derive(Debug, Default)]
pub struct InputStats {
    /// 键盘事件数。
    pub keys: AtomicU64,
    /// 鼠标事件数。
    pub mouse: AtomicU64,
    /// 最后一次输入的时间戳（毫秒，unix epoch）。
    pub last_input_ms: AtomicU64,
    /// 注入失败次数。
    pub failed: AtomicU64,
}

impl InputStats {
    /// 标记一次输入发生。
    pub fn touch(&self) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        self.last_input_ms.store(now, Ordering::Relaxed);
    }

    /// 距上次输入的空闲毫秒数；从未输入过则返回 `None`。
    pub fn idle_ms(&self) -> Option<u64> {
        let last = self.last_input_ms.load(Ordering::Relaxed);
        if last == 0 {
            return None;
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        Some(now.saturating_sub(last))
    }
}

/// 坐标换算：客户端桌面坐标 → 物理屏幕坐标。
#[derive(Debug, Clone, Copy)]
pub struct InputMapper {
    /// 物理屏幕尺寸。
    pub screen: Size,
    /// 客户端看到的桌面尺寸。
    pub desktop: Size,
}

impl InputMapper {
    /// 新建换算器。
    pub fn new(screen: Size, desktop: Size) -> Self {
        Self { screen, desktop }
    }

    /// 换算一个坐标点。
    pub fn map(&self, x: u16, y: u16) -> (u16, u16) {
        if self.desktop.w == 0 || self.desktop.h == 0 {
            return (x, y);
        }
        let mx =
            (u32::from(x) * self.screen.w / self.desktop.w).min(self.screen.w.saturating_sub(1));
        let my =
            (u32::from(y) * self.screen.h / self.desktop.h).min(self.screen.h.saturating_sub(1));
        (mx as u16, my as u16)
    }
}

/// 输入处理器：注入 + 唤醒采集。
pub struct WinInput {
    mapper: Arc<std::sync::Mutex<InputMapper>>,
    hub: Option<Arc<Hub>>,
    stats: Arc<InputStats>,
    enabled: bool,
}

impl WinInput {
    /// 新建；`enabled=false` 时只统计不注入。
    pub fn new(
        mapper: Arc<std::sync::Mutex<InputMapper>>,
        hub: Option<Arc<Hub>>,
        stats: Arc<InputStats>,
        enabled: bool,
    ) -> Self {
        Self {
            mapper,
            hub,
            stats,
            enabled,
        }
    }

    fn map(&self, x: u16, y: u16) -> (u16, u16) {
        match self.mapper.lock() {
            Ok(m) => m.map(x, y),
            Err(_) => (x, y),
        }
    }

    fn wake(&self) {
        self.stats.touch();
        if let Some(hub) = &self.hub {
            hub.wake();
        }
    }
}

impl RdpServerInputHandler for WinInput {
    fn keyboard(&mut self, event: KeyboardEvent) {
        self.stats.keys.fetch_add(1, Ordering::Relaxed);
        self.wake();
        if !self.enabled {
            return;
        }
        if crate::input::inject_keyboard(&event).is_err() {
            self.stats.failed.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn mouse(&mut self, event: MouseEvent) {
        self.stats.mouse.fetch_add(1, Ordering::Relaxed);
        self.wake();
        if !self.enabled {
            return;
        }
        // 绝对坐标要换算回物理屏幕；相对坐标与滚轮原样透传。
        let mapped = match event {
            MouseEvent::Move { x, y } => {
                let (mx, my) = self.map(x, y);
                MouseEvent::Move { x: mx, y: my }
            }
            other => other,
        };
        if crate::input::inject_mouse(&mapped).is_err() {
            self.stats.failed.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// 注入一个键盘事件。
pub fn inject_keyboard(event: &KeyboardEvent) -> crate::Result<()> {
    #[cfg(windows)]
    {
        crate::win::input_win::send_keyboard(event)
    }
    #[cfg(not(windows))]
    {
        let _ = event;
        Err(crate::ServerError::Unsupported(
            "input injection requires Windows".into(),
        ))
    }
}

/// 注入一个鼠标事件。
pub fn inject_mouse(event: &MouseEvent) -> crate::Result<()> {
    #[cfg(windows)]
    {
        crate::win::input_win::send_mouse(event)
    }
    #[cfg(not(windows))]
    {
        let _ = event;
        Err(crate::ServerError::Unsupported(
            "input injection requires Windows".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapper_scales_client_to_screen() {
        let m = InputMapper::new(Size::new(1920, 1080), Size::new(960, 540));
        assert_eq!(m.map(0, 0), (0, 0));
        assert_eq!(m.map(960 - 1, 540 - 1), (1918, 1078));
    }

    #[test]
    fn mapper_identity_when_equal() {
        let m = InputMapper::new(Size::new(1024, 768), Size::new(1024, 768));
        assert_eq!(m.map(13, 42), (13, 42));
    }

    #[test]
    fn stats_track_idle() {
        let s = InputStats::default();
        assert!(s.idle_ms().is_none());
        s.touch();
        assert!(s.idle_ms().is_some());
    }
}
