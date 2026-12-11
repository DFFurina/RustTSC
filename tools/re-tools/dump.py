# 从仓库根运行：python tools/re-tools/dump.py；路径基准见 _paths.py。
import os
"""把规范 txt 的字段定义转成紧凑行，供写文档时引用。
用法:
  python _dump.py <spec> <起始行> <结束行> [--raw|--fld]
默认 fld：只输出 "name (N bytes): 描述" 形态的行。
"""
import sys, os, re
from _paths import PROTO_TXT

TXT = PROTO_TXT


def load(spec):
    return open(os.path.join(TXT, spec + ".txt"), encoding="utf-8").read()


NOISE = re.compile(
    r"^(\d+ / \d+|\[MS-|Remote Desktop Protocol:|Copyright|Release:|=== PAGE|"
    r"\d+\.\d+(\.\d+)* [A-Z])"
)


def dump(spec, a, b, mode):
    L = load(spec).split("\n")[a:b]
    out = []
    for ln in L:
        s = ln.strip()
        if not s:
            continue
        if NOISE.match(s):
            continue
        if mode == "fld":
            m = re.match(r"^([A-Za-z_][A-Za-z0-9_\[\]]*)\s*\((\d+|variable|Variable)[^)]*\)\s*:?\s*(.*)$", s)
            if m:
                out.append("| `%s` | %s | %s |" % (m.group(1), m.group(2), m.group(3)[:150]))
                continue
            m2 = re.match(r"^([A-Za-z_][A-Za-z0-9_]*)\s*\(variable\)\s*:?\s*(.*)$", s)
            if m2:
                out.append("| `%s` | variable | %s |" % (m2.group(1), m2.group(2)[:150]))
                continue
            if s.startswith(("0x", "RNS_", "TS_", "RDPGFX_", "RFX_", "CLIPRDR_", "SND", "RAIL", "PNPDR", "DISPLAYCONTROL", "INPUT", "DYNVC", "LICENSE")):
                out.append(s[:160])
        else:
            out.append(s)
    print("\n".join(out))


if __name__ == "__main__":
    mode = "raw"
    if "--fld" in sys.argv:
        mode = "fld"
        sys.argv.remove("--fld")
    if "--raw" in sys.argv:
        sys.argv.remove("--raw")
    dump(sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), mode)
