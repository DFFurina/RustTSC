//! 本地显示器枚举。

use crate::PlatformError;

/// 一块显示器的物理像素矩形与 DPI。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MonitorInfo {
    /// 平台句柄或枚举序号，跨调用稳定。
    pub id: u64,
    /// 设备名，Windows 上是 `\\.\DISPLAY1`，其它平台是后端给出的名字。
    pub name: String,
    /// 虚拟桌面坐标（物理像素）。
    pub x: i32,
    /// 虚拟桌面坐标（物理像素）。
    pub y: i32,
    /// 宽（物理像素）。
    pub w: u32,
    /// 高（物理像素）。
    pub h: u32,
    /// 有效 DPI，96 表示 100%。
    pub dpi: u32,
    /// 是否主显示器。
    pub primary: bool,
}

impl MonitorInfo {
    /// 缩放比例，1.0 表示 100%。
    pub fn scale(&self) -> f32 {
        self.dpi as f32 / 96.0
    }

    /// 该显示器在虚拟桌面里的矩形。
    pub fn rect(&self) -> (i32, i32, i32, i32) {
        (
            self.x,
            self.y,
            self.x + self.w as i32,
            self.y + self.h as i32,
        )
    }
}

/// 显示器枚举后端。
pub trait DisplayEnum: Send {
    /// 列出全部显示器；顺序不保证，但 primary 一定唯一。
    fn list(&mut self) -> Result<Vec<MonitorInfo>, PlatformError>;
}

/// 兜底：拿不到平台信息时给一块 1920x1080@96dpi 的主屏，保证上层有东西可用。
pub fn fallback() -> MonitorInfo {
    MonitorInfo {
        id: 0,
        name: "primary".to_string(),
        x: 0,
        y: 0,
        w: 1920,
        h: 1080,
        dpi: 96,
        primary: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_and_rect() {
        let m = MonitorInfo {
            id: 1,
            name: "m".into(),
            x: -1920,
            y: 0,
            w: 1920,
            h: 1080,
            dpi: 144,
            primary: false,
        };
        assert_eq!(m.rect(), (-1920, 0, 0, 1080));
        assert!((m.scale() - 1.5).abs() < 1e-6);
    }
}
