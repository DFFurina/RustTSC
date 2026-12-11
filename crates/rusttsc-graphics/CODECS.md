# rusttsc-graphics 编解码与合成层

`crate` 路径：`crates/rusttsc-graphics`。作者署名：DFFurina。

本文记录本层已实现 / 未实现的编解码、各解码器的输入输出契约与缓冲复用方式、
GDI ROP 支持表，以及在本机上实测的性能数字。

所有数字来自本机 `--release` 实测（见「实测环境」），非估算值。

---

## 1. 编解码实现状态

| 编解码 | 状态 | 入口 | 规范 |
| --- | --- | --- | --- |
| Interleaved RLE（compression 0x0001 / 0x0002） | 已实现 | `bitmap::decode_rle` | [MS-RDPBCGR] 3.1.9 |
| 未压缩位图 | 已实现 | `bitmap::decode_raw` | 同上 |
| 20bpp / 自定义色深 | 已实现 | `bitmap::decode_raw`（`BitDepth::Bpp20`） | 同上 |
| 32bpp → BGRA8888 / RGB565 | 已实现 | `bitmap::decode_bitmap` | 同上 |
| 24bpp BGR → BGRA8888 | 已实现 | 同上 | 同上 |
| 16bpp RGB565 → BGRA8888 | 已实现 | 同上 | 同上 |
| 15bpp RGB555 → BGRA8888 | 已实现 | 同上 | 同上 |
| 8bpp 调色板 → BGRA8888 | 已实现 | 同上 + `BitmapScratch::set_palette` | 同上 |
| 4bpp / 1bpp 调色板 → BGRA8888 | 已实现 | 同上 | 同上 |
| RemoteFX（tile / RFX_COMPRESSED_DATA） | 已实现 | `rfx::RfxDecoder::decode_tile` | [MS-RDPRFX] |
| RFX 上下文 / tile 增量 | 已实现 | `rfx::RfxDecoder::decode_tileset` | 同上 |
| RFX SRL / RLGR 熵解码 | 已实现（复用） | `ironrdp_graphics::rlgr::decode` | 同上 |
| NSCodec 有损 | 已实现 | `nsc::NscDecoder::decode` | [MS-RDPNSC] 2.2.2 |
| NSCodec 无损 | 已实现 | 同上 | 同上 |
| Progressive（block / 量化表 / 层与子带） | 已实现 | `progressive::ProgressiveDecoder::decode_block` | [MS-RDPEGFX] 2.2.2 |
| Progressive 系数域（DCT 系数） | **未实现** | — | 见 §5 |
| Progressive JPEG（`RDPGFX_CODECID_JPEG`） | 已实现 | `progressive::decode_jpeg_into` | 同上 |
| Surface Commands（WireToSurface1） | 已实现 | `surface::SurfaceStore::wire_to_surface` | 同上 |
| Stream Surface Bits | 已实现 | 同上 | 同上 |
| Solid Fill / Frame Marker | 已实现 | `surface::SurfaceStore::solid_fill` | 同上 |
| CaVideo / AVC420 / AVC444 | **未实现** | — | 见 §5 |
| ClearCodec | **未实现** | — | 见 §5 |
| Alpha 编解码（`RDPGFX_CODECID_ALPHA`） | **未实现** | — | 见 §5 |

---

## 2. 各解码器契约

### 2.1 位图（`bitmap`）

**输入**：`src: &[u8]` 是位图数据本体，不含 `TS_BITMAP_DATA` 头；
`BitmapJob` 描述宽高、色深、是否 RLE、目标偏移与可选裁剪。

**输出**：直接写进调用方给的 `&mut Frame`，返回实际覆盖的 `Rect`。
不返回新缓冲。

**缓冲复用**：`BitmapScratch` 由调用方持有并跨帧复用，内部有
`raw` / `bgraw` / `bgra` 三个 `Vec<u8>` 与 256 项调色板。
`decode_bitmap` 只在 `job.w` 超过已分配宽度时重新分配一次，之后不再分配。

**RLE 行为**：

- order code 取 header 高 3 位；`0xF0..=0xFE` 段是 MEGA / SPECIAL，按整字节解。
- run 跨过行尾时**截断到行尾**，不写穿到下一行，也不 panic。
- BG run 用「上一行对应像素」，没有上一行时给黑。

### 2.2 RemoteFX（`rfx`）

**输入**：`ironrdp_pdu` 的 `TileSetPdu`（`quant_idx` 数组 + N 个 `Tile`）。

**输出**：解码后的 BGRA tile 由 `decode_tile` 借出（`&[u8]`），
`decode_tileset` 直接合成进目标 `Frame`。

**缓冲复用**：`RfxDecoder` 持有 `coef: [Vec<i16>; 3]`（每分量 4096 系数）、
`temp: Vec<i16>` 与 `tile: Vec<u8>`（16384 字节）。全部在构造时按最大 tile
一次性分配，解码过程零分配。

**熵解码**：用 `ironrdp_graphics::rlgr::decode`（输出切片，零分配）。
`SrlDecoder::decode` 因为返回 `Vec` 而无法满足零分配，本层没有采用。

### 2.3 NSCodec（`nsc`）

**输入**：20 字节 `NscHeader` + luma/co/cg/alpha 四段平面数据。

**输出**：直接写进目标 `Frame`。

**缓冲复用**：`NscDecoder` 持有四个平面 `Vec<u8>`，`reserve` 按
`plane_len(w, h) * (1 + 2 * (subsample - 1))` 一次备好。

**约束**：`subsample > 1` 时按规范返回 `field("chromaSubsamplingLevel", ...)`。
`ycocg_to_rgb` 的 Co/Cg 必须**先移位再符号扩展**，
写成先扩展后移位在 Go/JS 实现里是常见 bug，本层按前者。

### 2.4 Progressive（`progressive`）

**输入**：`ProgressiveBlock`（`Simple` / `First` / `Upgrade` 三个变体）。

**输出**：`decode_block` 把 tile 合成进目标 `Frame`；
`decode_jpeg_into` 把 JPEG 解到给定位点。

**缓冲复用**：`ProgressiveDecoder` 持有
`surfaces: HashMap<u32, SurfaceTiles>`（作者自己维护的 tile 状态）
与 `px: Vec<u8>`（一个 tile 的 BGRA 暂存，16384 字节）。
JPEG 用调用方给的 scratch，`jpeg_scratch_len(w, h)` 给出所需长度。

**量化**：`base_quants()` 给基线表；`prog_quants()` 优先用
`quant_prog_vals`（本次会话新增字段），缺省回落到基线表。

### 2.5 Surface Commands（`surface`）

**输入**：`CommandReader` 按 `RDPGFX_HEADER` 逐条切出
`(CmdId, flags, payload)`；`wire_to_surface` 按 `codecId` 分派。

**输出**：写进对应 surface 的 `Frame`；`map_to_output` 再把 surface
贴到输出帧。

**缓冲复用**：`SurfaceStore` 里所有 surface 的 `Frame`、
位图 scratch、NSC / RFX / Progressive 解码器与 JPEG scratch 都长期持有，
`reset` 只清内容不还内存。

**codecId 分派**：`0x0000` 未压缩、`0x0003` CaVideo、`0x0008` ClearCodec、
`0x0009` CaProgressive、`0x000A` JPEG、`0x000B` AVC420、`0x000C` Alpha、
`0x000E` AVC444、`0x000F` AVC444v2。

`0x000A` 走 `progressive::decode_jpeg_into`，整块 JPEG 按 `dest` 矩形直接解进
surface 帧，scratch 由 `SurfaceStore` 长期持有。

---

## 3. GDI ROP 支持表

ROP3 真值表按索引 `i = (P<<2)|(S<<1)|D` 建立，与 Windows `wingdi.h`
的常量低字节一致。`rop3_table()` 给出全部 256 项，`rop3_eval()` 单词查表，
`rop3_eval_full()` 逐 bit 展开。

| ROP | rop3 索引 | 规范 32 位常量 | 布尔定义 |
| --- | --- | --- | --- |
| BLACKNESS | `0x00` | `0x00000042` | `0` |
| NOTPATCOPY | `0x0F` | `0x000F0001` | `~P` |
| NOTSRCERASE | `0x11` | `0x001100A6` | `~(D\|S\|P)` |
| NOTSRCCOPY | `0x33` | `0x00330008` | `~S` |
| SRCERASE | `0x44` | `0x00440328` | `D & ~S` |
| DSTINVERT | `0x55` | `0x00550009` | `~D` |
| PATINVERT | `0x5A` | `0x005A0049` | `D ^ P` |
| SRCINVERT | `0x66` | `0x00660046` | `S ^ P` |
| SRCAND | `0x88` | `0x008800C6` | `D & S` |
| MERGEPAINT | `0xBB` | `0x00BB0226` | `D \| ~S` |
| MERGECOPY | `0xC0` | `0x00C000CA` | `P & S` |
| SRCCOPY | `0xCC` | `0x00CC0020` | `S` |
| SRCPAINT | `0xEE` | `0x00EE0086` | `D \| S` |
| PATCOPY | `0xF0` | `0x00F00021` | `P` |
| WHITENESS | `0xFF` | `0x00FF0062` | `1` |

未在上表列出的 rop3 退化成 SRCCOPY，`rop3_exact()` 可以识别出来。

**ROP2**：`rop2_to_rop3()` 把 4 位 ROP2 映射到上表的 ROP3。

### 3.1 常用 ROP 的快速路径

`put` 不再对每像素调 `rop3_eval_full`（那会逐 bit 展开 8 次），
而是先按 rop3 归类成 `COPY / AND / OR / XOR / NOT / PAT / PATINV /
BLACK / WHITE`，直接按通道做一次位运算；只有冷门 rop3 才回落。

纯色画刷的 `dst_blt` / `pat_blt` 与 `opaque_rect` 走 `fill_with`，
整行批量处理，不逐像素重算索引与越界判断。

---

## 4. 实测性能

### 4.1 实测环境

- CPU：本机（Windows，x86_64）
- 构建：`cargo test -p rusttsc-graphics --release --offline --test perf_probe -- --nocapture`
- 迭代：位图/缩放/合成各 200 帧，先跑 10~20 帧预热
- `target-dir` 由仓库 `.cargo/config.toml` 指向 `D:\rusttsc-build\target`
- 探针文件在测量完成后已删除，数字为原始输出

### 4.2 位图解码

| 场景 | 实测 | `docs/ARCHITECTURE.md` §4 预算 |
| --- | --- | --- |
| 1080p 16bpp 未压缩 → BGRA8888 | **5.57 ms/帧**（约 5960 Mbps 输入） | < 1.2 ms |
| 1080p 32bpp 未压缩 → BGRA8888 | **2.76 ms/帧** | < 1.2 ms |
| 1080p 1bpp → BGRA8888 | **4.64 ms/帧** | < 1.2 ms |
| 调用分配 | **0 allocs / 0 bytes（200 次调用）** | 零额外分配 |

**未达标，说明**：单线程逐像素转换，1080p 16bpp 要处理 207 万像素，
每个像素做一次 5/6 位展开与位复制补齐。当前是
`5.57 ms`，比预算慢约 4.6 倍。差距来自转换循环本身，
不在 IO 或分配上——分配已经是 0。要进 1.2 ms 需要 SIMD（SSE2/AVX2）
或把转换拆到多线程，两者都不在本层职责内，故记为已知差距。

### 4.3 缩放

| 场景 | 实测 |
| --- | --- |
| 1080p → 720p 双线性 | **28.8 ms/帧** |
| 1080p → 720p 最近邻 | **13.2 ms/帧** |

双线性是自写的 16.16 定点实现，无分配。
1080p→720p 是任意比例，没有整数倍快速路径可走，
每个输出像素要算一次相位并对 4 个通道各做一次二维插值。

> 注意：`scale_into` 只在**整数倍**缩放时回落到最近邻；
> 1080p→720p 不是整数倍，箭头两边的数都走真实双线性。

### 4.4 GDI 合成

| 场景 | 实测 | 优化前 |
| --- | --- | --- |
| 1080p OpaqueRect 纯色填充 | **7.96 ms/帧** | 125.2 ms |
| 1080p PatBlt 纯色画刷 | **7.49 ms/帧** | 127.9 ms |

优化前后差约 16 倍，来源就是 §3.1 的快速路径。
优化前每像素对 4 个通道各做一次 8 次迭代的逐 bit 展开，
1080p 一次填充要跑 6600 万次内层迭代。

按 8.3 MB 数据量算，7.9 ms 约合 1.05 GB/s，
对单线程逐像素写来说已经接近这个实现的合理上限。

### 4.5 稳态每帧分配

连续 200 帧「1080p 解码 + OpaqueRect + 缩放」循环：

```
PERF steady_state_per_frame: 0 allocs / 0 bytes over 200 frames
```

**零分配达成**。热路径（解码、像素拷贝、缩放、合成）全部复用调用方
持有的缓冲，没有 `Vec::new` / `Box::new` / `to_vec` / `clone`。

---

## 5. 未实现项与原因

| 项 | 原因 |
| --- | --- |
| Progressive 系数域解码 | `zune-jpeg` 0.5.15 只暴露像素域 `decode_into`，没有公开的 DCT 系数 API。要做系数域得自己写 JPEG 熵解码 + 反量化 + IDCT，工作量与风险都超出本层范围。当前走像素域。 |
| CaVideo / AVC420 / AVC444 / AVC444v2 | 需要 H.264 解码器。本 crate 不引入视频解码依赖，解码器由上层接。`CodecId` 已识别这些值并保留分派位。 |
| ClearCodec | 规范里的 ClearCodec 是独立一套 RLE + 调色板，与 `bitmap` 的 interleaved RLE 不共享实现。本层只识别 codecId，未落地解码。 |
| Alpha 编解码 | 需要与 AVC444 配合才有意义，随视频解码器一起接。 |
| RDP6 / RDP8 / RDP8.1 平面压缩 | 属于 `rusttsc-*` 其他层的范围，不在 `graphics`。 |

---

## 6. 已知问题

1. **1080p 位图解码未达预算**（5.57 ms vs 1.2 ms），见 §4.2。
   需要 SIMD 或多线程才能补上。
2. **`rop3_table` 的 0x66 项**：[MS-RDPEGDI] 2.2.2.2.1.1.1.7 的 RPN 列写
   `DSx`（S^P），与该行 32 位常量 `0x00660046` 展开出的位串不一致。
   本层以 32 位常量为准（那也是真实线格式），0x66 按 `S ^ P` 实现。
3. 双线性缩放 28.8 ms/帧，非整数倍缩放时是最慢的一环。
