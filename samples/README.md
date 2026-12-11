# 官方样本（不进版本库）

本目录存放用于逆向分析的官方远程桌面客户端二进制。因为受版权保护且体积大，`.gitignore` 已排除二进制本体，只保留本说明。

把样本放回本目录后即可复现 `docs/re/` 下的分析结论。

| 文件 | 字节 | 版本 | SHA256 |
| --- | ---: | --- | --- |
| `mstsc.exe` | 3,690,496 | 10.0.17763.1 (WinBuild.160101.0800) | `7E29BEEF57C6D35C74BF2420F128C9CF50530EDCE91D40E649EDC879CA9FC16E` |
| `mstscax.dll` | 8,909,312 | 10.0.18362.1556 (WinBuild.160101.0800) | `87056F2F4FCDD2E3E0E44258983619CA83B2EB4943A8BE6770CFF9C7837D931B` |
| `mstsc.exe.mui` | 35,840 | 10.0.18362.1 | — |
| `mstscax.dll.mui` | 64,512 | 10.0.18362.1 | — |

来源：本机 `C:\Windows\System32\`。

## 校验

```powershell
Get-FileHash samples\mstsc.exe, samples\mstscax.dll -Algorithm SHA256
```

二进制本体不随仓库分发。`docs/re/` 里的结论全部可由上述哈希对应的二进制复现。
