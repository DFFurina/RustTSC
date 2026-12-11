# 从仓库根运行：python tools/re-tools/pdftxt.py；路径基准见 _paths.py。
import os
"""MS-RDP 规范 PDF -> 文本。按需切片：--sec 用于输出章节范围。"""
import sys, os, re
from pypdf import PdfReader
from _paths import PROTO_RAW

RAW = PROTO_RAW
PDF = os.path.join(RAW, "pdf")
TXT = os.path.join(RAW, "txt")
os.makedirs(TXT, exist_ok=True)


def conv(name):
    src = os.path.join(PDF, name + ".pdf")
    dst = os.path.join(TXT, name + ".txt")
    if os.path.exists(dst):
        print("SKIP", name)
        return
    if not os.path.exists(src):
        print("MISS", name)
        return
    r = PdfReader(src)
    out = []
    for i, p in enumerate(r.pages):
        try:
            out.append("\n=== PAGE %d ===\n" % (i + 1) + (p.extract_text() or ""))
        except Exception as e:
            out.append("\n=== PAGE %d ===\n<ERR %s>\n" % (i + 1, e))
    open(dst, "w", encoding="utf-8").write("".join(out))
    print("OK", name, len(out), "pages")


def show(name, start, end):
    """输出 section 起始标记之间的文本。"""
    p = os.path.join(TXT, name + ".txt")
    t = open(p, encoding="utf-8").read()
    i = t.find(start)
    if i < 0:
        print("NOTFOUND", start)
        return
    j = t.find(end, i + 1) if end else len(t)
    if j < 0:
        j = len(t)
    print(t[i:j])


if __name__ == "__main__":
    if len(sys.argv) == 1:
        for n in sorted(x[:-4] for x in os.listdir(PDF) if x.endswith(".pdf")):
            conv(n)
    elif sys.argv[1] == "--sec":
        show(sys.argv[2], sys.argv[3], sys.argv[4] if len(sys.argv) > 4 else "")
    elif sys.argv[1] == "--grep":
        pat = re.compile(sys.argv[2])
        p = os.path.join(TXT, sys.argv[3] + ".txt")
        for i, line in enumerate(open(p, encoding="utf-8")):
            if pat.search(line):
                print(i, line.rstrip()[:200])
