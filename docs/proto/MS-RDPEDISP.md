# MS-RDPEDISP：Display Update Virtual Channel Extension

作者：DFFurina

本文是动态分辨率的实现依据，覆盖 `[MS-RDPEDISP]` v20240423 的全部报文格式与客户端行为。
原文见 `_raw/txt/MS-RDPEDISP.txt`（抽取稿）与 `_raw/pdf/MS-RDPEDISP.pdf`（官方 PDF），
下面每节都标了原文节号与抽取稿行号。官方在线版本：
<https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpedisp/d2954508-f487-48bc-8731-39743e0854a9>

## 1. 通道

- 动态虚拟通道，名字 `Microsoft::Windows::RDS::DisplayControl`，报文承载在 DRDYNVC（`MS-RDPEDYC`）上。
- 通道由**服务端**发 `DVC Create Request` 打开。客户端在 `DvcProcessor::start(channel_id)` 里才拿到通道号，
  在那之前发不出任何东西（发出去了对端也没有对应的通道）。客户端不需要主动请求建通道。
- 方向：`DISPLAYCONTROL_CAPS_PDU` 服务端 → 客户端；`DISPLAYCONTROL_MONITOR_LAYOUT_PDU` 客户端 → 服务端。
- 整数字段一律小端，报文无对齐填充。

## 2. 报文格式

### 2.1 DISPLAYCONTROL_HEADER（节 2.2.1.1，抽取稿 4–26 行）

所有 display control PDU 都以它开头，8 字节。

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `Type` | u32 | `DISPLAYCONTROL_PDU_TYPE_CAPS` = `0x00000005`；`DISPLAYCONTROL_PDU_TYPE_MONITOR_LAYOUT` = `0x00000002` |
| `Length` | u32 | 整条 PDU 的字节数，**包含这 8 字节头** |

### 2.2 DISPLAYCONTROL_CAPS_PDU（节 2.2.2.1，抽取稿 28–53 行）

服务端 → 客户端，告诉客户端 `MonitorLayout` 的硬上限。共 20 字节。

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `Header` | 8 字节 | `Type` 必须是 `0x00000005` |
| `MaxNumMonitors` | u32 | 服务端支持的最大显示器数 |
| `MaxMonitorAreaFactorA` | u32 | 面积因子 A |
| `MaxMonitorAreaFactorB` | u32 | 面积因子 B |

允许的最大监视器面积（平方像素）= `MaxNumMonitors * MaxMonitorAreaFactorA * MaxMonitorAreaFactorB`。

### 2.3 DISPLAYCONTROL_MONITOR_LAYOUT_PDU（节 2.2.2.2，抽取稿 54–86 行）

客户端 → 服务端，请求改显示配置。**即使只改一个显示器，也要把整套布局写全。**

| 字段 | 类型 | 说明 |
| --- | --- | --- |
| `Header` | 8 字节 | `Type` 必须是 `0x00000002` |
| `MonitorLayoutSize` | u32 | `Monitors` 里单个元素的字节数，**必须固定为 40** |
| `NumMonitors` | u32 | `Monitors` 里的显示器个数，不得超过 `MaxNumMonitors` |
| `Monitors` | 数组 | `NumMonitors` 个 `DISPLAYCONTROL_MONITOR_LAYOUT`，每个 40 字节 |

单显示器时整条 PDU 是 `8 + 4 + 4 + 40 = 56` 字节。

### 2.4 DISPLAYCONTROL_MONITOR_LAYOUT（节 2.2.2.2.1，抽取稿 87–151 行）

单个显示器的描述，固定 40 字节。坐标以主显示器左上角为原点，主显示器左上角恒为 (0, 0)。

| 字段 | 类型 | 单位 | 取值与约束 |
| --- | --- | --- | --- |
| `Flags` | u32 | — | `DISPLAYCONTROL_MONITOR_PRIMARY` = `0x00000001` 表示这块是主显示器 |
| `Left` | **i32** | 像素 | 主显示器必须为 0 |
| `Top` | **i32** | 像素 | 主显示器必须为 0 |
| `Width` | u32 | 像素 | 200 ≤ width ≤ 8192，且**不得为奇数** |
| `Height` | u32 | 像素 | 200 ≤ height ≤ 8192 |
| `PhysicalWidth` | u32 | **毫米** | < 10 或 > 10000 时该值被忽略；`PhysicalHeight` 越界时也一并忽略 |
| `PhysicalHeight` | u32 | **毫米** | 同上，与 `PhysicalWidth` 互相牵制 |
| `Orientation` | u32 | 度 | 只认 0（横屏）/ 90 / 180 / 270，其它值被忽略 |
| `DesktopScaleFactor` | u32 | 百分比 | < 100 或 > 500 时被忽略；`DeviceScaleFactor` 不是 100/140/180 时也被忽略 |
| `DeviceScaleFactor` | u32 | 百分比 | 只认 100 / 140 / 180，其它值被忽略；`DesktopScaleFactor` 越界时也被忽略 |

## 3. 行为

### 3.1 服务端（节 3.1.5，抽取稿 457–468 行）

- 节 3.1.5.1：服务端发 `DISPLAYCONTROL_CAPS_PDU`。
- 节 3.1.5.2：收到 `MonitorLayout` 后，**只在下列条件全部成立时 SHOULD** 改远端会话的显示配置：
  1. 报文字段全部合法、自洽、在取值范围内；
  2. 各显示器互不重叠；
  3. 每块显示器至少与另一块相邻（哪怕只共一个点）。

### 3.2 客户端（节 3.2.5，抽取稿 504–522 行）

- 节 3.2.5.1：收到 `CAPS` 后 **MUST** 记住 `MaxNumMonitors`、`MaxMonitorAreaFactorA`、`MaxMonitorAreaFactorB`。
- 节 3.2.5.2：发 `MonitorLayout` 时，布局面积 **MUST NOT** 超过三者之积。

## 4. 本仓库实现

| 位置 | 内容 |
| --- | --- |
| `crates/rusttsc-pdu/src/disp.rs` | 上述四种结构的编解码、尺寸夹紧、像素→毫米换算 |
| `crates/rusttsc-net/src/chan.rs` | `DisplayChan`（通道号 + 服务端 CAPS）、`DisplayControlDvc`（`start` 记通道号、`process` 收 CAPS）、`monitor_layout_bytes`（按窗口尺寸组 PDU） |
| `crates/rusttsc-net/src/session.rs` | `DisplayReq` + 会话循环里的发送分支：查通道号 → 组 PDU → DVC 封装 → 写出去 |
| `crates/rusttsc-gui/src/resize.rs` | 窗口 `Resized` 的节流（200 ms 窗口，只保留最后一次尺寸） |
| `crates/rusttsc-gui/src/session.rs` | `CtrlMsg::Resize` 与 `SessionBridge::request_resize` / `flush_resize` |
| `crates/rusttsc-server/src/session.rs` | 服务端侧 `RdpServerDisplay::request_layout`（另一个 PR 的范围，本文只做记录） |

### 4.1 换算约定：像素 → 毫米

规范只规定 `PhysicalWidth` / `PhysicalHeight` 的单位是毫米、越界即被忽略，**没有给换算方式**。
本仓库按显示器 DPI 折算：

```
mm = round(px * 25.4 / dpi)      # dpi 传 0 时按 96 处理
```

折算结果落在 `10..=10000` 之外时按 0 发送（对端会忽略，等价于「不声明物理尺寸」）。

### 4.2 缩放与设备缩放

`DesktopScaleFactor` 与 `DeviceScaleFactor` 默认都发 100（=100%）。两个字段的有效性互相牵制
（见上表），所以不单独设一个；要跟随 DPI 时按 `DeviceScaleFactor::from_desktop_scale_factor`
的台阶规则一起设。

## 5. 未证实项

- 未在真机上抓包比对过 mstsc 发出来的字节；本仓库的字节序列依据是节 2.2.2.2 与 2.2.2.2.1 的字段表
  加上 `ironrdp-displaycontrol 0.10.0` 的实现（`src/pdu/mod.rs` 的 `encode`，已被其自身 round-trip 测试覆盖）。
- 多显示器布局的「相邻」条件（节 3.1.5.2 第 3 条）没有在客户端做校验：客户端一个窗口只发一块主显示器。
