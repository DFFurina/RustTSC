# 连接速度自动检测与体验开关表

RustTSC 的体验层（`rusttsc-core` 的 session settings）按本表把 `connection type` 展开为一组
渲染开关与协议能力，并映射到 `PerformanceFlags`。

来源：Microsoft 官方 [Performance Tuning Remote Desktop Session Hosts](https://learn.microsoft.com/en-us/windows-server/administration/performance-tuning/role/remote-desktop/session-hosts)
「Client experience settings」一节（下称 `PERF`），以及协议层 [Connect-Time and Continuous Network Characteristics Detection](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpbcgr/dc672839-4f4e-40b1-a71c-cd6a959baa38)（下称 `BCGR`）。

## 1. 三个键的关系

| 键 | 类型 | 默认 | 作用 |
| --- | --- | --- | --- |
| `connection type` | i | 7 | 手工指定速度档位（1–7） |
| `networkautodetect` | i | 1 | 是否参与**网络类型自动检测**（判断链路类型） |
| `bandwidthautodetect` | i | 1 | 是否启用**自动带宽检测**（测量可用带宽） |

组合语义：

| `networkautodetect` | `bandwidthautodetect` | 行为 |
| --- | --- | --- |
| 1 | 1 | 全自动：连接时序内测一次，之后持续测，档位由测得的带宽/延迟派生（等价 `connection type:i:7`） |
| 1 | 0 | 只测链路类型，不做带宽测量 |
| 0 | 1 | 不做类型判断，只用带宽测量结果 |
| 0 | 0 | 完全按 `connection type` 静态值，不协商 |

`connection type:i:7` 即 UI 上的「Detect connection quality automatically」，官方推荐配置（`PERF`）。

## 2. 档位 → 体验开关矩阵

官方原文给出的对应（`PERF`，逐条引用范围）。`1` = 该特性**开启**，`0` = 关闭，`一层` = 由上级档位继承推断。

| 特性 | 文件键 | 1 调制解调器<br>(56 Kbps) | 2 低速宽带<br>(256 Kbps–2 Mbps) | 3 蜂窝/卫星<br>(2–16 Mbps 高延迟) | 4 高速宽带<br>(2–10 Mbps) | 5 WAN<br>(≥10 Mbps 高延迟) | 6 LAN<br>(≥10 Mbps) | 7 自动检测 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 桌面背景 | `disable wallpaper`（取反） | 0 | 0 | 1 | 1 | 1 | 1 | 由测量结果派生 |
| 字体平滑 | `allow font smoothing` | 一层：1 | 一层：1 | 一层：1 | 一层：1 | 一层：1 | 一层：1 | 派生 |
| 桌面合成 | `allow desktop composition` | 0 | 0 | 1 | 1 | 1 | 1 | 派生 |
| 拖动时显示窗口内容 | `disable full window drag`（取反） | 0 | 0 | 0 | 1 | 1 | 1 | 派生 |
| 菜单与窗口动画 | `disable menu anims`（取反） | 0 | 0 | 0 | 1 | 1 | 1 | 派生 |
| 视觉样式 / 主题 | `disable themes`（取反） | 0 | 1 | 1 | 1 | 1 | 1 | 派生 |
| 光标设置 | `disable cursor setting`（取反） | 一层：1 | 一层：1 | 一层：1 | 一层：1 | 一层：1 | 一层：1 | 派生 |
| 位图缓存（持久） | `bitmapcachepersistenable` | 1 | 1 | 1 | 1 | 1 | 1 | 1 |
| 压缩级别 | `compression` | 1（官方建议始终开） | 1 | 1 | 1 | 1 | 1 | 1 |
| 颜色深度 | `session bpp` | 一层：32 | 一层：32 | 一层：32 | 一层：32 | 一层：32 | 一层：32 | 32 |

关于「视觉样式 / 主题」一行：官方对档位 6 的原文是 `themes`，对档位 2–5 用的是 `visual styles`。
二者在 mstsc 内部是同一组开关的不同表述（`disable themes` 置 1 即退化为经典主题），
因此本表统一归到 `disable themes` 一列，并在档位 6 保留官方用词差异。

`PERF` 原文逐档说明（用于对齐措辞）：

| 档位 | 官方原文 |
| --- | --- |
| 1 | `This setting enables persistent bitmap caching.` |
| 2 | `This setting enables persistent bitmap caching and visual styles.` |
| 3 | `This setting enables desktop composition, persistent bitmap caching, visual styles, and desktop background.` |
| 4 | `This setting enables desktop composition, show contents of windows while dragging, menu and window animation, persistent bitmap caching, visual styles, and desktop background.` |
| 5 | 同档位 4 |
| 6 | `This setting enables desktop composition, show contents of windows while dragging, menu and window animation, persistent bitmap caching, themes, and desktop background.` |
| 7 | `When this setting is enabled, Remote Desktop Connection automatically chooses settings that will result in optimal user experience based on connection quality.` |

**标注**：`allow font smoothing`、`disable cursor setting`、`compression`、`session bpp` 四行官方在
档位描述里**没有逐条列出**，本表值标为「一层」= 按同族指标推断，**未证实**官方默认。
`disable cursor setting` 在 `PERF` 的「Menu and window animation」条目里与 `disable menu anims` 并列提及，
可作为弱证据。

## 3. 版本相关的额外限制

| 特性 | 适用范围 | 来源 |
| --- | --- | --- |
| `allow desktop composition` | 仅对 Windows 7 / Windows Server 2008 R2 及以上的远端生效 | `PERF` |
| `disable themes` | 仅对 Windows 7 及更早的远端在带宽上有明显收益 | `PERF` |
| `allow font smoothing` | Win8 / WS2012 及以上影响很小；Win7 / WS2008R2 及更早影响显著 | `PERF` |
| 桌面尺寸上限 | **4096 × 2048** | `PERF` |
| `desktopwidth/height` 合法范围 | 200–8192（DS 属性表） | [Supported DS properties](https://learn.microsoft.com/en-us/azure/virtual-desktop/rdp-properties) |

两处范围不一致：`PERF` 说会话最大 4096×2048，DS 属性表允许到 8192。
RustTSC 取 **8192 为解析上限、4096×2048 为协商目标**，超出时向服务端降级并在日志里记一条。

## 4. PerformanceFlags 位字段

`connection type` 与 §2 的开关最终压缩进一个位字段下发。
本地实证（`mstscax.dll`）：串 `PerformanceFlags`、`put_PerformanceFlags failed!`、`Failed to get_PerformanceFlags`。

| 位 | 取值 | 含义 | 对应文件键 |
| --- | --- | --- | --- |
| `SVRFLAG_DISABLE_WALLPAPER` | 0x1 | 禁用桌面背景 | `disable wallpaper` |
| `SVRFLAG_DISABLE_FULLWINDOWDRAG` | 0x2 | 禁用拖动时显示窗口内容 | `disable full window drag` |
| `SVRFLAG_DISABLE_MENUANIMATIONS` | 0x4 | 禁用菜单动画 | `disable menu anims` |
| `SVRFLAG_DISABLE_THEMING` | 0x8 | 禁用主题 | `disable themes` |
| `SVRFLAG_ENABLE_FONT_SMOOTHING` | 0x10 | **启用**字体平滑（注意是正向位） | `allow font smoothing` |
| `SVRFLAG_ENABLE_DESKTOP_COMPOSITION` | 0x20 | **启用**桌面合成（正向位） | `allow desktop composition` |
| `SVRFLAG_DISABLE_CURSOR_SHADOW` | 0x40 | 禁光标阴影 | `disable cursor setting` 相关 |
| `SVRFLAG_DISABLE_CURSORSETTINGS` | 0x80 | 禁用光标设置 | `disable cursor setting` |

标注：位**取值**为 [MS-RDPBCGR] 的 `TS_PERFORMANCE_FLAGS` 定义，**未证实**其与上表文件键的一一对应是
Microsoft 官方映射；前四位的对应关系由 `PERF` 的 `disable wallpaper:i:1` 等写法间接支持。

下发时机：位字段在 Client Info PDU 之后随会话设置协商，服务端可覆盖（见第 5 节）。

## 5. 服务端协商与降级

`connection type` 派生的开关属于**客户端请求**，服务端策略可否决。

| 客户端请求 | 服务端裁决点 | 被拒时降级行为 |
| --- | --- | --- |
| 桌面合成 | 服务端会话必须 ≥ WS2008R2 且为单会话桌面；AVD 单会话池 | 静默关闭合成，DWM 在远端不生效 |
| 主题 | 服务端 `fDisableThemes` 类策略 | 退化为经典主题 |
| 壁纸 | 服务端不发送壁纸更新 | 远端仍画，只是不传输 → 屏幕留黑 |
| 音频/视频播放重定向 | `fDisableCam` | `audiomode` 请求被忽略 |
| 音频录制 | `fDisableAudioCapture` | `audiocapturemode:i:1` 失效 |
| 视频采集设备 | `fDisableCameraRedir` | `camerastoredirect` 失效 |
| 多显示器 | 服务端显示能力 | 降为单显示器 |
| H.264/AVC 编解码 | 服务端 GPU 与版本（WS2019+） | 降为 RemoteFX 或位图编码 |
| 分辨率上限 | 服务端 RDP-Tcp 与显示驱动 | 收敛到服务端上限（4096×2048 量级） |

降级是**静默**的，协议层不返回"请求被拒"错误码。RustTSC 需在建立会话后从
Confirm Active PDU 的能力集反推实际生效项，而不是信任自己的请求值。

## 6. 自动检测的协议时序

`BCGR` §1.3.9 定义两阶段：

### 6.1 Connect-Time Auto-Detection（连接时序内一次）

位于 RDP Connection Sequence 的 Optional Connect-Time Auto-Detection 阶段，
在主连接（不是虚拟通道）上跑。

服务端 → 客户端，封在 Auto-Detect Request PDU（`BCGR` 2.2.14.3）：

| 消息 | 规格节 |
| --- | --- |
| RTT Message Request | 2.2.14.1.1 |
| Bandwidth Measure Start (`RDP_BW_START`) | 2.2.14.1.2 |
| Bandwidth Measure Payload | 2.2.14.1.3 |
| Bandwidth Measure Stop (`RDP_BW_STOP`) | 2.2.14.1.4 |
| Network Characteristics Result | 2.2.14.1.5 |

客户端 → 服务端，封在 Auto-Detect Response PDU（`BCGR` 2.2.14.2）：

| 消息 | 规格节 |
| --- | --- |
| RTT Measure Response | 2.2.14.2.1 |
| Bandwidth Measure Results (`RDP_BW_RESULTS`) | 2.2.14.2.2 |
| Network Characteristics Sync | 2.2.14.2.3 |

### 6.2 Continuous Auto-Detection（连接完成后持续）

主连接上：服务端发 RTT Message Request、Bandwidth Measure Start、Bandwidth Measure Stop；
客户端回 RTT Measure Response、Bandwidth Measure Results。

sideband 通道（[MS-RDPEMT]）上，封在 `RDP_TUNNEL_SUBHEADER` 内：

| 消息 | 规格节 |
| --- | --- |
| Bandwidth Measure Start | 2.2.14.1.2 |
| Bandwidth Measure Stop | 2.2.14.1.4 |
| Network Characteristics Result | 2.2.14.1.5 |
| Bandwidth Measure Results | 2.2.14.2.2 |

计数细节（`BCGR` 2.2.14.1.2 的说明）：客户端把收到的字节数累加到
Network Characteristics Byte Count（`BCGR` 3.2.1.17），**只算 Tunnel PDU Header 之后的数据**，
一直累到收到 Bandwidth Measure Stop。

`networkautodetect:i:0` 时不参与上述任一阶段；`bandwidthautodetect:i:0` 时只回 RTT、不回带宽测量结果。

## 7. RustTSC 侧映射

```rust
// connection type 展开成一组开关；BitOr 后作为 PerformanceFlags 下发
pub fn perf_from_conn_type(t: ConnType) -> PerfFlags
```

1. `ConnType::Auto`（7）→ 先加载 §2 档位 6 的保守集合，收到 Network Characteristics Result 后按
   实测带宽/延迟重新选档，并**只在需要时**重发设置更新，避免抖动。
2. `networkautodetect:0` 且 `bandwidthautodetect:0` → 直接静态展开，不注册检测消息处理。
3. 位字段下发后以 Confirm Active PDU 能力集为准回写本地状态，用于 UI 上显示实际生效项。

## 参考来源

- [Performance Tuning Remote Desktop Session Hosts（档位 1–7 与逐项开关的官方原文）](https://learn.microsoft.com/en-us/windows-server/administration/performance-tuning/role/remote-desktop/session-hosts)
- [MS-RDPBCGR 1.3.9 Connect-Time and Continuous Network Characteristics Detection](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpbcgr/dc672839-4f4e-40b1-a71c-cd6a959baa38)
- [MS-RDPBCGR 2.2.14.1.2 Bandwidth Measure Start (RDP_BW_START)](https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-rdpbcgr/1429c9e6-3e33-462b-b0d9-7dbff7faf979)
- [Supported DS properties（`connection type`、`networkautodetect`、`bandwidthautodetect` 的默认值）](https://learn.microsoft.com/en-us/azure/virtual-desktop/rdp-properties)
