//! GCC 会议创建数据：TS_UD_HEADER 与各 Client/Server Data 块。
//! 参考 MS-RDPBCGR 2.2.1.3、2.2.1.4。

use crate::cursor::{Reader, Writer};
use crate::error::{PduError, Result};

/// GCC 用户数据块头。
pub const TS_UD_HEADER_LEN: usize = 4;

/// 用户数据块类型。
pub mod ud_type {
    /// 客户端核心数据。
    pub const CS_CORE: u16 = 0xC001;
    /// 客户端安全数据。
    pub const CS_SECURITY: u16 = 0xC002;
    /// 客户端网络数据。
    pub const CS_NET: u16 = 0xC003;
    /// 客户端集群数据。
    pub const CS_CLUSTER: u16 = 0xC004;
    /// 客户端显示器数据。
    pub const CS_MONITOR: u16 = 0xC005;
    /// 客户端消息通道数据。
    pub const CS_MCS_MSGCHANNEL: u16 = 0xC006;
    /// 客户端多传输通道数据。
    pub const CS_MULTITRANSPORT: u16 = 0xC00A;
    /// 客户端显示器扩展数据。
    pub const CS_MONITOR_EX: u16 = 0xC00B;
    /// 服务端核心数据。
    pub const SC_CORE: u16 = 0x0C01;
    /// 服务端安全数据。
    pub const SC_SECURITY: u16 = 0x0C02;
    /// 服务端网络数据。
    pub const SC_NET: u16 = 0x0C03;
    /// 服务端消息通道数据。
    pub const SC_MCS_MSGCHANNEL: u16 = 0x0C04;
    /// 服务端多传输通道数据。
    pub const SC_MULTITRANSPORT: u16 = 0x0C08;
}

/// TS_UD_HEADER：GCC 用户数据块头 4 字节。`length` 含本头。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TsUdHeader {
    /// 块类型。
    pub ty: u16,
    /// 块总长度（含 4 字节头）。
    pub length: u16,
}

impl TsUdHeader {
    /// 用法：`TsUdHeader::new(ud_type::CS_CORE, payload_len)`。
    pub const fn new(ty: u16, payload_len: usize) -> Self {
        Self {
            ty,
            length: (payload_len + TS_UD_HEADER_LEN) as u16,
        }
    }

    /// 解析。
    pub fn parse(r: &mut Reader<'_>) -> Result<Self> {
        let ty = r.u16le()?;
        let length = r.u16le()?;
        if (length as usize) < TS_UD_HEADER_LEN {
            return Err(PduError::BadLength(length as usize));
        }
        Ok(Self { ty, length })
    }

    /// 写入。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        w.u16le(self.ty)?;
        w.u16le(self.length)
    }

    /// 载荷长度。
    pub const fn payload_len(&self) -> usize {
        self.length as usize - TS_UD_HEADER_LEN
    }
}

/// 客户端支持的色深标志（TS_UD_CS_CORE::supportedColorDepths）。
pub mod color_support {
    /// 24bpp。
    pub const D24BPP: u16 = 0x0001;
    /// 16bpp。
    pub const D16BPP: u16 = 0x0002;
    /// 15bpp。
    pub const D15BPP: u16 = 0x0004;
    /// 32bpp。
    pub const D32BPP: u16 = 0x0008;
}

/// 早期能力标志（TS_UD_CS_CORE::earlyCapabilityFlags）。
pub mod early_cs {
    /// 支持 Set Error Info PDU。
    pub const SUPPORT_ERRINFO_PDU: u16 = 0x0001;
    /// 请求 32bpp 会话。
    pub const WANT_32BPP_SESSION: u16 = 0x0002;
    /// 支持 Server Status Info PDU。
    pub const SUPPORT_STATUSINFO_PDU: u16 = 0x0004;
    /// 支持大于 512 位的非对称密钥。
    pub const STRONG_ASYMMETRIC_KEYS: u16 = 0x0008;
    /// 支持相对鼠标。
    pub const RELATIVE_MOUSE_INPUT: u16 = 0x0010;
    /// connectionType 有效。
    pub const VALID_CONNECTION_TYPE: u16 = 0x0020;
    /// 支持 Monitor Layout PDU。
    pub const SUPPORT_MONITOR_LAYOUT_PDU: u16 = 0x0040;
    /// 支持网络特性自动探测。
    pub const SUPPORT_NETCHAR_AUTODETECT: u16 = 0x0080;
    /// 支持 EGFX。
    pub const SUPPORT_DYNVC_GFX_PROTOCOL: u16 = 0x0100;
    /// 支持动态时区。
    pub const SUPPORT_DYNAMIC_TIME_ZONE: u16 = 0x0200;
    /// 支持心跳。
    pub const SUPPORT_HEARTBEAT_PDU: u16 = 0x0400;
    /// 支持跳过通道加入。
    pub const SUPPORT_SKIP_CHANNELJOIN: u16 = 0x0800;
}

/// 服务端早期能力标志（TS_UD_SC_CORE::earlyCapabilityFlags）。
pub mod early_sc {
    /// 保留了 WIN 组合键。
    pub const EDGE_ACTIONS_SUPPORTED_V1: u32 = 0x0000_0001;
    /// 支持动态 DST。
    pub const DYNAMIC_DST_SUPPORTED: u32 = 0x0000_0002;
    /// 保留了另一组 WIN 组合键。
    pub const EDGE_ACTIONS_SUPPORTED_V2: u32 = 0x0000_0004;
    /// 支持跳过 MCS 通道加入。
    pub const SKIP_CHANNELJOIN_SUPPORTED: u32 = 0x0000_0008;
}

/// 连接类型。
pub mod conn_type {
    /// 56K 调制解调器。
    pub const MODEM: u8 = 0x01;
    /// 低速宽带。
    pub const BROADBAND_LOW: u8 = 0x02;
    /// 卫星。
    pub const SATELLITE: u8 = 0x03;
    /// 高速宽带。
    pub const BROADBAND_HIGH: u8 = 0x04;
    /// WAN。
    pub const WAN: u8 = 0x05;
    /// LAN。
    pub const LAN: u8 = 0x06;
    /// 自动探测。
    pub const AUTODETECT: u8 = 0x07;
}

/// 加密方法标志。
pub mod enc_method {
    /// 40 位。
    pub const M40BIT: u32 = 0x0000_0001;
    /// 128 位。
    pub const M128BIT: u32 = 0x0000_0002;
    /// 56 位。
    pub const M56BIT: u32 = 0x0000_0008;
    /// FIPS。
    pub const FIPS: u32 = 0x0000_0010;
}

/// 加密等级。
pub mod enc_level {
    /// 不加密。
    pub const NONE: u32 = 0;
    /// 仅客户端到服务端加密。
    pub const LOW: u32 = 1;
    /// 客户端到服务端加密，服务端到客户端按方法加密。
    pub const CLIENT_COMPATIBLE: u32 = 2;
    /// 双向加密。
    pub const HIGH: u32 = 3;
}

/// 把 `&str` 写进固定长度 UTF-16LE 缓冲，末尾补 0。
pub fn put_utf16_fixed(dst: &mut [u8], s: &str) {
    dst.fill(0);
    let n = core::cmp::min(s.len(), dst.len() / 2 - 1);
    for (i, ch) in s.chars().take(n).enumerate() {
        let u = ch as u32;
        let code = if u > 0xFFFF { 0xFFFD } else { u as u16 };
        dst[i * 2..i * 2 + 2].copy_from_slice(&code.to_le_bytes());
    }
}

/// 读固定长度 UTF-16LE 缓冲，取到第一个 0 为止，只接受 ASCII，写进 `out` 并返回字节数。
pub fn fixed_utf16_to_ascii(src: &[u8], out: &mut [u8]) -> Option<usize> {
    let mut n = 0;
    let mut i = 0;
    while i + 1 < src.len() {
        let u = u16::from_le_bytes([src[i], src[i + 1]]);
        if u == 0 {
            break;
        }
        if u > 0x7F || n >= out.len() {
            return None;
        }
        out[n] = u as u8;
        n += 1;
        i += 2;
    }
    Some(n)
}

/// TS_UD_CS_CORE：客户端核心数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CsCore {
    /// RDP 版本号。
    pub version: u32,
    /// 请求的桌面宽。
    pub desktop_width: u16,
    /// 请求的桌面高。
    pub desktop_height: u16,
    /// 请求色深。
    pub color_depth: u16,
    /// 安全访问序列，固定 0xAA03。
    pub sas_sequence: u16,
    /// 输入法区域标识。
    pub keyboard_layout: u32,
    /// 客户端构建号。
    pub client_build: u32,
    /// 客户端机器名，UTF-16LE，32 字节。
    pub client_name: [u8; 32],
    /// 键盘类型。
    pub keyboard_type: u32,
    /// 键盘子类型。
    pub keyboard_sub_type: u32,
    /// 功能键个数。
    pub keyboard_function_key: u32,
    /// IME 文件名，UTF-16LE，64 字节。
    pub ime_file_name: [u8; 64],
    /// 见字段名。
    pub post_beta2_color_depth: Option<u16>,
    /// 客户端产品 ID。
    pub client_product_id: Option<u16>,
    /// 序列号。
    pub serial_number: Option<u32>,
    /// 见字段名。
    pub high_color_depth: Option<u16>,
    /// 支持的色深位。
    pub supported_color_depths: Option<u16>,
    /// 早期能力标志。
    pub early_capability_flags: Option<u16>,
    /// 客户端唯一标识，UTF-16LE，64 字节。
    pub client_dig_product_id: Option<[u8; 64]>,
    /// 连接类型。
    pub connection_type: Option<u8>,
    /// 对齐填充。
    pub pad1octet: Option<u8>,
    /// 服务端选定协议。
    pub server_selected_protocol: Option<u32>,
    /// 桌面物理宽（毫米）。
    pub desktop_physical_width: Option<u32>,
    /// 桌面物理高（毫米）。
    pub desktop_physical_height: Option<u32>,
    /// 桌面方向。
    pub desktop_orientation: Option<u16>,
    /// 桌面缩放比例（百分比）。
    pub desktop_scale_factor: Option<u32>,
    /// 设备缩放比例（百分比）。
    pub device_scale_factor: Option<u32>,
}

/// 固定部分长度（不含 4 字节头）。
pub const CS_CORE_FIXED_LEN: usize = 128;

/// 键盘布局 ID 的兜底值：`0x0409` = en-US。
///
/// `TS_UD_CS_CORE::keyboardLayout` 是客户端**当前键盘布局**的 ID。发 `0` 不是
/// 「未知」，而是「没有布局」：服务端拿不到有效布局就退回自己的默认值，非美式键盘的
/// 字符合成会错。所以兜底要给一个真实存在的布局 ID，客户端各条发送路径统一取它，
/// 别再各自写 `0`（实测过：GCC 层用 0x0409、而 net/cli 两条路径各自硬编码 0）。
pub const DEFAULT_KEYBOARD_LAYOUT: u32 = 0x0000_0409;

impl CsCore {
    /// 构造一个只填固定字段的块。
    pub fn new(w: u16, h: u16) -> Self {
        let mut client_name = [0u8; 32];
        put_utf16_fixed(&mut client_name, "RustTSC");
        Self {
            version: 0x0008_0004,
            desktop_width: w,
            desktop_height: h,
            color_depth: 0xCA01,
            sas_sequence: 0xAA03,
            keyboard_layout: DEFAULT_KEYBOARD_LAYOUT,
            client_build: 0,
            client_name,
            keyboard_type: 4,
            keyboard_sub_type: 0,
            keyboard_function_key: 12,
            ime_file_name: [0u8; 64],
            post_beta2_color_depth: Some(0xCA03),
            client_product_id: Some(1),
            serial_number: Some(0),
            high_color_depth: Some(0x0010),
            supported_color_depths: Some(
                color_support::D24BPP
                    | color_support::D16BPP
                    | color_support::D15BPP
                    | color_support::D32BPP,
            ),
            early_capability_flags: None,
            client_dig_product_id: None,
            connection_type: None,
            pad1octet: None,
            server_selected_protocol: None,
            desktop_physical_width: None,
            desktop_physical_height: None,
            desktop_orientation: None,
            desktop_scale_factor: None,
            device_scale_factor: None,
        }
    }

    /// 载荷编码长度，按字段出现顺序判断。
    pub fn payload_len(&self) -> usize {
        let mut n = CS_CORE_FIXED_LEN;
        if self.post_beta2_color_depth.is_none() {
            return n;
        }
        n += 2;
        if self.client_product_id.is_none() {
            return n;
        }
        n += 2;
        if self.serial_number.is_none() {
            return n;
        }
        n += 4;
        if self.high_color_depth.is_none() {
            return n;
        }
        n += 2;
        if self.supported_color_depths.is_none() {
            return n;
        }
        n += 2;
        if self.early_capability_flags.is_none() {
            return n;
        }
        n += 2;
        if self.client_dig_product_id.is_none() {
            return n;
        }
        n += 64;
        if self.connection_type.is_none() {
            return n;
        }
        n += 1;
        if self.pad1octet.is_none() {
            return n;
        }
        n += 1;
        if self.server_selected_protocol.is_none() {
            return n;
        }
        n += 4;
        if self.desktop_physical_width.is_none() {
            return n;
        }
        n += 4;
        if self.desktop_physical_height.is_none() {
            return n;
        }
        n += 4;
        if self.desktop_orientation.is_none() {
            return n;
        }
        n += 2;
        if self.desktop_scale_factor.is_none() {
            return n;
        }
        n += 4;
        if self.device_scale_factor.is_none() {
            return n;
        }
        n + 4
    }

    /// 解析载荷（不含 4 字节头）。
    pub fn parse(r: &mut Reader<'_>) -> Result<Self> {
        let version = r.u32le()?;
        let desktop_width = r.u16le()?;
        let desktop_height = r.u16le()?;
        let color_depth = r.u16le()?;
        let sas_sequence = r.u16le()?;
        let keyboard_layout = r.u32le()?;
        let client_build = r.u32le()?;
        let client_name = r.array::<32>()?;
        let keyboard_type = r.u32le()?;
        let keyboard_sub_type = r.u32le()?;
        let keyboard_function_key = r.u32le()?;
        let ime_file_name = r.array::<64>()?;
        let post_beta2_color_depth = if r.is_empty() { None } else { Some(r.u16le()?) };
        let client_product_id = if r.is_empty() { None } else { Some(r.u16le()?) };
        let serial_number = if r.is_empty() { None } else { Some(r.u32le()?) };
        let high_color_depth = if r.is_empty() { None } else { Some(r.u16le()?) };
        let supported_color_depths = if r.is_empty() { None } else { Some(r.u16le()?) };
        let early_capability_flags = if r.is_empty() { None } else { Some(r.u16le()?) };
        let client_dig_product_id = if r.is_empty() {
            None
        } else {
            Some(r.array::<64>()?)
        };
        let connection_type = if r.is_empty() { None } else { Some(r.u8()?) };
        let pad1octet = if r.is_empty() { None } else { Some(r.u8()?) };
        let server_selected_protocol = if r.is_empty() { None } else { Some(r.u32le()?) };
        let desktop_physical_width = if r.is_empty() { None } else { Some(r.u32le()?) };
        let desktop_physical_height = if r.is_empty() { None } else { Some(r.u32le()?) };
        let desktop_orientation = if r.is_empty() { None } else { Some(r.u16le()?) };
        let desktop_scale_factor = if r.is_empty() { None } else { Some(r.u32le()?) };
        let device_scale_factor = if r.is_empty() { None } else { Some(r.u32le()?) };
        Ok(Self {
            version,
            desktop_width,
            desktop_height,
            color_depth,
            sas_sequence,
            keyboard_layout,
            client_build,
            client_name,
            keyboard_type,
            keyboard_sub_type,
            keyboard_function_key,
            ime_file_name,
            post_beta2_color_depth,
            client_product_id,
            serial_number,
            high_color_depth,
            supported_color_depths,
            early_capability_flags,
            client_dig_product_id,
            connection_type,
            pad1octet,
            server_selected_protocol,
            desktop_physical_width,
            desktop_physical_height,
            desktop_orientation,
            desktop_scale_factor,
            device_scale_factor,
        })
    }

    /// 写入完整块（含 4 字节头）。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        TsUdHeader::new(ud_type::CS_CORE, self.payload_len()).write(w)?;
        w.u32le(self.version)?;
        w.u16le(self.desktop_width)?;
        w.u16le(self.desktop_height)?;
        w.u16le(self.color_depth)?;
        w.u16le(self.sas_sequence)?;
        w.u32le(self.keyboard_layout)?;
        w.u32le(self.client_build)?;
        w.put(&self.client_name)?;
        w.u32le(self.keyboard_type)?;
        w.u32le(self.keyboard_sub_type)?;
        w.u32le(self.keyboard_function_key)?;
        w.put(&self.ime_file_name)?;
        if let Some(v) = self.post_beta2_color_depth {
            w.u16le(v)?;
        } else {
            return Ok(());
        }
        if let Some(v) = self.client_product_id {
            w.u16le(v)?;
        } else {
            return Ok(());
        }
        if let Some(v) = self.serial_number {
            w.u32le(v)?;
        } else {
            return Ok(());
        }
        if let Some(v) = self.high_color_depth {
            w.u16le(v)?;
        } else {
            return Ok(());
        }
        if let Some(v) = self.supported_color_depths {
            w.u16le(v)?;
        } else {
            return Ok(());
        }
        if let Some(v) = self.early_capability_flags {
            w.u16le(v)?;
        } else {
            return Ok(());
        }
        if let Some(v) = self.client_dig_product_id {
            w.put(&v)?;
        } else {
            return Ok(());
        }
        if let Some(v) = self.connection_type {
            w.u8(v)?;
        } else {
            return Ok(());
        }
        if let Some(v) = self.pad1octet {
            w.u8(v)?;
        } else {
            return Ok(());
        }
        if let Some(v) = self.server_selected_protocol {
            w.u32le(v)?;
        } else {
            return Ok(());
        }
        if let Some(v) = self.desktop_physical_width {
            w.u32le(v)?;
        } else {
            return Ok(());
        }
        if let Some(v) = self.desktop_physical_height {
            w.u32le(v)?;
        } else {
            return Ok(());
        }
        if let Some(v) = self.desktop_orientation {
            w.u16le(v)?;
        } else {
            return Ok(());
        }
        if let Some(v) = self.desktop_scale_factor {
            w.u32le(v)?;
        } else {
            return Ok(());
        }
        if let Some(v) = self.device_scale_factor {
            w.u32le(v)?;
        }
        Ok(())
    }

    /// 客户端机器名（ASCII 子集），写进 `out` 并返回长度。
    pub fn client_name_ascii(&self, out: &mut [u8]) -> Option<usize> {
        fixed_utf16_to_ascii(&self.client_name, out)
    }
}

/// TS_UD_CS_SEC：客户端安全数据。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CsSec {
    /// 支持的加密方法位。
    pub encryption_methods: u32,
    /// 扩展加密方法位，填 0 时按 `encryption_methods` 走标准 RDP 安全。
    pub ext_encryption_methods: u32,
}

impl CsSec {
    /// 默认：40/56/128 位 + FIPS。
    pub const fn new() -> Self {
        Self {
            encryption_methods: enc_method::M40BIT | enc_method::M128BIT | enc_method::M56BIT,
            ext_encryption_methods: enc_method::FIPS,
        }
    }

    /// 块长度。
    pub const fn wire_len(&self) -> usize {
        12
    }

    /// 解析载荷。
    pub fn parse(r: &mut Reader<'_>) -> Result<Self> {
        let encryption_methods = r.u32le()?;
        let ext_encryption_methods = r.u32le()?;
        Ok(Self {
            encryption_methods,
            ext_encryption_methods,
        })
    }

    /// 写完整块。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        TsUdHeader::new(ud_type::CS_SECURITY, 8).write(w)?;
        w.u32le(self.encryption_methods)?;
        w.u32le(self.ext_encryption_methods)
    }
}

impl Default for CsSec {
    fn default() -> Self {
        Self::new()
    }
}

/// TS_UD_CS_NET：客户端网络数据，头 + channelCount + 若干 CHANNEL_DEF。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CsNet<'a> {
    /// 通道定义列表，最多 31 个。
    pub channels: &'a [crate::channel::ChannelDef],
}

impl<'a> CsNet<'a> {
    /// 块长度。
    pub fn wire_len(&self) -> usize {
        8 + self.channels.len() * 12
    }

    /// 解析载荷，返回通道数量与游标位置。
    pub fn parse(r: &mut Reader<'a>) -> Result<(u32, &'a [u8])> {
        let count = r.u32le()?;
        let want = count as usize * 12;
        Ok((count, r.take(want)?))
    }

    /// 写完整块。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        TsUdHeader::new(ud_type::CS_NET, 4 + self.channels.len() * 12).write(w)?;
        w.u32le(self.channels.len() as u32)?;
        for c in self.channels {
            c.write(w)?;
        }
        Ok(())
    }
}

/// TS_UD_CS_CLUSTER：客户端集群数据。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CsCluster {
    /// 集群标志。
    pub flags: u32,
    /// 重定向的会话 ID。
    pub redirected_session_id: u32,
}

/// 集群标志。
pub mod cluster_flag {
    /// 支持重定向。
    pub const REDIRECTION_SUPPORTED: u32 = 0x0000_0001;
    /// 重定向版本 1。
    pub const REDIRECTION_VERSION1: u32 = 1 << 2;
    /// 重定向版本 2。
    pub const REDIRECTION_VERSION2: u32 = 2 << 2;
    /// 重定向版本 3。
    pub const REDIRECTION_VERSION3: u32 = 3 << 2;
    /// 重定向版本 4。
    pub const REDIRECTION_VERSION4: u32 = 4 << 2;
    /// 重定向版本 5。
    pub const REDIRECTION_VERSION5: u32 = 5 << 2;
    /// 重定向版本 6。
    pub const REDIRECTION_VERSION6: u32 = 6 << 2;
    /// 会话 ID 字段有效。
    pub const REDIRECTED_SESSIONID_FIELD_VALID: u32 = 0x0000_0002;
    /// 服务器会记录用户的会话 ID 到 cookie。
    pub const REDIRECTED_SMARTCARD: u32 = 0x0000_0040;
}

impl CsCluster {
    /// 块长度。
    pub const fn wire_len(&self) -> usize {
        12
    }

    /// 解析载荷。
    pub fn parse(r: &mut Reader<'_>) -> Result<Self> {
        let flags = r.u32le()?;
        let redirected_session_id = r.u32le()?;
        Ok(Self {
            flags,
            redirected_session_id,
        })
    }

    /// 写完整块。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        TsUdHeader::new(ud_type::CS_CLUSTER, 8).write(w)?;
        w.u32le(self.flags)?;
        w.u32le(self.redirected_session_id)
    }
}

/// TS_MONITOR_DEF：单个显示器定义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorDef {
    /// 显示器左边界。
    pub left: i32,
    /// 显示器上边界。
    pub top: i32,
    /// 显示器右边界。
    pub right: i32,
    /// 显示器下边界。
    pub bottom: i32,
    /// 主显示器标志。
    pub is_primary: u32,
}

/// 主显示器常量。
pub const TS_MONITOR_PRIMARY: u32 = 0x0000_0001;

impl MonitorDef {
    /// 编码长度。
    pub const fn wire_len(&self) -> usize {
        20
    }

    /// 解析。
    pub fn parse(r: &mut Reader<'_>) -> Result<Self> {
        let left = r.i32le()?;
        let top = r.i32le()?;
        let right = r.i32le()?;
        let bottom = r.i32le()?;
        let is_primary = r.u32le()?;
        Ok(Self {
            left,
            top,
            right,
            bottom,
            is_primary,
        })
    }

    /// 写入。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        w.i32le(self.left)?;
        w.i32le(self.top)?;
        w.i32le(self.right)?;
        w.i32le(self.bottom)?;
        w.u32le(self.is_primary)
    }
}

/// TS_UD_CS_MONITOR：客户端显示器数据。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CsMonitor<'a> {
    /// 显示器定义列表。
    pub monitors: &'a [MonitorDef],
}

impl<'a> CsMonitor<'a> {
    /// 块长度。
    pub fn wire_len(&self) -> usize {
        8 + self.monitors.len() * 20
    }

    /// 解析载荷，返回显示器数量与后续字节。
    pub fn parse(r: &mut Reader<'a>) -> Result<(u32, &'a [u8])> {
        let count = r.u32le()?;
        Ok((count, r.take(count as usize * 20)?))
    }

    /// 写完整块。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        TsUdHeader::new(ud_type::CS_MONITOR, 4 + self.monitors.len() * 20).write(w)?;
        w.u32le(self.monitors.len() as u32)?;
        for m in self.monitors {
            m.write(w)?;
        }
        Ok(())
    }
}

/// TS_UD_CS_MCS_MSGCHANNEL：客户端消息通道数据。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CsMsgChannel {
    /// 消息通道标志。
    pub flags: u32,
}

/// 消息通道标志。
pub const MCS_MSGCHANNEL_FLAG_SHOW_PROTOCOL: u32 = 0x0000_0001;

impl CsMsgChannel {
    /// 块长度。
    pub const fn wire_len(&self) -> usize {
        8
    }

    /// 解析载荷。
    pub fn parse(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Self { flags: r.u32le()? })
    }

    /// 写完整块。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        TsUdHeader::new(ud_type::CS_MCS_MSGCHANNEL, 4).write(w)?;
        w.u32le(self.flags)
    }
}

/// TS_UD_CS_MULTITRANSPORT：客户端多传输通道数据。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CsMultitransport {
    /// 请求的传输类型标志。
    pub flags: u32,
}

/// 多传输类型。
pub mod multitransport {
    /// UDP 传输。
    pub const UDP_TRANSPORT: u32 = 0x0000_0001;
    /// 可靠 UDP 传输。
    pub const UDP_TRANSPORT_RELIABLE: u32 = 0x0000_0002;
}

impl CsMultitransport {
    /// 块长度。
    pub const fn wire_len(&self) -> usize {
        8
    }

    /// 解析载荷。
    pub fn parse(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Self { flags: r.u32le()? })
    }

    /// 写完整块。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        TsUdHeader::new(ud_type::CS_MULTITRANSPORT, 4).write(w)?;
        w.u32le(self.flags)
    }
}

/// TS_MONITOR_ATTRIBUTES：显示器物理属性。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorAttributes {
    /// 物理宽（毫米）。
    pub physical_width: u32,
    /// 物理高（毫米）。
    pub physical_height: u32,
    /// 方向。
    pub orientation: u32,
    /// 桌面缩放比例。
    pub desktop_scale_factor: u32,
    /// 设备缩放比例。
    pub device_scale_factor: u32,
}

impl MonitorAttributes {
    /// 编码长度。
    pub const fn wire_len(&self) -> usize {
        20
    }

    /// 解析。
    pub fn parse(r: &mut Reader<'_>) -> Result<Self> {
        let physical_width = r.u32le()?;
        let physical_height = r.u32le()?;
        let orientation = r.u32le()?;
        let desktop_scale_factor = r.u32le()?;
        let device_scale_factor = r.u32le()?;
        Ok(Self {
            physical_width,
            physical_height,
            orientation,
            desktop_scale_factor,
            device_scale_factor,
        })
    }

    /// 写入。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        w.u32le(self.physical_width)?;
        w.u32le(self.physical_height)?;
        w.u32le(self.orientation)?;
        w.u32le(self.desktop_scale_factor)?;
        w.u32le(self.device_scale_factor)
    }
}

/// TS_UD_CS_MONITOR_EX：客户端显示器扩展数据。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CsMonitorEx<'a> {
    /// 显示器属性列表。
    pub attrs: &'a [MonitorAttributes],
}

impl<'a> CsMonitorEx<'a> {
    /// 块长度。
    pub fn wire_len(&self) -> usize {
        12 + self.attrs.len() * 20
    }

    /// 写完整块。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        TsUdHeader::new(ud_type::CS_MONITOR_EX, 8 + self.attrs.len() * 20).write(w)?;
        w.u32le(0)?;
        w.u32le(self.attrs.len() as u32)?;
        for a in self.attrs {
            a.write(w)?;
        }
        Ok(())
    }
}

/// TS_UD_SC_CORE：服务端核心数据。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScCore {
    /// 服务端版本号。
    pub version: u32,
    /// 客户端请求的协议位。
    pub client_requested_protocols: Option<u32>,
    /// 服务端早期能力标志。
    pub early_capability_flags: Option<u32>,
}

impl ScCore {
    /// 载荷长度。
    pub const fn payload_len(&self) -> usize {
        let mut n = 4;
        if self.client_requested_protocols.is_some() {
            n += 4;
        }
        if self.early_capability_flags.is_some() {
            n += 4;
        }
        n
    }

    /// 解析载荷。
    pub fn parse(r: &mut Reader<'_>) -> Result<Self> {
        let version = r.u32le()?;
        let client_requested_protocols = if r.is_empty() { None } else { Some(r.u32le()?) };
        let early_capability_flags = if r.is_empty() { None } else { Some(r.u32le()?) };
        Ok(Self {
            version,
            client_requested_protocols,
            early_capability_flags,
        })
    }

    /// 写完整块。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        TsUdHeader::new(ud_type::SC_CORE, self.payload_len()).write(w)?;
        w.u32le(self.version)?;
        if let Some(v) = self.client_requested_protocols {
            w.u32le(v)?;
        } else {
            return Ok(());
        }
        if let Some(v) = self.early_capability_flags {
            w.u32le(v)?;
        }
        Ok(())
    }
}

/// TS_UD_SC_SEC1：服务端安全数据（不含证书体，证书以借用切片给出）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScSec1<'a> {
    /// 加密方法。
    pub encryption_method: u32,
    /// 加密等级。
    pub encryption_level: u32,
    /// 服务端随机数，32 字节。
    pub server_random: [u8; 32],
    /// 证书字节，`encryption_level` 为 0 时为空。
    pub cert: &'a [u8],
}

impl<'a> ScSec1<'a> {
    /// 块长度。
    pub fn wire_len(&self) -> usize {
        12 + 32
            + if self.encryption_level == enc_level::NONE {
                0
            } else {
                4 + self.cert.len()
            }
    }

    /// 解析载荷。
    pub fn parse(r: &mut Reader<'a>) -> Result<Self> {
        let encryption_method = r.u32le()?;
        let encryption_level = r.u32le()?;
        let server_random = r.array::<32>()?;
        let cert = if encryption_level == enc_level::NONE {
            &[][..]
        } else {
            let len = r.u32le()? as usize;
            r.take(len)?
        };
        Ok(Self {
            encryption_method,
            encryption_level,
            server_random,
            cert,
        })
    }

    /// 写完整块。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        let pk = 8 + if self.encryption_level == enc_level::NONE {
            0
        } else {
            4 + self.cert.len()
        };
        TsUdHeader::new(ud_type::SC_SECURITY, pk).write(w)?;
        w.u32le(self.encryption_method)?;
        w.u32le(self.encryption_level)?;
        w.put(&self.server_random)?;
        if self.encryption_level != enc_level::NONE {
            w.u32le(self.cert.len() as u32)?;
            w.put(self.cert)?;
        }
        Ok(())
    }
}

/// TS_UD_SC_NET：服务端网络数据。`channel_ids` 是原始 LE u16 序列字节。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScNet<'a> {
    /// 每个通道的服务端通道 ID 原始字节（LE u16）。
    pub channel_ids: &'a [u8],
    /// VC 分片最大长度，可选。
    pub vc_chunk_size: Option<u32>,
}

impl<'a> ScNet<'a> {
    /// 块长度。
    pub fn wire_len(&self) -> usize {
        8 + self.channel_ids.len() + if self.vc_chunk_size.is_some() { 4 } else { 0 }
    }

    /// 解析载荷。
    pub fn parse(r: &mut Reader<'a>) -> Result<Self> {
        let mcs_channel_count = r.u16le()?;
        let raw = r.take(mcs_channel_count as usize * 2)?;
        let vc_chunk_size = if r.remaining() >= 4 {
            Some(r.u32le()?)
        } else {
            None
        };
        Ok(Self {
            channel_ids: raw,
            vc_chunk_size,
        })
    }

    /// 写完整块。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        if self.channel_ids.len() % 2 != 0 {
            return Err(PduError::BadField("sc_net.channel_ids"));
        }
        let pk = 4 + self.channel_ids.len() + if self.vc_chunk_size.is_some() { 4 } else { 0 };
        TsUdHeader::new(ud_type::SC_NET, pk).write(w)?;
        w.u16le((self.channel_ids.len() / 2) as u16)?;
        w.put(self.channel_ids)?;
        if let Some(v) = self.vc_chunk_size {
            w.u32le(v)?;
        }
        Ok(())
    }

    /// 第 `i` 个通道 ID。
    pub fn channel_id(&self, i: usize) -> Option<u16> {
        if (i + 1) * 2 > self.channel_ids.len() {
            return None;
        }
        Some(u16::from_le_bytes([
            self.channel_ids[i * 2],
            self.channel_ids[i * 2 + 1],
        ]))
    }
}

/// TS_UD_SC_MCS_MSGCHANNEL：服务端消息通道数据。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScMsgChannel {
    /// 分给消息通道的 MCS 通道 ID。
    pub mcs_channel_id: u16,
}

impl ScMsgChannel {
    /// 块长度。
    pub const fn wire_len(&self) -> usize {
        6
    }

    /// 解析载荷。
    pub fn parse(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Self {
            mcs_channel_id: r.u16le()?,
        })
    }

    /// 写完整块。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        TsUdHeader::new(ud_type::SC_MCS_MSGCHANNEL, 2).write(w)?;
        w.u16le(self.mcs_channel_id)
    }
}

/// TS_UD_SC_MULTITRANSPORT：服务端多传输通道数据。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScMultitransport {
    /// 支持的传输类型位。
    pub flags: u32,
}

impl ScMultitransport {
    /// 块长度。
    pub const fn wire_len(&self) -> usize {
        8
    }

    /// 解析载荷。
    pub fn parse(r: &mut Reader<'_>) -> Result<Self> {
        Ok(Self { flags: r.u32le()? })
    }

    /// 写完整块。
    pub fn write(&self, w: &mut Writer<'_>) -> Result<()> {
        TsUdHeader::new(ud_type::SC_MULTITRANSPORT, 4).write(w)?;
        w.u32le(self.flags)
    }
}

/// GCC 用户数据块枚举，解析入口用。
// CsCore 带定点缓冲，尺寸大；协议枚举不装箱，避免解析路径分配。
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserData<'a> {
    /// 客户端核心数据。
    CsCore(CsCore),
    /// 客户端安全数据。
    CsSec(CsSec),
    /// 客户端网络数据，只给出通道数与原字节。
    CsNet {
        /// 通道数量。
        count: u32,
        /// 通道定义原始字节。
        raw: &'a [u8],
    },
    /// 客户端集群数据。
    CsCluster(CsCluster),
    /// 客户端显示器数据，只给出显示器数量与原字节。
    CsMonitor {
        /// 显示器数量。
        count: u32,
        /// 显示器定义原始字节。
        raw: &'a [u8],
    },
    /// 客户端消息通道数据。
    CsMsgChannel(CsMsgChannel),
    /// 客户端多传输数据。
    CsMultitransport(CsMultitransport),
    /// 服务端核心数据。
    ScCore(ScCore),
    /// 服务端安全数据。
    ScSec1(ScSec1<'a>),
    /// 服务端网络数据。
    ScNet(ScNet<'a>),
    /// 服务端消息通道数据。
    ScMsgChannel(ScMsgChannel),
    /// 服务端多传输数据。
    ScMultitransport(ScMultitransport),
    /// 未识别的块，原样保留。
    Unknown {
        /// 块类型。
        ty: u16,
        /// 块载荷。
        payload: &'a [u8],
    },
}

/// 解析一个用户数据块（含 4 字节头）。返回块与消耗的字节数。
pub fn parse_user_data<'a>(data: &'a [u8]) -> Result<(UserData<'a>, usize)> {
    let mut r = Reader::new(data);
    let h = TsUdHeader::parse(&mut r)?;
    let total = h.length as usize;
    if data.len() < total {
        return Err(PduError::Truncated {
            need: total,
            have: data.len(),
            offset: 0,
        });
    }
    let mut p = Reader::new(&data[TS_UD_HEADER_LEN..total]);
    let ud = match h.ty {
        ud_type::CS_CORE => UserData::CsCore(CsCore::parse(&mut p)?),
        ud_type::CS_SECURITY => UserData::CsSec(CsSec::parse(&mut p)?),
        ud_type::CS_NET => {
            let (count, raw) = CsNet::parse(&mut p)?;
            UserData::CsNet { count, raw }
        }
        ud_type::CS_CLUSTER => UserData::CsCluster(CsCluster::parse(&mut p)?),
        ud_type::CS_MONITOR => {
            let (count, raw) = CsMonitor::parse(&mut p)?;
            UserData::CsMonitor { count, raw }
        }
        ud_type::CS_MCS_MSGCHANNEL => UserData::CsMsgChannel(CsMsgChannel::parse(&mut p)?),
        ud_type::CS_MULTITRANSPORT => UserData::CsMultitransport(CsMultitransport::parse(&mut p)?),
        ud_type::SC_CORE => UserData::ScCore(ScCore::parse(&mut p)?),
        ud_type::SC_SECURITY => UserData::ScSec1(ScSec1::parse(&mut p)?),
        ud_type::SC_NET => UserData::ScNet(ScNet::parse(&mut p)?),
        ud_type::SC_MCS_MSGCHANNEL => UserData::ScMsgChannel(ScMsgChannel::parse(&mut p)?),
        ud_type::SC_MULTITRANSPORT => UserData::ScMultitransport(ScMultitransport::parse(&mut p)?),
        ty => UserData::Unknown {
            ty,
            payload: &data[TS_UD_HEADER_LEN..total],
        },
    };
    Ok((ud, total))
}

#[cfg(test)]

    #[test]
    fn default_keyboard_layout_is_a_real_layout() {
        // 0 是「没有布局」而不是「未知」。发 0 会让服务端退回自己的默认值，
        // 非美式键盘的字符合成就错了——这条锁住兜底值不能是 0。
        assert_ne!(DEFAULT_KEYBOARD_LAYOUT, 0);
        assert_eq!(DEFAULT_KEYBOARD_LAYOUT, 0x0000_0409);
        // 低 16 位才是语言 ID，高 16 位是设备句柄；这里只放语言 ID。
        assert_eq!(DEFAULT_KEYBOARD_LAYOUT >> 16, 0);
    }

mod tests {
    use super::*;
    use crate::channel::{ChannelDef, ChannelOptions};

    #[test]
    fn cs_core_roundtrip() {
        let c = CsCore::new(1280, 1024);
        let mut buf = [0u8; 256];
        let mut w = Writer::new(&mut buf);
        c.write(&mut w).unwrap();
        let n = w.finish();
        assert_eq!(n, 4 + c.payload_len());
        let mut r = Reader::new(&buf[..n]);
        let h = TsUdHeader::parse(&mut r).unwrap();
        assert_eq!(h.ty, ud_type::CS_CORE);
        assert_eq!(h.length as usize, n);
        let back = CsCore::parse(&mut r).unwrap();
        assert_eq!(back, c);
        let mut nm = [0u8; 32];
        let n = back.client_name_ascii(&mut nm).unwrap();
        assert_eq!(core::str::from_utf8(&nm[..n]).unwrap(), "RustTSC");
        assert_eq!(back.desktop_width, 1280);
    }

    #[test]
    fn cs_core_spec_sample() {
        // MS-RDPBCGR 4.1.3 样例的 CS_CORE 头部。
        let d = [
            0x01u8, 0xc0, 0xd8, 0x00, 0x04, 0x00, 0x08, 0x00, 0x00, 0x05, 0x00, 0x04, 0x01, 0xca,
            0x03, 0xaa, 0x09, 0x04, 0x00, 0x00,
        ];
        let mut r = Reader::new(&d);
        let h = TsUdHeader::parse(&mut r).unwrap();
        assert_eq!(h.ty, ud_type::CS_CORE);
        assert_eq!(h.length, 216);
        assert_eq!(r.u32le().unwrap(), 0x0008_0004);
        assert_eq!(r.u16le().unwrap(), 1280);
        assert_eq!(r.u16le().unwrap(), 1024);
        assert_eq!(r.u16le().unwrap(), 0xCA01);
        assert_eq!(r.u16le().unwrap(), 0xAA03);
        assert_eq!(r.u32le().unwrap(), 0x0000_0409);
    }

    #[test]
    fn cs_net_roundtrip() {
        let defs = [
            ChannelDef::new(
                "rdpdr",
                ChannelOptions::INITIALIZED | ChannelOptions::COMPRESS_RDP,
            ),
            ChannelDef::new("cliprdr", ChannelOptions::INITIALIZED),
        ];
        let n = CsNet { channels: &defs };
        let mut buf = [0u8; 64];
        let mut w = Writer::new(&mut buf);
        n.write(&mut w).unwrap();
        let sz = w.finish();
        assert_eq!(sz, n.wire_len());
        let mut r = Reader::new(&buf[..sz]);
        let h = TsUdHeader::parse(&mut r).unwrap();
        assert_eq!(h.ty, ud_type::CS_NET);
        let (count, raw) = CsNet::parse(&mut r).unwrap();
        assert_eq!(count, 2);
        assert_eq!(raw.len(), 24);
        assert_eq!(&raw[..8], b"rdpdr\0\0\0");
    }

    #[test]
    fn cs_cluster_spec_sample() {
        let d = [
            0x04u8, 0xc0, 0x0c, 0x00, 0x0d, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        ];
        let (ud, n) = parse_user_data(&d).unwrap();
        assert_eq!(n, 12);
        match ud {
            UserData::CsCluster(c) => {
                assert_eq!(c.flags, 0x0d);
                assert_eq!(c.flags & 3, 1);
                assert_eq!(c.redirected_session_id, 0);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn sc_core_roundtrip() {
        let s = ScCore {
            version: 0x0008_0004,
            client_requested_protocols: Some(2),
            early_capability_flags: Some(0x0000_0003),
        };
        let mut buf = [0u8; 32];
        let mut w = Writer::new(&mut buf);
        s.write(&mut w).unwrap();
        let n = w.finish();
        let mut r = Reader::new(&buf[..n]);
        let h = TsUdHeader::parse(&mut r).unwrap();
        assert_eq!(h.ty, ud_type::SC_CORE);
        assert_eq!(ScCore::parse(&mut r).unwrap(), s);
    }

    #[test]
    fn sc_sec1_roundtrip() {
        let cert = [0xAAu8; 16];
        let s = ScSec1 {
            encryption_method: enc_method::M128BIT,
            encryption_level: enc_level::HIGH,
            server_random: [0x5A; 32],
            cert: &cert,
        };
        let mut buf = [0u8; 128];
        let mut w = Writer::new(&mut buf);
        s.write(&mut w).unwrap();
        let n = w.finish();
        assert_eq!(n, s.wire_len());
        let mut r = Reader::new(&buf[..n]);
        let h = TsUdHeader::parse(&mut r).unwrap();
        assert_eq!(h.ty, ud_type::SC_SECURITY);
        assert_eq!(ScSec1::parse(&mut r).unwrap(), s);
    }

    #[test]
    fn sc_sec1_no_cert() {
        let s = ScSec1 {
            encryption_method: 0,
            encryption_level: enc_level::NONE,
            server_random: [0; 32],
            cert: &[],
        };
        let mut buf = [0u8; 64];
        let mut w = Writer::new(&mut buf);
        s.write(&mut w).unwrap();
        assert_eq!(w.finish(), 44);
    }

    #[test]
    fn monitor_def_roundtrip() {
        let m = MonitorDef {
            left: 0,
            top: 0,
            right: 1919,
            bottom: 1079,
            is_primary: TS_MONITOR_PRIMARY,
        };
        let mut buf = [0u8; 20];
        let mut w = Writer::new(&mut buf);
        m.write(&mut w).unwrap();
        assert_eq!(w.finish(), 20);
        let mut r = Reader::new(&buf);
        assert_eq!(MonitorDef::parse(&mut r).unwrap(), m);
    }

    #[test]
    fn user_data_dispatch_unknown() {
        let d = [0x99u8, 0x99, 0x06, 0x00, 0xAA, 0xBB];
        let (ud, n) = parse_user_data(&d).unwrap();
        assert_eq!(n, 6);
        assert_eq!(
            ud,
            UserData::Unknown {
                ty: 0x9999,
                payload: &[0xAA, 0xBB]
            }
        );
    }

    #[test]
    fn truncated_user_data() {
        let d = [0x01u8, 0xc0, 0xd8, 0x00, 0x00];
        assert!(matches!(
            parse_user_data(&d).unwrap_err(),
            PduError::Truncated { .. }
        ));
    }

    #[test]
    fn utf16_fixed_helpers() {
        let mut b = [0u8; 32];
        put_utf16_fixed(&mut b, "ab");
        assert_eq!(&b[..6], &[b'a', 0, b'b', 0, 0, 0]);
        let mut out = [0u8; 8];
        let n = fixed_utf16_to_ascii(&b, &mut out).unwrap();
        assert_eq!(&out[..n], b"ab");
        // 非 ASCII 一律判失败。
        let w = [0x00u8, 0x4E, 0x00, 0x00];
        assert!(fixed_utf16_to_ascii(&w, &mut out).is_none());
    }
}
