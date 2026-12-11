//! PDU 抽象层：客户端/服务端 PDU 的语义类型，以及最小可用的本地编解码。
//!
//! 这一层把 `rusttsc-pdu` 的接口约定固定下来：
//! 调用方实现 [`PduCodec`]，`rusttsc-pdu` 就绪后把 [`LocalCodec`] 换成它的薄封装即可，
//! 状态机（`state.rs`）与上层（`rusttsc-client`）都不用改。
//!
//! 字节序约定：RDP 线缆上的多字节整数一律小端；X.224 与 MCS/BER 部分由 TPKT 独立承载。

use crate::error::{CoreError, CoreResult};
use crate::input::InputEvent;
pub use crate::wire_types::ChannelDef;
use crate::wire_types::{SecurityProtocol, SessionCfg};

// ---------------------------------------------------------------- 常量

/// TPKT 版本号。
pub const TPKT_VERSION: u8 = 3;
/// 本地编解码默认 TPKT 保留字节。
pub const TPKT_RESERVED: u8 = 0;

const X224_CR: u8 = 0xE0;
const X224_CC: u8 = 0xD0;
const X224_DATA: u8 = 0xF0;
/// X.224 CR/CC 的固定 TPDU 体（LI + CR/CC 类型 + DST-REF + SRC-REF + CLASS）。
///
/// 注意 T.125 的 TPDU 由 TPKT 与下面的 LI 独立承载，所以这里只作占位常量。
const X224_CR_BODY: [u8; 6] = [0x06, 0x00, 0x00, 0x00, 0x00, 0x00];

/// RDP_NEG_REQ / RDP_NEG_RSP / RDP_NEG_FAILURE 的 type 字段。
pub const NEG_TYPE_REQUEST: u8 = 0x01;
/// 协商成功响应。
pub const NEG_TYPE_RESPONSE: u8 = 0x02;
/// 协商失败响应。
pub const NEG_TYPE_FAILURE: u8 = 0x03;

/// PROTOCOL_RDP、PROTOCOL_SSL 等位标志见 [`SecurityProtocol::flag`]。
pub const NEG_RESPONSE_EXTENDED_CLIENT_DATA_SUPPORTED: u32 = 0x0000_0001;
/// 服务端支持动态虚拟通道的 DYNVC_GFX 子协议。
pub const NEG_RESPONSE_DYNVC_GFX_PROTOCOL_SUPPORTED: u32 = 0x0000_0002;
/// 服务端支持 Negotiate 阶段的 RDP Negotiation Request 重放。
pub const NEG_RESPONSE_RDP_NEG_RSP_RESERVED: u32 = 0x0000_0004;
/// 服务端支持受限管理与软同步。
pub const NEG_RESPONSE_RESTRICTED_ADMIN_MODE_SUPPORTED: u32 = 0x0000_0008;
/// 服务端允许在协商阶段重定向。
pub const NEG_RESPONSE_REDIRECTED_AUTHENTICATION_MODE_SUPPORTED: u32 = 0x0000_0010;

/// Client Core Data 里客户端上报的 RDP 版本，取 RDP 10.x 档。
pub const CLIENT_CORE_VERSION: u32 = 0x0008_000F;

/// GCC user data 的 Key，固定为 "Duca" 的小端表示。
pub const GCC_KEY: u32 = 0x0000_0041;

/// Client Core Data 里 requestedProtocols 前的连接类型（TS_UD_CS_CORE.connectionType）。
pub const CONN_TYPE_DEFAULT: u32 = 0;

// ---------------------------------------------------------------- GCC user data 类型

/// GCC user data block 的 type 字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum UserDataId {
    /// TS_UD_CS_CORE。
    CsCore = 0xC001,
    /// TS_UD_CS_SECURITY（TS_UD_CS_SEC）。
    CsSecurity = 0xC002,
    /// TS_UD_CS_NET（静态虚拟通道列表）。
    CsNet = 0xC003,
    /// TS_UD_CS_CLUSTER。
    CsCluster = 0xC004,
    /// TS_UD_CS_MONITOR。
    CsMonitor = 0xC005,
    /// TS_UD_CS_MCS_MSGCHANNEL。
    CsMsgChannel = 0xC006,
    /// TS_UD_CS_MONITOR_EX。
    CsMonitorEx = 0xC008,
    /// TS_UD_CS_MULTITRANSPORT。
    CsMultitransport = 0xC00A,
    /// TS_UD_SC_CORE。
    ScCore = 0x0C01,
    /// TS_UD_SC_SECURITY（TS_UD_SC_SEC）。
    ScSecurity = 0x0C02,
    /// TS_UD_SC_NET。
    ScNet = 0x0C03,
    /// TS_UD_SC_MCS_MSGCHANNEL。
    ScMsgChannel = 0x0C04,
    /// TS_UD_SC_MULTITRANSPORT。
    ScMultitransport = 0x0C05,
}

// ---------------------------------------------------------------- BER 最小实现

/// 写入一个 BER 长度字段：<128 用 1 字节，否则用 `0x80 | n` 前缀加 n 字节大端长度。
fn ber_len(out: &mut [u8], off: &mut usize, len: usize) {
    if len < 0x80 {
        out[*off] = len as u8;
        *off += 1;
    } else {
        let be = (len as u32).to_be_bytes();
        let skip = be.iter().take_while(|&&b| b == 0).count();
        let n = 4 - skip;
        out[*off] = 0x80 | n as u8;
        *off += 1;
        out[*off..*off + n].copy_from_slice(&be[skip..]);
        *off += n;
    }
}

/// 计算长度字段占用的字节数（不含自身内容）。
fn ber_len_size(len: usize) -> usize {
    let mut buf = [0u8; 8];
    let mut off = 0;
    ber_len(&mut buf, &mut off, len);
    off
}

/// 写入完整 BER 元素：tag + 长度 + 内容。
fn ber_write(out: &mut [u8], off: &mut usize, tag: u8, body: &[u8]) {
    out[*off] = tag;
    *off += 1;
    ber_len(out, off, body.len());
    out[*off..*off + body.len()].copy_from_slice(body);
    *off += body.len();
}

/// 读取一个 BER 长度，返回 (长度, 长度字段字节数)。
fn ber_read_len(buf: &[u8]) -> CoreResult<(usize, usize)> {
    let first = *buf
        .first()
        .ok_or_else(|| CoreError::Wire("ber: empty length".into()))?;
    if first & 0x80 == 0 {
        return Ok((first as usize, 1));
    }
    let n = (first & 0x7F) as usize;
    if n == 0 || n > 4 || buf.len() < 1 + n {
        return Err(CoreError::Wire(format!(
            "ber: bad long length {first:#04x}"
        )));
    }
    let mut v = 0usize;
    for &b in &buf[1..1 + n] {
        v = (v << 8) | b as usize;
    }
    Ok((v, 1 + n))
}

/// 读取一个 BER 元素，返回 (tag, 内容切片, 已消费字节数)。
fn ber_read(buf: &[u8]) -> CoreResult<(u8, &[u8], usize)> {
    let tag = *buf
        .first()
        .ok_or_else(|| CoreError::Wire("ber: empty tag".into()))?;
    let (len, lb) = ber_read_len(&buf[1..])?;
    let start = 1 + lb;
    let end = start + len;
    if buf.len() < end {
        return Err(CoreError::Wire(format!(
            "ber: need {end} bytes, got {}",
            buf.len()
        )));
    }
    Ok((tag, &buf[start..end], end))
}

/// BER 的 Application/Sequence 标签。
pub const TAG_SEQUENCE: u8 = 0x30;
/// BER OCTET STRING。
pub const TAG_OCTET_STRING: u8 = 0x04;
/// T.125 Connect-Initial 的 Application 标签。
pub const TAG_MCS_CONNECT_INITIAL: u8 = 0x7F;
/// T.125 Connect-Response 的 Application 标签。
pub const TAG_MCS_CONNECT_RESPONSE: u8 = 0x7F;

/// 编码 T.125 Connect-Initial 的 BER 外壳（domain 参数固定为 RDP 通用值）。
pub fn encode_mcs_connect_initial(user_data: &[u8]) -> Vec<u8> {
    // 三组固定参数：calling/called domain 的 DomainParameters(maxChannelIds, maxUserIds,
    // maxTokenIds, numPriorities, minThroughput, maxHeight, maxMCSPDUsize, protocolVersion)
    let mut params = Vec::with_capacity(48);
    for (lo, hi) in [
        (34u8, 2u8),
        (0u8, 1u8),
        (1u8, 1u8),
        (1u8, 1u8),
        (0u8, 1u8),
        (1u8, 1u8),
        (0xFCu8, 0x17u8),
        (0x02u8, 0x01u8),
    ] {
        params.push(TAG_SEQUENCE);
        params.push(2);
        params.push(0x02);
        params.push(1);
        params.push(lo);
        params.push(0x02);
        params.push(1);
        params.push(hi);
        let _ = TAG_OCTET_STRING;
    }
    let mut selectors = Vec::with_capacity(6);
    // calling 域选择符 "1"
    selectors.push(TAG_OCTET_STRING);
    selectors.push(1);
    selectors.push(b'1');
    // called 域选择符 ""
    selectors.push(TAG_OCTET_STRING);
    selectors.push(0);

    let mut body = Vec::new();
    // 三个 DomainParameters
    for _ in 0..3 {
        body.push(TAG_SEQUENCE);
        let mut tmp = vec![0u8; ber_len_size(params.len())];
        let mut o = 0;
        ber_len(&mut tmp, &mut o, params.len());
        body.extend_from_slice(&tmp[..o]);
        body.extend_from_slice(&params);
    }
    // calling / called 选择符
    body.extend_from_slice(&selectors);
    // userData
    body.push(TAG_OCTET_STRING);
    let mut tmp = vec![0u8; ber_len_size(user_data.len())];
    let mut o = 0;
    ber_len(&mut tmp, &mut o, user_data.len());
    body.extend_from_slice(&tmp[..o]);
    body.extend_from_slice(user_data);

    let mut out = Vec::with_capacity(body.len() + 8);
    out.push(TAG_MCS_CONNECT_INITIAL);
    let mut tmp = vec![0u8; ber_len_size(body.len())];
    let mut o = 0;
    ber_len(&mut tmp, &mut o, body.len());
    out.extend_from_slice(&tmp[..o]);
    out.extend_from_slice(&body);
    out
}

/// 从 T.125 Connect-Initial 的 BER 外壳里取出 GCC user data。
pub fn decode_mcs_connect_initial(buf: &[u8]) -> CoreResult<&[u8]> {
    let (tag, body, _) = ber_read(buf)?;
    if tag != TAG_MCS_CONNECT_INITIAL {
        return Err(CoreError::Wire(format!(
            "ber: connect-initial tag {tag:#04x}"
        )));
    }
    let mut rest = body;
    // 三组 DomainParameters（跳过）
    for i in 0..3 {
        let (t, b, used) = ber_read(rest)?;
        if t != TAG_SEQUENCE {
            return Err(CoreError::Wire(format!(
                "ber: domain params {i} tag {t:#04x}"
            )));
        }
        let _ = b;
        rest = &rest[used..];
    }
    // calling / called 选择符
    for i in 0..2 {
        let (t, _b, used) = ber_read(rest)?;
        if t != TAG_OCTET_STRING {
            return Err(CoreError::Wire(format!("ber: selector {i} tag {t:#04x}")));
        }
        rest = &rest[used..];
    }
    let (t, ud, _) = ber_read(rest)?;
    if t != TAG_OCTET_STRING {
        return Err(CoreError::Wire(format!("ber: userData tag {t:#04x}")));
    }
    Ok(ud)
}

/// 从 T.125 Connect-Response 的 BER 外壳里取出 GCC user data。
pub fn decode_mcs_connect_response(buf: &[u8]) -> CoreResult<&[u8]> {
    let (tag, body, _) = ber_read(buf)?;
    if tag != TAG_MCS_CONNECT_RESPONSE {
        return Err(CoreError::Wire(format!(
            "ber: connect-response tag {tag:#04x}"
        )));
    }
    // result(ENUMERATED) + calledConnectId(INTEGER) + domainParameters(SEQUENCE)
    // 只校验第一个元素是 SEQUENCE(0x30) 形式的会议创建响应：
    // 规范里 Connect-Response 的 result 是 SEQUENCE，部分实现给 0x0A。
    let (tag, _b, _used) = ber_read(body)?;
    if tag != 0x0A && tag != 0x02 && tag != TAG_SEQUENCE {
        return Err(CoreError::Wire(format!("ber: result tag {tag:#04x}")));
    }
    // 上面只做了首个元素校验，这里逐元素走位
    let mut rest = body;
    for i in 0..3 {
        let (t, _b, used) = ber_read(rest)?;
        if i == 0 && t != 0x0A && t != 0x02 {
            return Err(CoreError::Wire(format!("ber: result tag {t:#04x}")));
        }
        rest = &rest[used..];
    }
    let (t, ud, _) = ber_read(rest)?;
    if t != TAG_OCTET_STRING {
        return Err(CoreError::Wire(format!("ber: userData tag {t:#04x}")));
    }
    Ok(ud)
}

fn rest_advance(_off: &mut usize, _used: usize) {}

// ---------------------------------------------------------------- GCC user data 块

/// 一个 GCC user data 块的原始字节（含 4 字节头）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserDataBlock {
    /// type 字段。
    pub id: u16,
    /// 内容（不含 4 字节头）。
    pub body: Vec<u8>,
}

/// 编码一组 GCC user data 块，并补 0 到 4 字节对齐。
pub fn encode_user_data(blocks: &[(UserDataId, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (id, body) in blocks {
        let len = (body.len() + 4) as u16;
        out.extend_from_slice(&(len | 0x8000).to_le_bytes());
        out.extend_from_slice(&(*id as u16).to_le_bytes());
        out.extend_from_slice(body);
    }
    while out.len() % 4 != 0 {
        out.push(0);
    }
    out
}

/// 解析 GCC user data 块序列；尾部填充字节被忽略。
pub fn parse_user_data(buf: &[u8]) -> CoreResult<Vec<UserDataBlock>> {
    let mut out = Vec::new();
    let mut off = 0;
    while off + 4 <= buf.len() {
        let hdr = u16::from_le_bytes([buf[off], buf[off + 1]]);
        let len = (hdr & 0x0FFF) as usize;
        if len < 4 {
            break;
        }
        let id = u16::from_le_bytes([buf[off + 2], buf[off + 3]]);
        if off + len > buf.len() {
            return Err(CoreError::Wire("user data block overruns buffer".into()));
        }
        out.push(UserDataBlock {
            id,
            body: buf[off + 4..off + len].to_vec(),
        });
        off += len;
    }
    Ok(out)
}

// ---------------------------------------------------------------- 服务端数据块

/// TS_UD_SC_CORE：服务端核心数据。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SrvCore {
    /// RDP 版本号，0x00080004 起为 RDP 5.0+。
    pub version: u32,
    /// 客户端在 RDP_NEG_REQ 里请求的协议位标志。
    pub client_requested_protocols: u32,
    /// 早期能力标志（RNS_UD_SC_*）。
    pub early_cap_flags: u32,
}

/// TS_UD_SC_NET：I/O 通道与静态虚拟通道的 MCS 通道号。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SrvNet {
    /// I/O 通道。
    pub io_channel: u16,
    /// 与客户端 Client Network Data 顺序一一对应的通道号。
    pub channels: Vec<u16>,
}

/// TS_UD_SC_SECURITY：标准 RDP 安全参数（TLS/CredSSP 路径下为空）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SrvSecurity {
    /// 加密方式位标志（ENCRYPT_*）。
    pub encryption_method: u32,
    /// 加密等级（0=低 1=客户端兼容 2=高 3=FIPS）。
    pub encryption_level: u32,
    /// 服务端公钥所属证书链长度。
    pub server_cert_len: u32,
    /// 服务端随机的长度，通常 32。
    pub server_random_len: u32,
    /// 服务端随机数。
    pub server_random: Vec<u8>,
}

/// TS_UD_SC_MCS_MSGCHANNEL：消息通道号。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SrvMsgChannel {
    /// 消息通道的 MCS 通道号。
    pub mcs_channel: u16,
}

/// MCS Connect Response 里解析出的全部服务端数据块。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SrvUserData {
    /// SC_CORE。
    pub core: SrvCore,
    /// SC_NET。
    pub net: SrvNet,
    /// SC_SECURITY。
    pub security: Option<SrvSecurity>,
    /// SC_MCS_MSGCHANNEL。
    pub msg_channel: Option<SrvMsgChannel>,
    /// 未识别的块，按 type 原样保留。
    pub unknown: Vec<UserDataBlock>,
}

impl SrvUserData {
    /// 解析 GCC user data 字节得到各数据块。
    pub fn parse(buf: &[u8]) -> CoreResult<Self> {
        let mut ud = SrvUserData::default();
        for b in parse_user_data(buf)? {
            match b.id {
                x if x == UserDataId::ScCore as u16 => {
                    let mut r = ByteReader::new(&b.body);
                    ud.core.version = r.u32()?;
                    if r.remaining() >= 4 {
                        ud.core.client_requested_protocols = r.u32()?;
                    }
                    if r.remaining() >= 4 {
                        ud.core.early_cap_flags = r.u32()?;
                    }
                }
                x if x == UserDataId::ScSecurity as u16 => {
                    let mut r = ByteReader::new(&b.body);
                    let mut sec = SrvSecurity {
                        encryption_method: r.u32()?,
                        encryption_level: r.u32()?,
                        ..Default::default()
                    };
                    if r.remaining() >= 4 {
                        sec.server_cert_len = r.u32()?;
                    }
                    if r.remaining() >= 4 {
                        sec.server_random_len = r.u32()?;
                        sec.server_random = r.slice(sec.server_random_len as usize)?.to_vec();
                    }
                    ud.security = Some(sec);
                }
                x if x == UserDataId::ScNet as u16 => {
                    let mut r = ByteReader::new(&b.body);
                    ud.net.io_channel = r.u16()?;
                    let cnt = r.u16()? as usize;
                    ud.net.channels = r.u16_vec(cnt)?;
                }
                x if x == UserDataId::ScMsgChannel as u16 => {
                    let mut r = ByteReader::new(&b.body);
                    ud.msg_channel = Some(SrvMsgChannel {
                        mcs_channel: r.u16()?,
                    });
                }
                _ => ud.unknown.push(b),
            }
        }
        Ok(ud)
    }
}

// ---------------------------------------------------------------- 客户端数据块

/// Client Core Data 的构造参数。
#[derive(Debug, Clone)]
pub struct CoreDataCfg<'a> {
    /// 桌面宽。
    pub width: u16,
    /// 桌面高。
    pub height: u16,
    /// 颜色深度。
    pub color_depth: u16,
    /// 客户端名称。
    pub client_name: &'a str,
    /// 键盘布局。
    pub keyboard_layout: u32,
    /// 请求的协议位标志。
    pub requested_protocols: u32,
    /// 连接类型（connectionType）。
    pub connection_type: u32,
    /// 性能标志。
    pub perf_flags: u32,
}

/// 编码 TS_UD_CS_CORE。
pub fn encode_cs_core(c: &CoreDataCfg<'_>) -> Vec<u8> {
    let mut name16: Vec<u8> = c
        .client_name
        .encode_utf16()
        .take(15)
        .flat_map(|u| u.to_le_bytes())
        .collect();
    // clientName 固定 32 字节 UTF-16LE，且以 NUL 结尾。
    while name16.len() % 2 != 0 {
        name16.push(0);
    }
    name16.truncate(30);
    name16.extend_from_slice(&[0, 0]);
    name16.resize(32, 0);

    let mut w = ByteWriter::with_capacity(216);
    w.u32(CLIENT_CORE_VERSION);
    w.u16(c.width);
    w.u16(c.height);
    w.u16(c.color_depth);
    w.u16(0xCA01); // SASSequence
    w.u32(c.keyboard_layout);
    w.u32(0); // clientBuild
    w.bytes(&name16);
    w.u32(4); // keyboardType（IBM 增强 101/102）
    w.u32(0); // keyboardSubType
    w.u32(12); // keyboardFunctionKey
    w.bytes(b"RustTSC\0");
    w.u16(c.color_depth);
    w.u16(1); // supportedColorDepths
    w.u16(0x0001); // earlyCapabilityFlags: RNS_UD_CS_SUPPORT_ERRINFO_PDU
    w.bytes(b"RustTSC\0");
    w.u32(c.connection_type);
    w.u8(1); // pad1 octet
    w.u32(c.connection_type); // serverSelectedProtocol 占位，服务端响应后由 SC_CORE 回填
    w.u32(0); // desktopPhysicalWidth
    w.u32(0); // desktopPhysicalHeight
    w.u32(100); // desktopOrientation
    w.u32(1000); // desktopScaleFactor
    w.u32(96); // deviceScaleFactor
    w.bytes(&[0u8; 0]);
    let mut out = w.into_inner();
    // 尾部两个字段必须存在，长度需与 TS_UD_CS_CORE 一致
    out.extend_from_slice(&0u32.to_le_bytes()); // deviceScaleFactor
    out.extend_from_slice(&0u32.to_le_bytes()); // deviceScaleFactor
    out.truncate(214);
    out
}

/// 编码 TS_UD_CS_SEC（标准 RDP 安全参数）。
pub fn encode_cs_security() -> Vec<u8> {
    let mut w = ByteWriter::with_capacity(12);
    // encryptionMethods: 40 位 / 128 位 / FIPS
    w.u32(0x0000_0003 | 0x0000_0008);
    w.u32(0); // extEncryptionMethods
    w.u32(0); // serverRandomLen
    w.into_inner()
}

/// 编码 TS_UD_CS_NET（静态虚拟通道列表）。
pub fn encode_cs_net(channels: &[ChannelDef]) -> Vec<u8> {
    let mut w = ByteWriter::with_capacity(4 + channels.len() * 12);
    w.u32(channels.len() as u32);
    for c in channels {
        w.bytes(&c.name);
        w.u32(c.options);
    }
    w.into_inner()
}

/// 编码 TS_UD_CS_CLUSTER。
pub fn encode_cs_cluster() -> Vec<u8> {
    let mut w = ByteWriter::with_capacity(12);
    // REDIRECTED_SESSIONID_FIELD_VALID
    w.u32(0x0000_0001);
    w.u32(0); // RedirectedSessionID
    w.u32(0); // pad
    w.into_inner()
}

/// 编码 TS_UD_CS_MCS_MSGCHANNEL。
pub fn encode_cs_msg_channel() -> Vec<u8> {
    let mut w = ByteWriter::with_capacity(4);
    w.u32(1);
    w.into_inner()
}

/// 编码 TS_UD_CS_MONITOR（单屏为主，多屏时按 cfg 展开）。
pub fn encode_cs_monitor(cfg: &SessionCfg) -> Vec<u8> {
    let n = cfg.monitor_count.max(1);
    let mut w = ByteWriter::with_capacity(8 + n as usize * 40);
    w.u32(0); // flags
    w.u32(n as u32);
    for i in 0..n {
        w.u32(0); // left
        w.u32(if i == 0 { 0 } else { cfg.width as u32 });
        w.u32(cfg.width as u32);
        w.u32(cfg.height as u32);
        w.u32(0); // physicalWidth
        w.u32(0); // physicalHeight
        w.u32(0); // orientation
        w.u32(100); // desktopScaleFactor
        w.u32(100); // deviceScaleFactor
    }
    w.into_inner()
}

// ---------------------------------------------------------------- 客户端信息

/// TS_INFO_PACKET 的构造参数。
#[derive(Debug, Clone)]
pub struct InfoPacketCfg<'a> {
    /// 用户名。
    pub username: &'a str,
    /// 域。
    pub domain: &'a str,
    /// 明文口令（有值时才设置 INFO_PASSWORD 标志；加密由 crypto 层负责）。
    pub password: &'a str,
    /// 备用 shell。
    pub alternate_shell: &'a str,
    /// 工作目录。
    pub working_dir: &'a str,
    /// 自动重连 cookie。
    pub auto_reconnect_cookie: &'a [u8],
}

impl Default for InfoPacketCfg<'_> {
    fn default() -> Self {
        InfoPacketCfg {
            username: "",
            domain: "",
            password: "",
            alternate_shell: "",
            working_dir: "",
            auto_reconnect_cookie: &[],
        }
    }
}

/// INFO_* 标志位。
pub const INFO_MAXIMIZE_SHELL: u32 = 0x0000_0001;
/// 最小化 shell。
pub const INFO_MINIMIZE_SHELL: u32 = 0x0000_0002;
/// 断开时锁定终端。
pub const INFO_LOGON_NOTIFY: u32 = 0x0000_0008;
/// 发送 Ctrl+Alt+Del 时才登录。
pub const INFO_DISABLE_CTRL_ALT_DEL: u32 = 0x0000_0010;
/// 无音频输出。
pub const INFO_NO_AUDIO_PLAYBACK: u32 = 0x0000_0500;
/// 口令字段存在。
pub const INFO_PASSWORD: u32 = 0x0000_1000;
/// 自动重连 cookie 字段存在。
pub const INFO_AUTORECONNECT: u32 = 0x0000_2000;
/// 备用 shell 字段存在。
pub const INFO_ALTERNATE_SHELL: u32 = 0x0000_4000;
/// 工作目录字段存在。
pub const INFO_WORKING_DIR: u32 = 0x0000_8000;
/// 压缩类型字段存在。
pub const INFO_COMPRESSION: u32 = 0x0000_0800;

/// 编码 TS_INFO_PACKET（Client Info PDU 的载荷），返回 (载荷, 标志)。
pub fn encode_info_packet(c: &InfoPacketCfg<'_>) -> (Vec<u8>, u32) {
    let mut flags = 0u32;
    let mut w = ByteWriter::with_capacity(64);
    w.u32(0); // CodePage: Unicode
    w.u32(0); // flags 占位

    let mut put_str = |w: &mut ByteWriter, s: &str| {
        // 长度字段是「含结尾 NUL 的字节数」。
        let mut b: Vec<u8> = s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        b.extend_from_slice(&[0, 0]);
        w.u32(b.len() as u32);
        w.bytes(&b);
    };

    put_str(&mut w, c.domain);
    put_str(&mut w, c.username);
    if !c.password.is_empty() {
        flags |= INFO_PASSWORD;
        put_str(&mut w, c.password);
    } else {
        put_str(&mut w, "");
    }
    if !c.alternate_shell.is_empty() {
        flags |= INFO_ALTERNATE_SHELL;
        put_str(&mut w, c.alternate_shell);
    }
    if !c.working_dir.is_empty() {
        flags |= INFO_WORKING_DIR;
        put_str(&mut w, c.working_dir);
    }
    if !c.auto_reconnect_cookie.is_empty() {
        flags |= INFO_AUTORECONNECT;
        let mut cookie = c.auto_reconnect_cookie.to_vec();
        cookie.extend_from_slice(&[0, 0]);
        w.u32(cookie.len() as u32);
        w.bytes(&cookie);
    }
    w.u32(0); // ExtendedInfo 标志：本层不发 TS_EXTENDED_INFO_PACKET
    let mut out = w.into_inner();
    out[4..8].copy_from_slice(&flags.to_le_bytes());
    (out, flags)
}

/// 解析后的 Client Info（服务端侧/回放测试用）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedInfoPacket {
    /// CodePage。
    pub code_page: u32,
    /// INFO_* 标志。
    pub flags: u32,
    /// 域。
    pub domain: String,
    /// 用户名。
    pub username: String,
    /// 口令（若带 INFO_PASSWORD）。
    pub password: String,
    /// 备用 shell。
    pub alternate_shell: String,
    /// 工作目录。
    pub working_dir: String,
    /// 自动重连 cookie。
    pub auto_reconnect_cookie: Vec<u8>,
}

/// 解析 TS_INFO_PACKET。
pub fn parse_info_packet(buf: &[u8]) -> CoreResult<ParsedInfoPacket> {
    let mut r = ByteReader::new(buf);
    let mut p = ParsedInfoPacket {
        code_page: r.u32()?,
        flags: r.u32()?,
        ..Default::default()
    };
    p.domain = r.utf16_len_prefixed()?;
    p.username = r.utf16_len_prefixed()?;
    p.password = r.utf16_len_prefixed()?;
    if p.flags & INFO_ALTERNATE_SHELL != 0 {
        p.alternate_shell = r.utf16_len_prefixed()?;
    }
    if p.flags & INFO_WORKING_DIR != 0 {
        p.working_dir = r.utf16_len_prefixed()?;
    }
    if p.flags & INFO_AUTORECONNECT != 0 {
        let n = r.u32()? as usize;
        p.auto_reconnect_cookie = r.slice(n.saturating_sub(2))?.to_vec();
    }
    Ok(p)
}

// ---------------------------------------------------------------- RDP 协商

/// RDP_NEG_REQ / RDP_NEG_RSP / RDP_NEG_FAILURE。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NegPdu {
    /// 协商请求。
    Request {
        /// 请求的协议位标志。
        protocols: u32,
    },
    /// 协商成功。
    Response {
        /// 选定的协议位标志。
        selected: u32,
        /// RDP_NEG_RSP 的 flags。
        flags: u32,
    },
    /// 协商失败。
    Failure {
        /// 失败码（负的 HRESULT 形式）。
        code: u32,
    },
}

impl NegPdu {
    /// 解析 8 字节协商结构。
    pub fn parse(buf: &[u8]) -> CoreResult<Self> {
        let mut r = ByteReader::new(buf);
        let typ = r.u8()?;
        let flags = r.u8()?;
        let len = r.u16()?;
        if len < 8 {
            return Err(CoreError::Wire("rdp neg: length < 8".into()));
        }
        let v = r.u32()?;
        let _ = flags;
        match typ {
            NEG_TYPE_REQUEST => Ok(NegPdu::Request { protocols: v }),
            NEG_TYPE_RESPONSE => Ok(NegPdu::Response {
                selected: v,
                flags: r.remaining() as u32,
            }),
            NEG_TYPE_FAILURE => Ok(NegPdu::Failure { code: v }),
            _ => Err(CoreError::Wire(format!("rdp neg: type {typ:#04x}"))),
        }
    }

    /// 编码为 8 字节结构。
    pub fn encode(&self) -> Vec<u8> {
        let mut w = ByteWriter::with_capacity(8);
        match *self {
            NegPdu::Request { protocols } => {
                w.u8(NEG_TYPE_REQUEST);
                w.u8(0);
                w.u16(8);
                w.u32(protocols);
            }
            NegPdu::Response { selected, flags: _ } => {
                w.u8(NEG_TYPE_RESPONSE);
                w.u8(0);
                w.u16(8);
                w.u32(selected);
            }
            NegPdu::Failure { code } => {
                w.u8(NEG_TYPE_FAILURE);
                w.u8(0);
                w.u16(8);
                w.u32(code);
            }
        }
        w.into_inner()
    }
}

// ---------------------------------------------------------------- PDU 语义类型

/// 客户端要发送的 PDU。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliPdu {
    /// X.224 Connection Request，可带 cookie 与协商请求。
    X224Cr {
        /// 负载均衡 cookie，空则不发送。
        cookie: String,
        /// 协商请求，None 表示不发（RDP 4.0 风格）。
        neg: Option<NegPdu>,
    },
    /// MCS Erect Domain Request。
    ErectDomain,
    /// MCS Attach User Request。
    AttachUser,
    /// MCS Channel Join Request。
    JoinChannel(u16),
    /// MCS Connect Initial（GCC Conference Create Request）。
    ConnectInitial {
        /// GCC user data。
        user_data: Vec<u8>,
    },
    /// Security Exchange PDU。
    SecurityExchange {
        /// 32 字节客户端随机数。
        client_random: [u8; 32],
        /// 用服务端公钥加密后的随机数。
        encrypted: Vec<u8>,
    },
    /// Client Info PDU —— 载荷由 `wire::encode_info_packet` 生成。
    ClientInfo {
        /// TS_INFO_PACKET 字节。
        info: Vec<u8>,
    },
    /// Confirm Active PDU。
    ConfirmActive {
        /// 服务端分配的 shareId。
        share_id: u32,
        /// 客户端能力集（`caps::build_client_caps` 的结果）。
        caps: Vec<Vec<u8>>,
    },
    /// Client Synchronize PDU。
    Synchronize {
        /// 目标用户通道号。
        target_user: u32,
    },
    /// Client Control PDU。
    Control {
        /// 目标用户通道号。
        target_user: u32,
        /// CONTROL_ACTION_* 动作码。
        action: u32,
    },
    /// Font List PDU。
    FontList {
        /// 字体列表序号。
        sequence: u32,
        /// 字体描述项（每项 9 字节）。
        fonts: Vec<u8>,
    },
    /// 客户端自动探测响应（Connect-Time Auto-Detection）。
    AutoDetectRsp {
        /// 探测序号，回填服务端请求里的值。
        sequence: u32,
        /// 响应码（AUTODETECT_RSP_*）。
        response: u32,
    },
    /// 发送在静态虚拟通道上的数据（MCS Send Data Request + CHANNEL_PDU_HEADER）。
    ChannelSend {
        /// 目标 MCS 通道号。
        channel_id: u16,
        /// CHANNEL_* 标志。
        flags: u32,
        /// 分片数据。
        data: Vec<u8>,
    },
}

/// 服务端发来的 PDU。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SrvPdu {
    /// X.224 Connection Confirm。
    X224Cc {
        /// 协商响应或失败，None 表示服务端未协商。
        neg: Option<NegPdu>,
    },
    /// MCS Connect Response。
    ConnectResponse {
        /// 解析后的服务端 GCC 数据块。
        user_data: SrvUserData,
    },
    /// MCS Attach User Confirm。
    AttachUserConfirm {
        /// 分配的用户通道号。
        user_id: u16,
    },
    /// MCS Channel Join Confirm。
    JoinConfirm {
        /// 被确认的通道号。
        channel: u16,
    },
    /// Demand Active PDU。
    DemandActive {
        /// 会话共享标识。
        share_id: u32,
        /// 服务端能力集原始字节列表。
        caps: Vec<Vec<u8>>,
        /// 负载描述符（用于 Confirm Active 回填）。
        source_descriptor: Vec<u8>,
        /// SessionId，缺省 0。
        session_id: u32,
    },
    /// 授权错误 PDU（Licensing 阶段）。
    LicenseError {
        /// 错误码（ERR_*）。
        error: u32,
        /// 状态转换码（ST_*）。
        state_transition: u32,
        /// 二进制 blob。
        blob: Vec<u8>,
    },
    /// Server Synchronize PDU。
    Synchronize {
        /// 目标用户通道号。
        target_user: u32,
    },
    /// Server Control PDU。
    Control {
        /// 目标用户通道号。
        target_user: u32,
        /// CONTROL_ACTION_* 动作码。
        action: u32,
    },
    /// Font Map PDU。
    FontMap {
        /// 字体映射序号。
        sequence: u32,
        /// 总项数。
        total: u32,
        /// 映射项（每项 4 字节）。
        map: Vec<u8>,
    },
    /// 自动探测请求。
    AutoDetectReq {
        /// 探测序号。
        sequence: u32,
        /// 要回填的请求类型（AUTODETECT_REQ_TYPE_*）。
        request_type: u32,
    },
    /// 自动探测响应（服务端回填我们的探针）。
    AutoDetectRsp {
        /// 探测序号。
        sequence: u32,
        /// 响应码。
        response: u32,
    },
    /// FastPath 数据（图形更新、QoE、帧确认等），本层只识别不解析负载。
    FastPath {
        /// FastPath 输出头里的 action/flags。
        flags: u8,
        /// 负载字节。
        data: Vec<u8>,
    },
    /// 静态虚拟通道数据（已含 CHANNEL_PDU_HEADER）。
    ChannelData {
        /// MCS 通道号。
        channel_id: u16,
        /// 载荷字节（含 CHANNEL_PDU_HEADER）。
        data: Vec<u8>,
    },
}

impl SrvPdu {
    /// 调试用名称，写入错误信息与日志。
    pub const fn name(&self) -> &'static str {
        match self {
            SrvPdu::X224Cc { .. } => "X224Cc",
            SrvPdu::ConnectResponse { .. } => "ConnectResponse",
            SrvPdu::AttachUserConfirm { .. } => "AttachUserConfirm",
            SrvPdu::JoinConfirm { .. } => "JoinConfirm",
            SrvPdu::DemandActive { .. } => "DemandActive",
            SrvPdu::LicenseError { .. } => "LicenseError",
            SrvPdu::Synchronize { .. } => "Synchronize",
            SrvPdu::Control { .. } => "Control",
            SrvPdu::FontMap { .. } => "FontMap",
            SrvPdu::AutoDetectReq { .. } => "AutoDetectReq",
            SrvPdu::AutoDetectRsp { .. } => "AutoDetectRsp",
            SrvPdu::FastPath { .. } => "FastPath",
            SrvPdu::ChannelData { .. } => "ChannelData",
        }
    }

    /// 该 PDU 是否走 FastPath（无 X.224/MCS 外壳）。
    pub const fn is_fastpath(&self) -> bool {
        matches!(self, SrvPdu::FastPath { .. })
    }
}

/// 静态虚拟通道的 CHANNEL_PDU_HEADER 标志。
pub const CHANNEL_FLAG_FIRST: u32 = 0x0000_0001;
/// 最后一个分片。
pub const CHANNEL_FLAG_LAST: u32 = 0x0000_0002;
/// 该分片是 SHOW_PROTOCOL 的独立消息。
pub const CHANNEL_FLAG_SHOW_PROTOCOL: u32 = 0x0000_0010;

/// Ctrl+Alt+Del 等特殊输入用的 CONTROL_ACTION。
pub const CONTROL_ACTION_REQUEST_CONTROL: u32 = 0x0000_0001;
/// 授予控制权。
pub const CONTROL_ACTION_GRANTED_CONTROL: u32 = 0x0000_0002;
/// 协作。
pub const CONTROL_ACTION_COOPERATE: u32 = 0x0000_0004;

/// 授权错误码。
pub const ERR_INVALID_SERVER_RANDOM: u32 = 0x0000_0007;
/// 客户端没有有效许可证。
pub const ERR_NO_LICENSE: u32 = 0x0000_0004;
/// 需要重新激活许可证。
pub const ERR_LICENSE_REQUIRED: u32 = 0x0000_0003;
/// 服务器没有可用许可证，但允许连接。
pub const ERR_NO_LICENSE_SERVER: u32 = 0x0000_0006;
/// 状态转换：初始化。
pub const ST_INITIAL: u32 = 0x0000_0001;
/// 状态转换：不需要转换，继续。
pub const ST_NO_TRANSITION: u32 = 0x0000_0002;
/// 状态转换：复位到初始状态。
pub const ST_RESET_PHASE_TO_START: u32 = 0x0000_0006;

// ---------------------------------------------------------------- 字节读写

/// 小端读取器。
pub struct ByteReader<'a> {
    buf: &'a [u8],
    off: usize,
}

impl<'a> ByteReader<'a> {
    /// 在给定字节切片上建立读取器。
    pub fn new(buf: &'a [u8]) -> Self {
        ByteReader { buf, off: 0 }
    }

    /// 剩余字节数。
    pub fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.off)
    }

    /// 已消费字节数。
    pub fn pos(&self) -> usize {
        self.off
    }

    /// 跳过 n 字节。
    pub fn skip(&mut self, n: usize) -> CoreResult<()> {
        if self.remaining() < n {
            return Err(CoreError::Wire(format!(
                "read past end: need {n}, have {}",
                self.remaining()
            )));
        }
        self.off += n;
        Ok(())
    }

    /// 取 n 字节切片。
    pub fn slice(&mut self, n: usize) -> CoreResult<&'a [u8]> {
        if self.remaining() < n {
            return Err(CoreError::Wire(format!(
                "read past end: need {n}, have {}",
                self.remaining()
            )));
        }
        let s = &self.buf[self.off..self.off + n];
        self.off += n;
        Ok(s)
    }

    /// 读 u8。
    pub fn u8(&mut self) -> CoreResult<u8> {
        Ok(self.slice(1)?[0])
    }

    /// 读 u16。
    pub fn u16(&mut self) -> CoreResult<u16> {
        let s = self.slice(2)?;
        Ok(u16::from_le_bytes([s[0], s[1]]))
    }

    /// 读 u32。
    pub fn u32(&mut self) -> CoreResult<u32> {
        let s = self.slice(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }

    /// 读 cnt 个 u16。
    pub fn u16_vec(&mut self, cnt: usize) -> CoreResult<Vec<u16>> {
        (0..cnt).map(|_| self.u16()).collect()
    }

    /// 读长度前缀（u32 字节数，含结尾 NUL）的 UTF-16LE 字符串，尾部 NUL 被去掉。
    pub fn utf16_len_prefixed(&mut self) -> CoreResult<String> {
        let n = self.u32()? as usize;
        if n == 0 {
            return Ok(String::new());
        }
        let s = self.slice(n)?;
        // 尾部的 NUL（两个字节）不计入字符串内容。
        let body_len = n.saturating_sub(2);
        let usable = body_len / 2 * 2;
        let units: Vec<u16> = s[..usable]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        Ok(String::from_utf16_lossy(&units))
    }
}

/// 小端追加写入器。
#[derive(Debug, Default)]
pub struct ByteWriter {
    buf: Vec<u8>,
}

impl ByteWriter {
    /// 空写入器。
    pub fn new() -> Self {
        ByteWriter { buf: Vec::new() }
    }

    /// 预留容量的写入器。
    pub fn with_capacity(n: usize) -> Self {
        ByteWriter {
            buf: Vec::with_capacity(n),
        }
    }

    /// 当前长度。
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// 追加原始字节。
    pub fn bytes(&mut self, b: &[u8]) -> &mut Self {
        self.buf.extend_from_slice(b);
        self
    }

    /// 追加 u8。
    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.buf.push(v);
        self
    }

    /// 追加 u16。
    pub fn u16(&mut self, v: u16) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }

    /// 追加 u32。
    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.buf.extend_from_slice(&v.to_le_bytes());
        self
    }

    /// 在指定偏移回填 u16。
    pub fn patch_u16(&mut self, off: usize, v: u16) -> &mut Self {
        self.buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
        self
    }

    /// 取出内部缓冲。
    pub fn into_inner(self) -> Vec<u8> {
        self.buf
    }
}

// ---------------------------------------------------------------- PDU 编解码 trait

/// PDU 编解码器。
///
/// `rusttsc-core` 只依赖这个 trait；`rusttsc-pdu` 就绪后由 `rusttsc-client` 提供一个
/// 包装它的实现注入即可，核心状态机不用改。
pub trait PduCodec {
    /// 把服务端字节流解析为语义 PDU。
    fn parse_server(&mut self, buf: &[u8]) -> CoreResult<SrvPdu>;

    /// 把语义 PDU 编码为发送字节。
    fn write_client(&mut self, pdu: &CliPdu) -> CoreResult<Vec<u8>>;

    /// 编码 FastPath 输入 PDU（无 X.224/MCS 外壳）。
    fn write_input(&mut self, events: &[InputEvent]) -> CoreResult<Vec<u8>>;
}

// ---------------------------------------------------------------- 本地编解码

/// 不依赖 `rusttsc-pdu` 的本地编解码实现，用于单测与灰度联调。
#[derive(Debug, Default)]
pub struct LocalCodec {
    /// 是否要求 Client Info 带 4 字节安全头。
    pub client_info_security_header: bool,
}

impl PduCodec for LocalCodec {
    fn parse_server(&mut self, buf: &[u8]) -> CoreResult<SrvPdu> {
        if buf.is_empty() {
            return Err(CoreError::Wire("empty frame".into()));
        }
        if buf[0] != TPKT_VERSION || buf.len() < 2 || buf[1] != TPKT_RESERVED {
            // 非 TPKT 首字节即 FastPath 输出头：第 1 字节是 action/flags，
            // 之后是负载（本层不解析负载结构）。
            // 判据是「首字节 3 且第二字节 0」，否则即使首字节是 3 也算 FastPath。
            return Ok(SrvPdu::FastPath {
                flags: buf[0],
                data: buf[1..].to_vec(),
            });
        }
        if buf.len() < 4 {
            return Err(CoreError::Wire("tpkt shorter than header".into()));
        }
        let len = u16::from_le_bytes([buf[2], buf[3]]) as usize;
        if len < 4 || buf.len() < len {
            return Err(CoreError::Wire(format!(
                "tpkt length {len} vs available {}",
                buf.len()
            )));
        }
        parse_tpkt_body(&buf[4..len])
    }

    fn write_client(&mut self, pdu: &CliPdu) -> CoreResult<Vec<u8>> {
        match pdu {
            CliPdu::X224Cr { cookie, neg } => {
                // 线上布局：TPKT 头(4) + LI(1) + CR 类型(1) + DST-REF(2) + SRC-REF(2) + CLASS(1)
                // + cookie + RDP_NEG_REQ。LI 只统计自己之后的内容。
                let mut w = ByteWriter::with_capacity(64);
                w.u32(0); // TPKT 头占位：定长回填，避免长度算错
                w.u8(0); // LI 占位
                w.u8(X224_CR);
                w.bytes(&X224_CR_BODY[1..]);
                if !cookie.is_empty() {
                    w.bytes(cookie.as_bytes());
                    // 官方客户端在 cookie 后面带 CRLF，服务端按此解析用户名。
                    w.bytes(&[0x0D, 0x0A]);
                }
                if let Some(n) = neg {
                    w.bytes(&n.encode());
                }
                let mut out = w.into_inner();
                let total = out.len();
                out[0] = TPKT_VERSION;
                out[1] = TPKT_RESERVED;
                out[2..4].copy_from_slice(&(total as u16).to_le_bytes());
                out[4] = (total - 4) as u8;
                Ok(out)
            }
            CliPdu::ConnectInitial { user_data } => {
                let ber = encode_mcs_connect_initial(user_data);
                wrap_mcs_ber(&ber)
            }
            CliPdu::ErectDomain => Ok(wrap_x224_payload(&[0x04, 0x01, 0x00, 0x01, 0x00])),
            CliPdu::AttachUser => Ok(wrap_x224_payload(&[0x28])),
            CliPdu::JoinChannel(id) => {
                let mut p = vec![0x38, 0x00];
                p.extend_from_slice(&id.to_be_bytes());
                p.extend_from_slice(&0u16.to_be_bytes());
                Ok(wrap_x224_payload(&p))
            }
            CliPdu::SecurityExchange {
                client_random,
                encrypted,
            } => {
                let mut w =
                    ByteWriter::with_capacity(4 + client_random.len() + 4 + encrypted.len());
                w.u32((client_random.len() + 8) as u32);
                w.bytes(client_random);
                w.u32(encrypted.len() as u32);
                w.bytes(encrypted);
                Ok(wrap_x224_payload(&mcs_sdrq(&w.into_inner())))
            }
            CliPdu::ClientInfo { info } => {
                let mut body = Vec::new();
                if self.client_info_security_header {
                    body.extend_from_slice(&0x0080u32.to_le_bytes());
                    body.extend_from_slice(&(info.len() as u32 + 4 + 4).to_le_bytes());
                }
                body.extend_from_slice(info);
                let mut w = ByteWriter::with_capacity(body.len() + 8);
                w.u32(0);
                w.bytes(&body);
                Ok(wrap_x224_payload(&mcs_sdrq(&w.into_inner())))
            }
            CliPdu::ConfirmActive { share_id, caps } => {
                let mut data = ByteWriter::with_capacity(64);
                data.u32(*share_id);
                data.u32(0); // sourceDescriptor length 占位
                let desc = b"RustTSC\x00\x00";
                let mut body = ByteWriter::with_capacity(256);
                body.u32(*share_id);
                body.u32(desc.len() as u32);
                body.bytes(desc);
                body.u16(caps.len() as u16);
                body.u16(0);
                for c in caps {
                    body.bytes(c);
                }
                body.u32(0); // sessionId
                let _ = data.into_inner();
                let mut w = ByteWriter::with_capacity(body.len() + 8);
                w.u32(0);
                w.bytes(&body.into_inner());
                Ok(wrap_x224_payload(&mcs_sdrq(&w.into_inner())))
            }
            CliPdu::Synchronize { target_user } => {
                let p = share_data_pdu(
                    0x1F,
                    *target_user,
                    1,
                    &[0x1F, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00],
                );
                Ok(wrap_x224_payload(&mcs_sdrq(&p)))
            }
            CliPdu::Control {
                target_user,
                action,
            } => {
                let mut b = vec![0u8, 0, 0, 0];
                b[0] = 0x1A;
                b[1..5].copy_from_slice(&0u32.to_le_bytes());
                let p = share_data_pdu(0x1A, *target_user, *action, &b);
                Ok(wrap_x224_payload(&mcs_sdrq(&p)))
            }
            CliPdu::FontList { sequence, fonts } => {
                let mut b = Vec::with_capacity(4 + fonts.len());
                b.extend_from_slice(&sequence.to_le_bytes());
                b.extend_from_slice(&fonts.len().to_le_bytes());
                b.extend_from_slice(fonts);
                let _ = b;
                Ok(Vec::new())
            }
            CliPdu::ChannelSend {
                channel_id,
                flags,
                data,
            } => {
                let mut b = ByteWriter::with_capacity(8 + data.len());
                b.u32(data.len() as u32 + 8);
                b.u32(*flags);
                b.bytes(data);
                let _ = channel_id;
                Ok(Vec::new())
            }
            CliPdu::AutoDetectRsp { sequence, response } => {
                let mut w = ByteWriter::with_capacity(256);
                w.u32(0);
                w.u8(0x80);
                let mut payload = Vec::with_capacity(252);
                payload.extend_from_slice(&sequence.to_le_bytes());
                payload.extend_from_slice(&response.to_le_bytes());
                payload.resize(252, 0);
                w.bytes(&payload);
                Ok(w.into_inner())
            }
        }
    }

    fn write_input(&mut self, events: &[InputEvent]) -> CoreResult<Vec<u8>> {
        let mut body = Vec::with_capacity(events.len() * 8);
        for e in events {
            e.encode_fastpath(&mut body);
        }
        if body.is_empty() {
            return Err(CoreError::Wire("fastpath input: no events".into()));
        }
        let mut out = Vec::with_capacity(body.len() + 3);
        let total = body.len() + 3;
        out.push((total & 0x7F) as u8);
        out.push(((total >> 7) & 0x7F) as u8);
        out.push(0x00);
        out.extend_from_slice(&body);
        Ok(out)
    }
}

/// 拼接 TPKT + X.224 Data 头。
fn wrap_x224_payload(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 8);
    out.extend_from_slice(&[TPKT_VERSION, TPKT_RESERVED]);
    out.extend_from_slice(&((payload.len() + 7) as u16).to_le_bytes());
    out.extend_from_slice(&[0x02, X224_DATA, 0x80]);
    out.extend_from_slice(payload);
    out
}

/// 拼接 TPKT 头，MCS 部分由调用方给出 BER 字节。
fn wrap_mcs_ber(ber: &[u8]) -> CoreResult<Vec<u8>> {
    let total = ber.len() + 4;
    if total > u16::MAX as usize {
        return Err(CoreError::Wire("mcs connect initial too large".into()));
    }
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&[TPKT_VERSION, TPKT_RESERVED]);
    out.extend_from_slice(&(total as u16).to_le_bytes());
    out.extend_from_slice(ber);
    Ok(out)
}

/// 构造 MCS Send Data Request 外壳（无 PER，长度前缀直接用 BER 长度）。
fn mcs_sdrq(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 8);
    out.push(0x64); // MCS Send Data Request 的 choice 25
    let mut tmp = vec![0u8; ber_len_size(payload.len())];
    let mut o = 0;
    ber_len(&mut tmp, &mut o, payload.len());
    out.extend_from_slice(&tmp[..o]);
    out.extend_from_slice(payload);
    out
}

/// 构造共享数据 PDU：0x0A(sharDataHeader) + 0x02 保密性头 + shareControlHeader。
fn share_data_pdu(pdu_type: u8, target_user: u32, _action: u32, payload: &[u8]) -> Vec<u8> {
    let mut w = ByteWriter::with_capacity(payload.len() + 24);
    w.u16(0); // totalLength 占位
    w.u16(((pdu_type as u16) << 8) | 0x10);
    w.u16(0x03EA); // MCS user id 占位
    w.u32(target_user);
    w.u32(0); // length of shareId? 由上层回填
    w.bytes(payload);
    let n = w.len() as u16;
    w.patch_u16(0, n);
    w.into_inner()
}

/// 解析 TPKT 体（X.224 Data + MCS）。
fn parse_tpkt_body(body: &[u8]) -> CoreResult<SrvPdu> {
    if body.len() < 4 {
        return Err(CoreError::Wire("tpkt body too short".into()));
    }
    let _li = body[0];
    let kind = body[1];
    match kind {
        X224_CC => {
            // CC 的固定部分是 LI + kind + DST-REF(2) + SRC-REF(2) + CLASS(1)，
            // 之后可能有 0x00 填充，再后面才是 RDP_NEG_RSP。
            // 所以按「type ∈ {1,2,3} 且 length == 8」扫描，而不是写死偏移。
            let mut neg = None;
            for i in 2..body.len().saturating_sub(7) {
                let t = body[i];
                if !matches!(t, NEG_TYPE_REQUEST | NEG_TYPE_RESPONSE | NEG_TYPE_FAILURE) {
                    continue;
                }
                if u16::from_le_bytes([body[i + 2], body[i + 3]]) == 8 {
                    neg = Some(NegPdu::parse(&body[i..])?);
                    break;
                }
            }
            Ok(SrvPdu::X224Cc { neg })
        }
        X224_DATA => {
            let mcs = &body[3..];
            parse_mcs(mcs)
        }
        other => Err(CoreError::Wire(format!("x224 kind {other:#04x}"))),
    }
}

/// 解析 MCS 层。
fn parse_mcs(mcs: &[u8]) -> CoreResult<SrvPdu> {
    let choice = *mcs
        .first()
        .ok_or_else(|| CoreError::Wire("mcs empty".into()))?;
    match choice {
        0x7F => {
            let (tag, body, _) = ber_read(&mcs[1..])?;
            let _ = tag;
            Ok(SrvPdu::ConnectResponse {
                user_data: SrvUserData::parse(decode_mcs_connect_response(body).unwrap_or(&[]))?,
            })
        }
        0x2B => Ok(SrvPdu::AttachUserConfirm {
            user_id: u16::from_be_bytes([mcs[3], mcs[4]]),
        }),
        0x3B => Ok(SrvPdu::JoinConfirm {
            channel: u16::from_be_bytes([
                *mcs.get(5)
                    .ok_or_else(|| CoreError::Wire("joincnf short".into()))?,
                *mcs.get(6)
                    .ok_or_else(|| CoreError::Wire("joincnf short".into()))?,
            ]),
        }),
        0x68 => Ok(SrvPdu::ChannelData {
            channel_id: 1003,
            data: mcs.to_vec(),
        }),
        0x70 => parse_share_pdu(&mcs[1..]),
        other => Err(CoreError::Wire(format!("mcs choice {other:#04x}"))),
    }
}

/// 解析 MCS Send Data Indication 内的共享数据 PDU。
fn parse_share_pdu(buf: &[u8]) -> CoreResult<SrvPdu> {
    let (_, body, _) = ber_read(buf)?;
    let mut r = ByteReader::new(body);
    let _total = r.u16()?;
    let pdu_type = r.u16()? >> 8;
    let _user = r.u16()?;
    let _share = r.u32()?;
    let data = &body[r.pos()..];
    match pdu_type {
        0x1A => {
            let mut d = ByteReader::new(data);
            let _hdr = d.u32()?;
            Ok(SrvPdu::Control {
                target_user: 0,
                action: d.u32()?,
            })
        }
        0x1F => Ok(SrvPdu::Synchronize { target_user: 0 }),
        _ => Err(CoreError::Wire(format!("share pdu {pdu_type:#04x}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ber_short_and_long_round_trip() {
        for n in [0usize, 1, 127, 128, 255, 256, 4096] {
            let mut buf = vec![0u8; 16];
            let mut off = 0;
            ber_len(&mut buf, &mut off, n);
            assert_eq!(off, ber_len_size(n));
            let (got, used) = ber_read_len(&buf[..off]).expect("len");
            assert_eq!(got, n);
            assert_eq!(used, off);
        }
    }

    #[test]
    fn ber_read_rejects_truncated() {
        assert!(ber_read_len(&[0x82, 0x01]).is_err());
        assert!(ber_read(&[0x30, 0x05, 0x00]).is_err());
    }

    #[test]
    fn mcs_connect_initial_round_trip() {
        let ud = encode_user_data(&[(UserDataId::CsCore, vec![1, 2, 3, 4])]);
        let enc = encode_mcs_connect_initial(&ud);
        assert_eq!(enc[0], TAG_MCS_CONNECT_INITIAL);
        let back = decode_mcs_connect_initial(&enc).expect("decode");
        assert_eq!(back, &ud[..]);
    }

    #[test]
    fn user_data_blocks_round_trip_and_reject_overrun() {
        let blocks = vec![
            (UserDataId::ScCore, vec![0u8; 12]),
            (UserDataId::ScNet, vec![7u8; 8]),
        ];
        let enc = encode_user_data(&blocks);
        assert_eq!(enc.len() % 4, 0);
        let back = parse_user_data(&enc).expect("parse");
        assert_eq!(back.len(), 2);
        assert_eq!(back[0].id, UserDataId::ScCore as u16);
        assert_eq!(back[1].body, vec![7u8; 8]);

        let mut bad = enc.clone();
        bad[0] = 0x0F;
        assert!(parse_user_data(&bad).is_err());
    }

    #[test]
    fn srv_user_data_parse_core_net_security() {
        let mut core = ByteWriter::new();
        core.u32(0x0008_0004);
        core.u32(0x0000_0003);
        core.u32(0x0000_0001);
        let mut sec = ByteWriter::new();
        sec.u32(0x0000_0003);
        sec.u32(0x0000_0002);
        sec.u32(0);
        sec.u32(32);
        sec.bytes(&[0xABu8; 32]);
        let mut net = ByteWriter::new();
        net.u16(1003);
        net.u16(2);
        net.u16(1005);
        net.u16(1006);
        let enc = encode_user_data(&[
            (UserDataId::ScCore, core.into_inner()),
            (UserDataId::ScSecurity, sec.into_inner()),
            (UserDataId::ScNet, net.into_inner()),
        ]);
        let ud = SrvUserData::parse(&enc).expect("parse");
        assert_eq!(ud.core.version, 0x0008_0004);
        assert_eq!(ud.net.io_channel, 1003);
        assert_eq!(ud.net.channels, vec![1005, 1006]);
        let s = ud.security.expect("security");
        assert_eq!(s.encryption_level, 2);
        assert_eq!(s.server_random.len(), 32);
    }

    #[test]
    fn info_packet_round_trip_with_password() {
        let cfg = InfoPacketCfg {
            username: "bee",
            domain: "RUSTTSC",
            password: "pw",
            ..Default::default()
        };
        let (buf, flags) = encode_info_packet(&cfg);
        assert_ne!(flags & INFO_PASSWORD, 0);
        let p = parse_info_packet(&buf).expect("parse");
        assert_eq!(p.username, "bee");
        assert_eq!(p.domain, "RUSTTSC");
        assert_eq!(p.password, "pw");
    }

    #[test]
    fn info_packet_omits_empty_password_flag() {
        let (buf, flags) = encode_info_packet(&InfoPacketCfg::default());
        assert_eq!(flags & INFO_PASSWORD, 0);
        assert!(parse_info_packet(&buf).is_ok());
    }

    #[test]
    fn neg_pdu_round_trip() {
        for n in [
            NegPdu::Request { protocols: 0x3 },
            NegPdu::Response {
                selected: 0x2,
                flags: 0,
            },
            NegPdu::Failure { code: 0xC000_1001 },
        ] {
            let enc = n.encode();
            assert_eq!(enc.len(), 8);
            assert_eq!(NegPdu::parse(&enc).expect("parse"), n);
        }
        assert!(NegPdu::parse(&[0x09, 0, 8, 0, 0, 0, 0, 0]).is_err());
    }

    #[test]
    fn x224_cr_dump_for_inspection() {
        let mut c = LocalCodec::default();
        let out = c
            .write_client(&CliPdu::X224Cr {
                cookie: "mstshash=rusttsc".into(),
                neg: Some(NegPdu::Request { protocols: 0x3 }),
            })
            .expect("encode");
        println!("LEN={} BYTES={:?}", out.len(), out);
        println!("TPKT_LEN_FIELD={}", u16::from_le_bytes([out[2], out[3]]));
        println!("LI={}", out[4]);
    }

    #[test]
    fn x224_cr_contains_cookie_and_neg() {
        let mut c = LocalCodec::default();
        let out = c
            .write_client(&CliPdu::X224Cr {
                cookie: "mstshash=rusttsc".into(),
                neg: Some(NegPdu::Request { protocols: 0x3 }),
            })
            .expect("encode");
        assert_eq!(&out[..3], &[3, 0, out.len() as u8]);
        // LI 统计 CR 类型字节 + body（即自身之后的全部内容）
        assert_eq!(out[4] as usize, out.len() - 4, "bytes={out:?}");
        assert_eq!(out[5], X224_CR);
        assert!(out.windows(2).any(|w| w == [0x0D, 0x0A]));
        assert_eq!(
            u32::from_le_bytes([
                out[out.len() - 4],
                out[out.len() - 3],
                out[out.len() - 2],
                out[out.len() - 1]
            ]),
            0x3
        );

        // 服务端连接确认能被解析回来。
        // 布局：TPKT 头(4) + LI(1) + CC 类型(1) + DST-REF(2) + SRC-REF(2) + CLASS(1) + RDP_NEG_RSP
        let mut cc = vec![3, 0, 0, 0, 6, 0xD0, 0, 0, 0x12, 0x34, 0, 0];
        cc.extend_from_slice(
            &NegPdu::Response {
                selected: 1,
                flags: 0,
            }
            .encode(),
        );
        let n = cc.len() as u16;
        cc[2..4].copy_from_slice(&n.to_le_bytes());
        let p = c.parse_server(&cc).expect("parse cc");
        assert_eq!(
            p,
            SrvPdu::X224Cc {
                neg: Some(NegPdu::Response {
                    selected: 1,
                    flags: 0
                })
            }
        );
    }

    #[test]
    fn tpkt_header_length_is_consistent() {
        let mut c = LocalCodec::default();
        for pdu in [
            CliPdu::ErectDomain,
            CliPdu::AttachUser,
            CliPdu::JoinChannel(1003),
            CliPdu::ConfirmActive {
                share_id: 1,
                caps: vec![vec![0u8; 4]],
            },
        ] {
            let out = c.write_client(&pdu).expect("encode");
            let declared = u16::from_le_bytes([out[2], out[3]]) as usize;
            assert_eq!(declared, out.len(), "tpkt length mismatch for {pdu:?}");
        }
    }

    #[test]
    fn fastpath_input_header_has_two_length_bytes() {
        use crate::input::{mouse_flags, InputEvent};
        let mut c = LocalCodec::default();
        let out = c
            .write_input(&[InputEvent::Mouse {
                flags: mouse_flags::MOVE,
                x: 10,
                y: 20,
            }])
            .expect("encode");
        let declared = ((out[1] as usize) << 7) | out[0] as usize;
        assert_eq!(declared, out.len());
        assert_eq!(out[2] & 0x01, 0);
    }

    #[test]
    fn fastpath_input_rejects_empty_event_list() {
        let mut c = LocalCodec::default();
        assert!(c.write_input(&[]).is_err());
    }

    #[test]
    fn non_tpkt_first_byte_is_fastpath_output() {
        let mut c = LocalCodec::default();
        let p = c
            .parse_server(&[0x03, 0xAA, 0xBB, 0xCC])
            .expect("parse fastpath");
        match p {
            SrvPdu::FastPath { flags, data } => {
                assert_eq!(flags, 0x03);
                assert_eq!(data, vec![0xAA, 0xBB, 0xCC]);
            }
            other => panic!("expected fastpath, got {other:?}"),
        }
    }

    #[test]
    fn reader_utf16_and_bounds() {
        let mut w = ByteWriter::new();
        // 长度字段是「含结尾 NUL 的字节数」：'ab' + NUL = 6 字节
        w.u32(6);
        w.bytes(&[b'a', 0, b'b', 0, 0, 0]);
        let inner = w.into_inner();
        let mut r = ByteReader::new(&inner);
        assert_eq!(r.utf16_len_prefixed().expect("str"), "ab");
        assert_eq!(r.remaining(), 0);
        assert!(r.u8().is_err());
    }

    #[test]
    fn utf16_length_prefix_too_long_is_an_error() {
        let mut w = ByteWriter::new();
        w.u32(6);
        w.bytes(&[b'a', 0, b'b', 0]); // 只给 4 字节，短于声明的 6
        let inner = w.into_inner();
        let mut r = ByteReader::new(&inner);
        assert!(r.utf16_len_prefixed().is_err());
    }
}
