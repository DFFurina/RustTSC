# 从仓库根运行：python tools/re-tools/mine.py；路径基准见 _paths.py。
import os
"""从规范 txt 抽字段表与常量。用法:
  python _mine.py fld <spec> <pat...>     抽 "字段名 (N bytes):" + 其常量表
  python _mine.py sec <spec> <start> <end> 抽章节文本
  python _mine.py g <spec> <regex> [n]    正则行搜索
  python _mine.py heads <spec> <regex>    列章节标题
"""
import sys, os, re
from _paths import PROTO_TXT

TXT = PROTO_TXT


def load(spec):
    return open(os.path.join(TXT, spec + ".txt"), encoding="utf-8").read()


def fld(spec, pats):
    t = load(spec)
    lines = t.split("\n")
    for pat in pats:
        rx = re.compile(pat, re.I)
        for i, ln in enumerate(lines):
            if rx.search(ln):
                # 打印该行 + 后续常量行
                out = [ln.strip()]
                for j in range(i + 1, min(i + 26, len(lines))):
                    s = lines[j].strip()
                    if not s:
                        continue
                    if re.match(r"^\d+\.\d", s):
                        break
                    out.append(s)
                print("--- %s :: %s" % (spec, pat))
                print("\n".join(out))
                print()


def sec(spec, a, b):
    t = load(spec)
    i = t.find(a)
    if i < 0:
        print("NOTFOUND", a)
        return
    j = t.find(b, i + 1) if b else -1
    print(t[i: j if j > 0 else len(t)])


def g(spec, pat, n=80):
    lines = load(spec).split("\n")
    rx = re.compile(pat)
    c = 0
    for i, ln in enumerate(lines):
        if rx.search(ln):
            print(i, ln.rstrip()[:220])
            c += 1
            if c >= n:
                break


def heads(spec, pat, n=200):
    g(spec, pat, n)


if __name__ == "__main__":
    m = sys.argv[1]
    if m == "fld":
        fld(sys.argv[2], sys.argv[3:])
    elif m == "sec":
        sec(sys.argv[2], sys.argv[3], sys.argv[4] if len(sys.argv) > 4 else "")
    elif m == "g":
        g(sys.argv[2], sys.argv[3], int(sys.argv[4]) if len(sys.argv) > 4 else 80)
    elif m == "heads":
        heads(sys.argv[2], sys.argv[3])
