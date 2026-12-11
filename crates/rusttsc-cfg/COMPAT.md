# rusttsc-cfg 兼容层清单与验证结论

作者：DFFurina

本文是 `rusttsc-cfg` 的交付说明：`.rdp` 键清单、命令行清单、策略清单、
签名实现说明与验证结论、与 mstsc 的已知差异。
所有条目的规格依据在 [../../docs/compat/](../../docs/compat/) 与
[../../docs/proto/](../../docs/proto/)。

验证命令：

```powershell
cargo test   -p rusttsc-cfg
cargo clippy -p rusttsc-cfg --all-targets -- -D warnings
```

---

## 1 `.rdp` 键清单

`RdpKey` 是 `.rdp` 全部已知键的类型化表示，共 **104** 个键，其中 **49** 个标记为
签名保护设置（`protected = true`）。每个键带四项静态描述（`KeyDesc`）：

| 字段 | 含义 |
| --- | --- |
| `key` | 文件里的键名，小写、含空格（如 `full address`） |
| `display` | 签名 `signscope` 用的显示名（如 `Full Address`） |
| `ty` | 序列化用的类型标记：`s` / `i` / `b` |
| `protected` | 是否属于签名保护设置 |

键按 `RdpKey::ALL` 的顺序排列，该顺序**就是生成 `.rdp` 文件时的键序**
（已知键按固定键序输出，未识别键跟在末尾）。

### 分节

| 节 | 覆盖内容 | 代表键 |
| --- | --- | --- |
| 连接与身份 | 目标地址、端口、凭据、预连接 Blob、负载均衡 | `full address`、`alternate full address`、`server port`、`username`、`domain`、`pcb`、`loadbalanceinfo`、`administrative session` |
| 显示 | 分辨率、色深、多显示器、缩放 | `desktopwidth`、`desktopheight`、`session bpp`、`screen mode id`、`use multimon`、`selectedmonitors`、`dynamic resolution`、`smart sizing` |
| 体验 | 本地渲染降级开关（0/1，置 1 表示关闭该特性） | `disable wallpaper`、`allow font smoothing`、`allow desktop composition`、`disable full window drag`、`disable menu anims`、`disable themes`、`disable cursor setting`、`bitmapcachepersistenable` |
| 压缩与带宽 | 压缩、网络/带宽自动检测、编解码偏好 | `compression`、`networkautodetect`、`bandwidthautodetect`、`connection type`、`videoplaybackmode`、`disablecodec` |
| 设备与资源重定向 | 音频、打印机、串口、智能卡、剪贴板、驱动器、USB、摄像头 | `audiomode`、`audiocapturemode`、`redirectprinters`、`redirectcomports`、`redirectsmartcards`、`redirectclipboard`、`drivestoredirect`、`devicestoredirect`、`usbdevicestoredirect`、`camerastoredirect` |
| 网关与 RemoteApp | RD Gateway 与 RAIL | `gatewayhostname`、`gatewayusagemethod`、`alternate shell`、`remoteapplicationmode`、`remoteapplicationprogram` |
| 重连与日志 | 自动重连、事件日志上传 | `autoreconnection enabled`、`eventloguploadaddress` |
| 签名 | 签名与签名范围 | `signature`、`signscope` |

### 类型标记的处理规则

官方文档只在正文里用 `i` / `s`；`b` 只出现在样本的类型标记串里
（`":.i.:"` / `":.s.:"` / `":.b.:"`）。本实现：

1. `i` 按 32 位有符号十进制解析，接受 `0` / `1`。
2. `b` 接受 `0` / `1` / `true` / `false`，**序列化时必须回写为 `i`**。
3. 未知类型标记：保留原始行，不参与语义，不丢弃。

### 无注释语法

`.rdp` 没有注释语法。非法行被忽略而非报错；本实现把无法解析的行原样保留在有序表里，
保证无损回写。

---

## 2 命令行清单

`crates/rusttsc-cli/src/args.rs` 实现，风格与 mstsc 对齐，同时接受裸 host 与 `.rdp` 文件。
两种写法都支持：`--v=host` 与 `-v host`。

### 2.1 参数表

| 参数 | 取值 | 对应 `.rdp` 键 / 含义 |
| --- | --- | --- |
| `-v <host[:port]>` | 主机或 `.rdp` 文件路径 | `full address` |
| `-u <user>` | 用户名 | `username` |
| `-d <domain>` | 域 | `domain` |
| `-p <password>` | 口令 | 不落盘；优先用环境变量 `RUSTTSC_PASSWORD` |
| `-g <host>` | RD Gateway 主机 | `gatewayhostname` |
| `--proxy <url>` | SOCKS5 / HTTP 代理 | 本地键，不写进 `.rdp` |
| `-a <cookie>` | 预连接 Blob | `pcb` |
| `-w <width>` / `-h <height>` | 分辨率 | `desktopwidth` / `desktopheight` |
| `--bpp <8\|15\|16\|24\|32>` | 色深 | `session bpp` |
| `-f` / `--fullscreen` | 全屏 | `screen mode id` |
| `--multimon` | 多显示器 | `use multimon` |
| `--codec <auto\|egfx\|gfx\|h264\|rfx\|remotefx\|nsc\|progressive\|prog\|bitmap\|raw>` | 编解码偏好 | `disablecodec` 系列 |
| `--fps <n>` | 目标帧率 | 本地键 |
| `--cache <KB>` | 位图缓存大小 | `bitmapcachepersistenable` 相关 |
| `--cert <strict\|tofu\|insecure>` | 证书策略 | 本地策略，默认 `strict` |
| `--tls <1.2\|1.3\|1.2+\|default>` | TLS 下限 | 本地策略，默认 `1.2` |
| `--nla <on\|off>` | NLA / CredSSP | 本地策略，默认开 |
| `--standard <on\|off>` | 允许 Standard RDP Security 降级 | 默认关 |
| `--type <n>` | 连接速度档位 1–7 | `connection type` |
| `--nobackground` | 不画桌面背景 | `disable wallpaper` |
| `--nofontsmoothing` | 不启用 ClearType | `allow font smoothing` |
| `--nodwm` | 不用 DWM 合成 | `allow desktop composition` |
| `--nodrag` | 拖动时只画边框 | `disable full window drag` |
| `--noanims` | 禁用菜单/窗口动画 | `disable menu anims` |
| `--nothemes` | 经典主题 | `disable themes` |
| `--perfcache` | 启用持久位图缓存 | `bitmapcachepersistenable` |
| `--clipboard <on\|off>` | 剪贴板重定向 | `redirectclipboard` |
| `--audio <on\|off>` | 音频重定向 | `audiomode` |
| `--log <level>` | 日志级别 | 本地键 |
| `--dump-plan` | 打印协商计划后退出 | 调试用 |
| `--dump-cr` | 打印连接请求后退出 | 调试用 |
| `--metrics` | 输出性能计数 | 调试用 |
| `--timeout <sec>` | 连接超时 | 本地键 |
| `-?` / `-h?` / `--help` / `--?` | 帮助 | — |

### 2.2 与 mstsc 的差异

| 项 | mstsc | rusttsc |
| --- | --- | --- |
| 裸参数 | 允许裸 host | 允许（`args.rs` 的 `bare` 分支） |
| 口令来源 | `/p` 或界面输入 | `-p` 或 `RUSTTSC_PASSWORD`，**默认不落盘** |
| 调试开关 | 无 | `--dump-plan` / `--dump-cr` / `--metrics` 为本实现新增 |
| 证书策略 | 由策略与指纹决定，无命令行开关 | `--cert` 显式可调，默认 `strict` |

---

## 3 策略清单

### 3.1 注册表策略（`registry.rs`）

读取三处，**子键优先**；非 Windows 平台返回只读空快照，调用方无需 `#[cfg]`：

| 常量 | 路径 | 内容 |
| --- | --- | --- |
| `POL_TS` | `SOFTWARE\Policies\Microsoft\Windows NT\Terminal Services` | ADMX 父键（文档写作位置） |
| `POL_TS_CLIENT` | `SOFTWARE\Policies\Microsoft\Windows NT\Terminal Services\Client` | 客户端子键（样本实证存在，文档未写） |
| `HKCU_TSC` | `Software\Microsoft\Terminal Server Client` | 用户级默认值与 MRU 历史 |

`PolicySnapshot` 字段：

| 字段 | 注册表值 | 说明 |
| --- | --- | --- |
| `allow_signed_files` | `AllowSignedFiles` | 是否允许有效发布者签名的 `.rdp` |
| `allow_unsigned_files` | `AllowUnsignedFiles` | 是否允许未签名文件 |
| `trusted_cert_thumbprints` | `TrustedCertThumbprints` | 分号分隔、去空白；文档要求大写无空格 |
| `cert_chain_revocation_check` | `RdpSignCertChainRevocationCheck` | 是否做证书链吊销检查 |
| `mru` | `Default\` / `Servers\` 子键 | 每主机历史 |
| `default_username` / `default_domain` | 同上 | 默认凭据 |
| `sources` | — | 实际读到值的路径，用于日志排查 |

### 3.2 签名信任策略（`sign.rs`）

```rust
TrustPolicy {
    allow_signed_files: true,     // 默认允许（等价 ADMX「未配置」）
    allow_unsigned_files: true,   // 默认允许
    trusted_thumbprints: vec![],  // 无可信指纹
    revocation_check: true,       // 按 AGENTS.md 取最严：默认做吊销检查
}
```

判定结果 7 态（与样本枚举名一致）：`ALLOW` / `BLOCK` / `PROMPT` / `UNSIGNED` /
`BLOCKED` / `USER` / `THIRD_PARTY`。`is_allowed()` 对 `ALLOW`、`USER`、`THIRD_PARTY` 返回真。

### 3.3 会话安全策略（默认值）

| 项 | 默认 | 对应 |
| --- | --- | --- |
| 证书校验 | `CertPolicy::Strict` | 校验链、有效期、EKU、主机名 |
| NLA / CredSSP | 开 | — |
| Standard RDP Security 降级 | 关 | — |
| 凭据落盘 | 关 | — |
| TLS 下限 | 1.2 | `--tls` 可调到 1.3 |
| 空闲锁屏 | 900 s | `rusttsc-security` 的 `SecurityPolicy` |

### 3.4 体验档位矩阵（`experience.rs`）

`connection type` 1–7 各对应一组 `PerformanceFlags` 与位图缓存策略。
7 个档位的开关矩阵与自动检测时序见
[../../docs/compat/experience-autodetect.md](../../docs/compat/experience-autodetect.md)；
`auto_profile()` 按探测到的带宽选档，`profile_for()` 按显式档位取。

---

## 4 签名实现说明与验证结论

### 4.1 实现要点

待签内容（与 mstsc 对齐）：

```text
待签串 = 保护设置行（按 RdpKey::ALL 顺序，CRLF 分隔）
       + CRLF + "signscope:s:<显示名逗号连接>"
       + CRLF + "\0"
编码   = UTF-16LE（不带 BOM）
signature 值 = base64( 12 字节头 + detached CMS SignedData )
  头 = 01 00 01 00 | 01 00 00 00 | <CMS 长度 u32 LE>
```

必须对齐 mstsc 的两处细节：

1. base64 输出**每 64 字符插一个空格**，读入前剥掉全部空白
   （`group_base64` / `strip_whitespace`；后者只用于签名值，**不能用在 signscope 上**，
   因为显示名内部的空格有语义）。
2. 文件有 `full address` 而无 `alternate full address` 时，签名时**临时补一条**
   参与签名（不写回文件），防止地址劫持。

CMS 只实现 RSA(PKCS#1 v1.5) + SHA-256 的分离式 `SignedData`，含整条证书链。
DER 编码用内部极简编码器（`Der`），X.509 字段提取用显式偏移遍历
（`der_tlv` + `tbs_body`），不依赖外部 ASN.1 库。

### 4.2 12 步校验顺序

| 步 | 检查 | 失败阶段 `SignStage` |
| --- | --- | --- |
| 1 | 取 `signature` 字段 | `SignatureField` |
| 2 | `signature` 类型必须是 `s` | `SignatureField` |
| 3 | 长度与 base64 解码 | `SignatureField` |
| 4 | 头部版本必须为 1 | `SignatureField` |
| 5 | 取 `signscope` 字段 | `SignScope` |
| 6 | `signscope` 非空 | `SignScope` |
| 7 | 逐项与重建结果比对（含顺序） | `SignScopeMatch` |
| 8 | 强制保护设置必须存在且非空 | `MandatorySettings` |
| 9 | 密码学校验（RSA 验签 + messageDigest 核对） | `Crypto` |
| 10 | 防篡改：保护设置必须全在 `signscope` 内 | `OverrideOfProtectedKey` |
| 11 | 证书链：链内每级都能解析 issuer 与公钥 | `CertificateChain` |
| 12 | 信任策略判定 | `TrustPolicy` |

第 7 步只做**首尾空白**的裁剪。早期版本误用「全量去空白」，
会把 `"Full Address,Alternate Full Address"` 变成 `"FullAddress,AlternateFullAddress"`，
导致验签恒失败——已修正并加了注释。

### 4.3 验证结论

`cargo test -p rusttsc-cfg`：**149 passed / 0 failed**，其中 `sign` 模块 63 项。覆盖：

| 覆盖面 | 用例数（约） |
| --- | --- |
| 头部打包与解包（魔数/版本/长度）、base64 分组与空白的剥离 | 8 |
| 保护设置重建、`alternate full address` 临时补条、CRLF 与 `\0` 结尾 | 6 |
| 12 步各自的失败阶段 | 14 |
| 完整 round-trip：自签证书 → 签名 → 验签 → 指纹与判定 | 6 |
| 篡改检测：改受保护键、改未保护键、改签名值、改 signscope | 6 |
| 信任策略矩阵（有/无指纹、允许/禁止签名、吊销检查） | 8 |
| `.rdp` 文本 round-trip 后签名仍有效 | 2 |

**结论**：签名生成与校验在自签证书路径上**自洽且可复现**——这是兼容层成立的前提。
未验证的是**与真机 mstsc / rdpsign 的互操作**（需要一台能签发证书的 Windows 环境），
以及 6 项未证实键对保护表的影响（见第 6 节）。

---

## 5 与 mstsc 的已知差异

| 项 | mstsc | rusttsc-cfg | 影响 |
| --- | --- | --- | --- |
| 时间戳（RFC 3161） | **不认**；证书过期即降级，带时间戳也一样 | 同样不做时间戳校验，按 `NotAfter` 判定 | 无（行为一致） |
| `TrustedPublisher` 证书存储 | 不参与 `.rdp` 信任判定，只对 Authenticode 生效 | 同样不参与 | 无（行为一致） |
| SHA-1 指纹 | 为向后兼容保留 | 支持；`decide()` 同时收 SHA-1 与 SHA-256 指纹 | 无 |
| 判定结果语义映射 | 7 个枚举名已知 | 按最合理推断实现，**未与真机对拍** | 中等：策略边界可能不同 |
| `b:` 类型回写 | 实际用 `i:` 表达布尔 | 接受 `b:` 但**必须回写 `i:`** | 无 |
| 注释语法 | 不存在 | 同样不解析，非法行原样保留 | 无 |
| Win7/Win8 多显示器支持粒度 | 未知 | 不做区分，按统一逻辑处理 | 低：老系统上行为可能不同 |
| 未知键 | 忽略 | **原样保留**以便无损回写 | 正向差异 |
| 签名 base64 分组 | 每 64 字符插空格 | 一致 | 无 |
| 非 Windows 平台 | 不适用 | `registry.rs` 给只读空快照 | 无 |

---

## 6 已知问题

### 6.1 6 项「未证实」键：已保留解析但行为未证实

以下 6 项在本次调研中无法从官方文档或本地样本得到确定结论。
**本实现保留它们的解析**（读进未识别键表，不报错、不丢行），
但**不纳入签名保护范围**（不进 `PROTECTED_KEYS`），因此其签名行为未证实：

| # | 键 / 项 | 未证实的具体点 |
| --- | --- | --- |
| 1 | `disableremoteappcapscheck` | 键本身是否存在；若存在是否进保护表 |
| 2 | `autoreconnect max retries` | 键名的大小写与空格形式；是否进保护表 |
| 3 | `remoteprogramflags` | 键是否存在；语义与取值 |
| 4 | `pinconnectionbar` | 键是否存在；是否进保护表 |
| 5 | RD Gateway 的两条策略（server address / auth method） | ADMX 表中留空，独立注册表值名未知 |
| 6 | `use multimon` / `selectedmonitors` 在 Win7/Win8 的支持粒度 | 老客户端是否认这些键 |

**风险方向**：若真实 mstsc 把这 6 项纳入签名，本实现对含这些键的已签名 `.rdp`
会算出不同的 signscope 从而**验签失败**（拒签），而不是误放行——可接受。

同一清单也登记在 [../../docs/KNOWN-ISSUES.md](../../docs/KNOWN-ISSUES.md) §2.1
与 [../../docs/re/INDEX.md](../../docs/re/INDEX.md) 的未证实清单。

### 6.2 `TrustedCertThumbprints` 语义映射未逐条证实

7 个枚举名确认，但「哪种策略组合落到哪个值」未与真机对拍。
`decide()` / `decide_unsigned()` 按推断实现，有单测覆盖，但边界可能与 mstsc 不同。

### 6.3 未与真机 mstsc / rdpsign 做互操作验证

自签路径已验证自洽。与真机的互操作（rdpsign 生成的签名能否被本实现验过、
本实现生成的签名能否被 mstsc 接受）需要能签发证书的 Windows 环境，**尚未做**。

### 6.4 6 项「未证实」以外的键名映射来源

`.rdp` 键名不落盘，只有显示名表在 `mstscax.dll` 里。键名 ↔ 显示名的映射结合了
二进制显示名表与公开的 rdpsign 逆向实现，**逐条已标注来源但未经真机穷举验证**。
