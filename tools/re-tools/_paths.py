# -*- coding: utf-8 -*-
"""
本工具集的路径基准。

设计目标：所有脚本都从仓库根目录运行（`python tools/re-tools/<脚本>.py`），
且在任意盘符/目录下都成立，不再出现硬编码的 `D:\\RustTSC`。

用法：
    from _paths import REPO, RE_DATA, RE_MINE, PROTO_RAW, PROTO_TXT, PROTO_NOTES
"""

import os

# 本文件位于 <REPO>/tools/re-tools/_paths.py，向上三级即仓库根。
_HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(os.path.dirname(_HERE))

# 逆向中间产物（由提取脚本生成，随仓库提交）
RE_DATA = os.path.join(REPO, "tools", "re-tools", "data")
# 逆向挖掘结论（随仓库提交）
RE_MINE = os.path.join(REPO, "tools", "re-tools", "data")
# 官方文档原件目录（不随仓库提交，见 docs/proto/README.md 的重新获取步骤）
PROTO_RAW = os.path.join(REPO, "docs", "proto", "_raw")
PROTO_TXT = os.path.join(PROTO_RAW, "txt")
PROTO_NOTES = os.path.join(PROTO_RAW, "notes")

# 官方客户端样本（不随仓库提交，校验方式见 samples/README.md）
SAMPLES = os.path.join(REPO, "samples")
SAMPLE_MSTSC = os.path.join(SAMPLES, "mstsc.exe")
SAMPLE_MSTSC_MUI = os.path.join(SAMPLES, "mstsc.exe.mui")
SAMPLE_MSTSCAX = os.path.join(SAMPLES, "mstscax.dll")
SAMPLE_MSTSCAX_MUI = os.path.join(SAMPLES, "mstscax.dll.mui")


def ensure(p):
    """确保目录存在并返回它。"""
    os.makedirs(p, exist_ok=True)
    return p
