//! MS-RDPEDISP（Display Update Virtual Channel Extension）编解码。
//!
//! 依据 `docs/proto/_raw/txt/MS-RDPEDISP.txt`（[MS-RDPEDISP] v20240423）：
//! - §2.2.1.1 `DISPLAYCONTROL_HEADER`
//! - §2.2.2.1 `DISPLAYCONTROL_CAPS_PDU`
//! - §2.2.2.2 `DISPLAYCONTROL_MONITOR_LAYOUT_PDU`
//! - §2.2.2.2.1 `DISPLAYCONTROL_MONITOR_LAYOUT`
//!
//! 整数字段一律小端、无对齐填充。

use crate::cursor::{Reader, Writer};
use crate::error::{PduError, Result};

/// §2.2.1.1 `Type`：`DISPLAYCONTROL_PDU_TYPE_CAPS`。
pub const PDU_TYPE_CAPS: u32 = 0x0000_0005;
/// §2.2.1.1 `Type`：`DISPLAYCONTROL_PDU_TYPE_MONITOR_LAYOUT`。
pub const PDU_TYPE_MONITOR_LAYOUT: u32 = 0x0000_0002;
/// `DISPLAYCONTROL_HEADER` 长度（`Type` + `Length`）。
pub const HEADER_LEN: usize = 8;
/// §2.2.2.2 `MonitorLayoutSize` 的固定值，也是单个 `MonitorLayout` 的字节数。
pub const MONITOR_LAYOUT_SIZE: usize = 40;
/// §2.2.2.2.1 `Flags`：`DISPLAYCONTROL_MONITOR_PRIMARY`。
pub const MONITOR_PRIMARY: u32 = 0x0000_0001;
/// §2.2.2.2.1 `Width` / `Height` 下限（像素）。
pub const SIDE_MIN: u32 = 200;
/// §2.2.2.2.1 `Width` / `Height` 上限（像素）。
pub const SIDE_MAX: u32 = 8192;
/// §2.2.2.2.1 `PhysicalWidth` / `PhysicalHeight` 有效区间下限（毫米）。
pub const PHYS_MIN_MM: u32 = 10;
/// §2.2.2.2.1 `PhysicalWidth` / `PhysicalHeight` 有效区间上限（毫米）。
pub const PHYS_MAX_MM: u32 = 10_000;
/// §2.2.2.2.1 `DesktopScaleFactor` 有效区间（百分比）。
pub const DESKTOP_SCALE_RANGE: core::ops::RangeInclusive<u32> = 100..=500;
/// §2.2.2.2.1 `DeviceScaleFactor` 的三个合法取值（百分比）。
pub const DEVICE_SCALES: [u32; 3] = [100, 140, 180];

/// §2.2.2.2.1 `DISPLAYCONTROL_MONITOR_LAYOUT`：单个显示器的描述，固定 40 字节。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MonitorLayout {
    /// `Flags`，`MONITOR_PRIMARY` 表示主显示器。
    pub flags: u32,
    /// `Left`：左上角 x 坐标。
    pub left: i32,
    /// `Top`：左上角 y 坐标。
    pub top: i32,
    /// `Width`：像素宽，偶数。
    pub width: u32,
    /// `Height`：像素高。
    pub height: u32,
    /// `PhysicalWidth`：物理宽（毫米）。
    pub phys_w: u32,
    /// `PhysicalHeight`：物理高（毫米）。
    pub phys_h: u32,
    /// `Orientation`：0 / 90 / 180 / 270。
    pub orientation: u32,
    /// `DesktopScaleFactor`：桌面缩放百分比。
    pub desktop_scale: u32,
    /// `DeviceScaleFactor`：设备缩放百分比。
    pub device_scale: u32,
}

impl MonitorLayout {
    /// 编码长度。
    pub const fn wire_len(&self) -> usize {
        MONITOR_LAYOUT_SIZE
    }

    /// 单个主显示器：`Flags` 置位、位置 (0,0)、横屏、缩放 100%/100%。
    pub fn primary(width: u32, height: u32) -> Self {
        Self {
            flags: MONITOR_PRIMARY,
            width,
            height,
            desktop_scale: 100,
            device_scale: 100,
            ..Self::default()
        }
    }

    /// 写 40 字节。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        w.u32le(self.flags)?;
        w.i32le(self.left)?;
        w.i32le(self.top)?;
        w.u32le(self.width)?;
        w.u32le(self.height)?;
        w.u32le(self.phys_w)?;
        w.u32le(self.phys_h)?;
        w.u32le(self.orientation)?;
        w.u32le(self.desktop_scale)?;
        w.u32le(self.device_scale)
    }

    /// 读 40 字节并按 §2.2.2.2.1 校验 `Width` / `Height`。
    pub fn parse(r: &mut Reader<'_>) -> Result<Self> {
        let flags = r.u32le()?;
        let left = r.i32le()?;
        let top = r.i32le()?;
        let width = r.u32le()?;
        let height = r.u32le()?;
        let phys_w = r.u32le()?;
        let phys_h = r.u32le()?;
        let orientation = r.u32le()?;
        let desktop_scale = r.u32le()?;
        let device_scale = r.u32le()?;
        if !(SIDE_MIN..=SIDE_MAX).contains(&width) {
            return Err(PduError::BadField("Width out of 200..=8192"));
        }
        if width % 2 != 0 {
            return Err(PduError::BadField("Width must be even"));
        }
        if !(SIDE_MIN..=SIDE_MAX).contains(&height) {
            return Err(PduError::BadField("Height out of 200..=8192"));
        }
        Ok(Self {
            flags,
            left,
            top,
            width,
            height,
            phys_w,
            phys_h,
            orientation,
            desktop_scale,
            device_scale,
        })
    }
}

/// 把期望像素尺寸夹进 §2.2.2.2.1 的合法范围，并把宽取偶。
pub fn fit_size(w: u32, h: u32) -> (u32, u32) {
    // 下限 200 是偶数，清最低位之后不会掉到区间外。
    (w.clamp(SIDE_MIN, SIDE_MAX) & !1, h.clamp(SIDE_MIN, SIDE_MAX))
}

/// 像素按 DPI 折算成毫米：`mm = px * 25.4 / dpi`，四舍五入。
///
/// 规范没给换算方式（§2.2.2.2.1 只写了单位与「越界即被忽略」），
/// 这里按显示器 DPI 折算，`dpi` 为 0 时按 96 处理。
pub fn mm_from_px(px: u32, dpi: u32) -> u32 {
    let dpi = if dpi == 0 { 96 } else { dpi };
    // 先放大成 px * 254 + dpi * 5，再除以 dpi * 10，等价于四舍五入。
    let num = u64::from(px) * 254 + u64::from(dpi) * 5;
    let v = num / (u64::from(dpi) * 10);
    u32::try_from(v).unwrap_or(u32::MAX)
}

/// 物理尺寸（毫米）；任一维落在有效区间外就返回 `None`（对端会忽略这两个字段）。
pub fn physical_mm(w_px: u32, h_px: u32, dpi: u32) -> Option<(u32, u32)> {
    let w = mm_from_px(w_px, dpi);
    let h = mm_from_px(h_px, dpi);
    if (PHYS_MIN_MM..=PHYS_MAX_MM).contains(&w) && (PHYS_MIN_MM..=PHYS_MAX_MM).contains(&h) {
        Some((w, h))
    } else {
        None
    }
}

/// §2.2.2.2 `DISPLAYCONTROL_MONITOR_LAYOUT_PDU`：客户端 → 服务端，请求改显示配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorLayoutPdu {
    /// `Monitors`：整套布局，改一个显示器也要把全部显示器写进来。
    pub monitors: Vec<MonitorLayout>,
}

impl MonitorLayoutPdu {
    /// 单显示器布局（`NumMonitors = 1`）。
    pub fn single(mon: MonitorLayout) -> Self {
        Self {
            monitors: vec![mon],
        }
    }

    /// 编码长度：`Header` + `MonitorLayoutSize` + `NumMonitors` + 每个 40 字节。
    ///
    /// 不是 `const fn`：`Vec::len` 在 const 上下文里要 Rust 1.87，本仓库 MSRV 是 1.85。
    pub fn wire_len(&self) -> usize {
        HEADER_LEN + 8 + self.monitors.len() * MONITOR_LAYOUT_SIZE
    }

    /// 写整条 PDU。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        let len = self.wire_len();
        w.u32le(PDU_TYPE_MONITOR_LAYOUT)?;
        w.u32le(u32::try_from(len).map_err(|_| PduError::BadLength(len))?)?;
        w.u32le(MONITOR_LAYOUT_SIZE as u32)?;
        w.u32le(u32::try_from(self.monitors.len()).map_err(|_| PduError::BadLength(len))?)?;
        for m in &self.monitors {
            m.write(w)?;
        }
        Ok(())
    }

    /// 读整条 PDU，校验 `Type`、`Length` 与 `MonitorLayoutSize`。
    pub fn parse(r: &mut Reader<'_>) -> Result<Self> {
        let kind = r.u32le()?;
        if kind != PDU_TYPE_MONITOR_LAYOUT {
            return Err(PduError::BadField("Type is not MONITOR_LAYOUT"));
        }
        let len = r.u32le()?;
        let item = r.u32le()?;
        if item as usize != MONITOR_LAYOUT_SIZE {
            return Err(PduError::BadField("MonitorLayoutSize is not 40"));
        }
        let n = r.u32le()?;
        if len as usize != HEADER_LEN + 8 + (n as usize) * MONITOR_LAYOUT_SIZE {
            return Err(PduError::BadLength(len as usize));
        }
        let mut monitors = Vec::with_capacity(n as usize);
        for _ in 0..n {
            monitors.push(MonitorLayout::parse(r)?);
        }
        Ok(Self { monitors })
    }
}

/// §2.2.2.1 `DISPLAYCONTROL_CAPS_PDU`：服务端 → 客户端，给出 `MonitorLayout` 的上限。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DisplayCaps {
    /// `MaxNumMonitors`。
    pub max_monitors: u32,
    /// `MaxMonitorAreaFactorA`。
    pub area_a: u32,
    /// `MaxMonitorAreaFactorB`。
    pub area_b: u32,
}

impl DisplayCaps {
    /// 编码长度：`Header` + 三个 `u32`。
    pub const fn wire_len(&self) -> usize {
        HEADER_LEN + 12
    }

    /// 写整条 PDU。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        w.u32le(PDU_TYPE_CAPS)?;
        w.u32le(self.wire_len() as u32)?;
        w.u32le(self.max_monitors)?;
        w.u32le(self.area_a)?;
        w.u32le(self.area_b)
    }

    /// 读整条 PDU，校验 `Type == PDU_TYPE_CAPS`。
    pub fn parse(r: &mut Reader<'_>) -> Result<Self> {
        let kind = r.u32le()?;
        if kind != PDU_TYPE_CAPS {
            return Err(PduError::BadField("Type is not CAPS"));
        }
        let _len = r.u32le()?;
        Ok(Self {
            max_monitors: r.u32le()?,
            area_a: r.u32le()?,
            area_b: r.u32le()?,
        })
    }

    /// §3.1.5.2 / §3.2.5.2：布局允许的最大面积（平方像素）= 显示器数 × A × B。
    pub const fn max_area(&self) -> u64 {
        self.area_a as u64 * self.area_b as u64 * self.max_monitors as u64
    }
}

/// 读 `DISPLAYCONTROL_HEADER`，返回 (`Type`, `Length`)。
pub fn peek_header(buf: &[u8]) -> Result<(u32, u32)> {
    let mut r = Reader::new(buf);
    Ok((r.u32le()?, r.u32le()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout_bytes(m: &MonitorLayout) -> Vec<u8> {
        let mut buf = vec![0u8; m.wire_len()];
        let mut w = Writer::new(&mut buf);
        m.write(&mut w).unwrap();
        buf
    }

    #[test]
    fn monitor_layout_is_forty_bytes_at_the_spec_offsets() {
        let m = MonitorLayout {
            flags: MONITOR_PRIMARY,
            left: 0,
            top: 0,
            width: 1920,
            height: 1080,
            phys_w: 508,
            phys_h: 286,
            orientation: 0,
            desktop_scale: 100,
            device_scale: 100,
        };
        let b = layout_bytes(&m);
        assert_eq!(b.len(), 40);
        assert_eq!(&b[0..4], &1u32.to_le_bytes(), "Flags");
        assert_eq!(&b[4..8], &0i32.to_le_bytes(), "Left");
        assert_eq!(&b[8..12], &0i32.to_le_bytes(), "Top");
        assert_eq!(&b[12..16], &1920u32.to_le_bytes(), "Width");
        assert_eq!(&b[16..20], &1080u32.to_le_bytes(), "Height");
        assert_eq!(&b[20..24], &508u32.to_le_bytes(), "PhysicalWidth");
        assert_eq!(&b[24..28], &286u32.to_le_bytes(), "PhysicalHeight");
        assert_eq!(&b[28..32], &0u32.to_le_bytes(), "Orientation");
        assert_eq!(&b[32..36], &100u32.to_le_bytes(), "DesktopScaleFactor");
        assert_eq!(&b[36..40], &100u32.to_le_bytes(), "DeviceScaleFactor");
    }

    #[test]
    fn monitor_layout_round_trips() {
        let m = MonitorLayout {
            flags: MONITOR_PRIMARY,
            left: -4,
            top: 7,
            width: 2048,
            height: 1152,
            phys_w: 540,
            phys_h: 303,
            orientation: 90,
            desktop_scale: 140,
            device_scale: 140,
        };
        let b = layout_bytes(&m);
        let mut r = Reader::new(&b);
        assert_eq!(MonitorLayout::parse(&mut r).unwrap(), m);
        assert!(r.is_empty());
    }

    #[test]
    fn layout_parse_rejects_out_of_range_and_odd_width() {
        let bad = |w: u32, h: u32| {
            let mut m = MonitorLayout::primary(1920, 1080);
            m.width = w;
            m.height = h;
            let b = layout_bytes(&m);
            MonitorLayout::parse(&mut Reader::new(&b))
        };
        assert!(bad(199, 1080).is_err(), "width below 200");
        assert!(bad(8193, 1080).is_err(), "width above 8192");
        assert!(bad(1921, 1080).is_err(), "odd width");
        assert!(bad(1920, 199).is_err(), "height below 200");
        assert!(bad(1920, 8193).is_err(), "height above 8192");
        assert!(bad(1920, 1080).is_ok());
    }

    #[test]
    fn layout_parse_reports_truncation() {
        let b = vec![0u8; 39];
        let err = MonitorLayout::parse(&mut Reader::new(&b)).unwrap_err();
        assert!(matches!(err, PduError::Truncated { .. }), "got {err:?}");
    }

    #[test]
    fn single_monitor_pdu_is_fifty_six_bytes() {
        let pdu = MonitorLayoutPdu::single(MonitorLayout::primary(1920, 1080));
        assert_eq!(pdu.wire_len(), 56);
        let mut buf = vec![0u8; pdu.wire_len()];
        let mut w = Writer::new(&mut buf);
        pdu.write(&mut w).unwrap();
        assert_eq!(w.finish(), 56);

        assert_eq!(&buf[0..4], &2u32.to_le_bytes(), "Type = MONITOR_LAYOUT");
        assert_eq!(&buf[4..8], &56u32.to_le_bytes(), "Length = 56");
        assert_eq!(&buf[8..12], &40u32.to_le_bytes(), "MonitorLayoutSize = 40");
        assert_eq!(&buf[12..16], &1u32.to_le_bytes(), "NumMonitors = 1");
        assert_eq!(&buf[16..20], &1u32.to_le_bytes(), "Flags = PRIMARY");
        assert_eq!(&buf[20..24], &0i32.to_le_bytes(), "Left = 0");
        assert_eq!(&buf[24..28], &0i32.to_le_bytes(), "Top = 0");
        assert_eq!(&buf[28..32], &1920u32.to_le_bytes(), "Width");
        assert_eq!(&buf[32..36], &1080u32.to_le_bytes(), "Height");
    }

    #[test]
    fn monitor_layout_pdu_round_trips() {
        let pdu = MonitorLayoutPdu::single(MonitorLayout::primary(1280, 800));
        let mut buf = vec![0u8; pdu.wire_len()];
        let mut w = Writer::new(&mut buf);
        pdu.write(&mut w).unwrap();

        let mut r = Reader::new(&buf);
        let back = MonitorLayoutPdu::parse(&mut r).unwrap();
        assert_eq!(back, pdu);
        assert_eq!(back.monitors.len(), 1);
        assert_eq!(back.monitors[0].width, 1280);
        assert_eq!(back.monitors[0].height, 800);
    }

    #[test]
    fn multi_monitor_pdu_round_trips() {
        let mk = |left, w| MonitorLayout {
            left,
            ..MonitorLayout::primary(w, 1080)
        };
        let mut second = mk(1920, 1920);
        second.flags = 0;
        let pdu = MonitorLayoutPdu {
            monitors: vec![mk(0, 1920), second],
        };
        assert_eq!(pdu.wire_len(), 16 + 80);
        let mut buf = vec![0u8; pdu.wire_len()];
        let mut w = Writer::new(&mut buf);
        pdu.write(&mut w).unwrap();
        assert_eq!(&buf[12..16], &2u32.to_le_bytes(), "NumMonitors = 2");
        let back = MonitorLayoutPdu::parse(&mut Reader::new(&buf)).unwrap();
        assert_eq!(back, pdu);
    }

    #[test]
    fn pdu_parse_rejects_a_wrong_type_or_size() {
        let pdu = MonitorLayoutPdu::single(MonitorLayout::primary(640, 480));
        let mut buf = vec![0u8; pdu.wire_len()];
        MonitorLayoutPdu::write(&pdu, &mut Writer::new(&mut buf)).unwrap();

        let mut caps_type = buf.clone();
        caps_type[0] = PDU_TYPE_CAPS as u8;
        assert!(MonitorLayoutPdu::parse(&mut Reader::new(&caps_type)).is_err());

        let mut bad_len = buf.clone();
        bad_len[4] = 99;
        assert!(MonitorLayoutPdu::parse(&mut Reader::new(&bad_len)).is_err());

        let mut bad_item = buf.clone();
        bad_item[8] = 39;
        assert!(MonitorLayoutPdu::parse(&mut Reader::new(&bad_item)).is_err());
    }

    #[test]
    fn caps_round_trip_and_max_area() {
        let caps = DisplayCaps {
            max_monitors: 4,
            area_a: 8192,
            area_b: 8192,
        };
        assert_eq!(caps.wire_len(), 20);
        let mut buf = vec![0u8; caps.wire_len()];
        let mut w = Writer::new(&mut buf);
        caps.write(&mut w).unwrap();
        assert_eq!(&buf[0..4], &5u32.to_le_bytes(), "Type = CAPS");
        assert_eq!(&buf[4..8], &20u32.to_le_bytes(), "Length = 20");
        assert_eq!(DisplayCaps::parse(&mut Reader::new(&buf)).unwrap(), caps);
        assert_eq!(caps.max_area(), 4 * 8192 * 8192);
        assert_eq!(DisplayCaps::default().max_area(), 0);
    }

    #[test]
    fn caps_parse_rejects_a_monitor_layout_pdu() {
        let pdu = MonitorLayoutPdu::single(MonitorLayout::primary(800, 600));
        let mut buf = vec![0u8; pdu.wire_len()];
        MonitorLayoutPdu::write(&pdu, &mut Writer::new(&mut buf)).unwrap();
        assert!(DisplayCaps::parse(&mut Reader::new(&buf)).is_err());
    }

    #[test]
    fn peek_header_reads_type_and_length() {
        let pdu = MonitorLayoutPdu::single(MonitorLayout::primary(800, 600));
        let mut buf = vec![0u8; pdu.wire_len()];
        MonitorLayoutPdu::write(&pdu, &mut Writer::new(&mut buf)).unwrap();
        assert_eq!(peek_header(&buf).unwrap(), (PDU_TYPE_MONITOR_LAYOUT, 56));
        assert!(peek_header(&buf[..4]).is_err());
    }

    #[test]
    fn fit_size_clamps_and_makes_the_width_even() {
        assert_eq!(fit_size(100, 5000), (200, 5000));
        assert_eq!(fit_size(1234, 9000), (1234, 8192));
        assert_eq!(fit_size(1921, 1080), (1920, 1080));
        assert_eq!(fit_size(201, 201), (200, 201));
        assert_eq!(fit_size(0, 0), (200, 200));
        assert_eq!(fit_size(8193, 8193), (8192, 8192));
    }

    #[test]
    fn physical_mm_follows_the_dpi() {
        // 96 DPI 下 1920 px 恰好 508 mm，1080 px 约 285.75 mm。
        assert_eq!(mm_from_px(1920, 96), 508);
        assert_eq!(mm_from_px(1080, 96), 286);
        // 144 DPI 下同样像素对应的物理尺寸小了 2/3。
        assert_eq!(mm_from_px(1920, 144), 339);
        // dpi 为 0 按 96 处理。
        assert_eq!(mm_from_px(1920, 0), mm_from_px(1920, 96));
        assert_eq!(physical_mm(1920, 1080, 96), Some((508, 286)));
        assert_eq!(physical_mm(200, 200, 96), Some((53, 53)), "最小边长也落在有效区间");
    }

    #[test]
    fn physical_mm_is_none_outside_the_valid_band() {
        // 极小尺寸折算出来低于 10 mm，对端会忽略，所以本地就别发。
        assert_eq!(physical_mm(20, 20, 96), None);
        assert_eq!(mm_from_px(20, 96), 5);
    }

    #[test]
    fn device_scales_match_the_spec() {
        assert_eq!(DEVICE_SCALES, [100, 140, 180]);
        assert!(DESKTOP_SCALE_RANGE.contains(&100));
        assert!(DESKTOP_SCALE_RANGE.contains(&500));
        assert!(!DESKTOP_SCALE_RANGE.contains(&501));
    }
}
