# 逆向结论索引

作者：DFFurina

本目录是对本机 Windows 自带 `mstsc.exe` / `mstscax.dll` 的静态逆向结论。
目的不是复制它，而是**确认 Rust 重写要对齐哪些行为、哪些行为可以放弃**。

样本（不入库，校验方式见 [samples/README.md](../../samples/README.md)）：

| 样本 | 版本 | 用途 |
| --- | --- | --- |
| `samples/mstsc.exe` | 10.0.18362.1316（Win10 1903） | 命令行解析、`.rdp` 签名代码路径与其错误串 |
| `samples/mstscax.dll` | 同批 | 设置显示名表、注册表路径、虚拟通道名、RAIL order 名、类型库 |
| `samples/mstsc.exe.mui` / `samples/mstscax.dll.mui` | 同批 | 本地化串（已查，无新增可用键名） |

## 文件

| 文件 | 内容 |
| --- | --- |
| [mstsc-cli.md](mstsc-cli.md) | 命令行参数完整表：帮助串里的、未写进帮助串但样本里存在的开关、解析行为实测推断、与 `.rdp` 键的对应、未证实清单 |

## 结论摘要

以下结论都来自样本，`docs/compat/` 里的规格文档直接引用它们。

1. **`.rdp` 键名不落盘**。`mstscax.dll` 里只有**显示名**表（`Full Address`、`connection type`、
   `BitmapCachePersistEnable` …，共 62 项 UTF-16 串），小写的文件键名不以明文存在。
   键名 ↔ 显示名的映射结合了二进制显示名表与公开的 rdpsign 逆向实现。
   证据：`tools/re-tools/data/name-tables-mstscax.txt`。
2. **签名校验的 12 步顺序可从错误串还原**，不需要反汇编。样本里的
   `CRdpSettingsStore::*`、`Failed GenerateSignScope`、`invalid length of signature field`、
   `too few bytes in signature` 等串正好对应 12 个阶段。
   证据：`tools/re-tools/data/mstsc_exe.ascii.txt`。
3. **策略结果枚举确有 7 个**：`ALLOW` / `BLOCK` / `PROMPT` / `UNSIGNED` / `BLOCKED` / `USER` /
   `THIRD_PARTY`，与 `AllowSignedFiles`、`AllowUnsignedFiles`、`TrustedCertThumbprints` 三个策略值配套。
4. **`\Client` 子键确实存在**：`Software\Policies\Microsoft\Windows NT\Terminal Services\Client`。
   但 ADMX 文档把客户端策略的注册表位置写成父键——两处都要读。
   证据：`tools/re-tools/data/registry-paths.tsv`。
5. **类型标记串有三个**：`":.i.:"`、`":.s.:"`、`":.b.:"`。说明解析器确实识别 `b:` 类型，
   尽管官方文档里只用 `i`/`s`。
6. **虚拟通道名与 RAIL order 名**可直接从 `mstscax.dll` 取出，不必猜。
   证据：`tools/re-tools/data/virtual-channels-raw.tsv`。
7. **命令行共有两批参数**：帮助串里公开的，以及样本里存在但帮助串不写的
   （例如 `v:`、`k:`、`gd:` 等进度显示与网关开关）。
   证据：`tools/re-tools/data/cli-args-raw.tsv`。

## Rust 重写最小可用集

按「阶段 1 能连上并把桌面画出来」倒推，逆向结论里**必须**落地的部分：

| 项 | 落地位置 | 状态 |
| --- | --- | --- |
| `.rdp` 键名 ↔ 显示名映射（用于建签名串） | `crates/rusttsc-cfg/src/rdpfile.rs`（`RdpKey`） | 已完成 |
| 12 步签名校验与其错误阶段 | `crates/rusttsc-cfg/src/sign.rs`（`SignStage`） | 已完成 |
| 三个信任策略值与 7 个判定结果 | `crates/rusttsc-cfg/src/sign.rs`（`TrustPolicy` / `SignDecision`） | 已完成 |
| 注册表策略读取（HKLM + HKCU，含 `\Client` 子键） | `crates/rusttsc-cfg/src/registry.rs` | 已完成 |
| 命令行参数表 | `crates/rusttsc-cli/src/args.rs` | 已完成 |
| 虚拟通道名表 | `crates/rusttsc-pdu/src/channel.rs` | 已完成 |
| RAIL order 名 | `crates/rusttsc-pdu`（RAIL） | 待阶段 3 |

**明确不做**（样本行为但重写不需要）：`.rdp` 的 Win7/Win8 兼容分支、
`mstscax.dll` 里的 ActiveX 宿主与 IE 嵌入路径、MUI 本地化串的逐条对齐。

## 工具与数据

所有抽取脚本在 `tools/re-tools/`，全部从仓库根运行（路径基准见该目录的 `_paths.py`）：

| 脚本 | 产出 |
| --- | --- |
| `pe.py` | PE 结构（节表、导入表、资源表）→ `*.pe.json` |
| `strings.py` | ASCII / UTF-16 串提取 → `*.ascii.txt` / `*.utf16.txt` / `*.strings.json` |
| `tables.py` | 显示名表与资源名表 → `name-tables-*.txt` |
| `typelib.py` | COM 类型库 → `typelib-*.txt` / `typelib-summary.txt` |
| `miner.py` / `final_mine.py` | 汇总挖掘：注册表路径、虚拟通道、CLI 参数、错误串 |
| `summarize.py` / `tables.py` | 结论汇总 → `tables-summary.txt` |
| `imports_summary.py` / `rawfind.py` / `tl_filter.py` / `strings.py` | 按需检索辅助 |
| `dbg*.py`（`dbg2`/`dbg3`/`dbg4`/`dbg_exp`） | 一次性调试片段，留档备查 |

中间产物与挖掘结论统一放在 `tools/re-tools/data/`（随仓库提交），
原来的 `docs/re/_data/`、`docs/re/_mined/`、`docs/re/_scripts/` 已并入该目录。

## 未证实清单

以下是本次逆向**没能**得到确定结论的项，实现前需实测：

| 项 | 现状 |
| --- | --- |
| `.rdp` 的注释语法 | 推定不存在（样本无相关代码路径，官方文档也无说明） |
| `b:` 类型在真实 `.rdp` 中的使用 | 解析器识别该标记，但官方文档只用 `i`/`s` |
| `disableremoteappcapscheck` | 键的存在性未证实 |
| `autoreconnect max retries` | 键的存在性未证实 |
| `remoteprogramflags` | 键的存在性未证实 |
| `pinconnectionbar` | 键的存在性未证实 |
| `TrustedCertThumbprints` 判定结果枚举与语义的一一对应 | 7 个枚举名确认，但「哪个值对应哪种场景」未逐条证实 |
| RD Gateway 两条策略（server address / auth method）的独立注册表值名 | ADMX 表中留空 |
| Win7/Win8 客户端对 `use multimon`、`selectedmonitors` 的支持粒度 | 未查 |
| `mstscax.dll` 里小写 `.rdp` 键名的存储形式 | 未发现明文；疑似编码存储 |

前 6 项已同步登记到 [../KNOWN-ISSUES.md](../KNOWN-ISSUES.md)，
并在 `crates/rusttsc-cfg/COMPAT.md` 的「已知问题」段标注「已保留解析但行为未证实」。
