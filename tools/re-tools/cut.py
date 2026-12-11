# 从仓库根运行：python tools/re-tools/cut.py；路径基准见 _paths.py。
"""按行号批量切规范文本到工作底稿目录，写文档时用 read 局部查看。"""
import os, re, sys, json
from _paths import PROTO_NOTES, PROTO_TXT

TXT = PROTO_TXT
OUT = PROTO_NOTES
os.makedirs(OUT, exist_ok=True)

NOISE = re.compile(
    r"^(\d+ / \d+|\[MS-[A-Z]+\] - v|Remote Desktop Protocol:|Copyright|Release:|=== PAGE)"
)


def find(spec, pat, nth=1):
    """返回 pat 第 nth 次出现的行号"""
    L = open(os.path.join(TXT, spec + ".txt"), encoding="utf-8").read().split("\n")
    c = 0
    for i, ln in enumerate(L):
        if pat in ln and ln.strip().startswith(pat):
            c += 1
            if c == nth:
                return i
    return -1


def cut(spec, a, b, tag):
    L = open(os.path.join(TXT, spec + ".txt"), encoding="utf-8").read().split("\n")
    seg = [x.strip() for x in L[a:b]]
    seg = [x for x in seg if x and not NOISE.match(x)]
    p = os.path.join(OUT, "%s__%s.txt" % (spec, tag))
    open(p, "w", encoding="utf-8").write("\n".join(seg))
    print("WROTE", os.path.basename(p), len(seg), "lines")


if __name__ == "__main__":
    cmd = sys.argv[1]
    if cmd == "find":
        print(find(sys.argv[2], sys.argv[3], int(sys.argv[4]) if len(sys.argv) > 4 else 1))
    elif cmd == "cut":
        cut(sys.argv[2], int(sys.argv[3]), int(sys.argv[4]), sys.argv[5])
    elif cmd == "scan":
        # 列某规范中所有 2.2 / 3.x 节标题行号
        spec = sys.argv[2]
        L = open(os.path.join(TXT, spec + ".txt"), encoding="utf-8").read().split("\n")
        rx = re.compile(r"^\s*(\d+(\.\d+)+)\s+([A-Z][A-Za-z0-9_()\- :,/.\[\]]{3,80})\s*$")
        for i, ln in enumerate(L):
            m = rx.match(ln)
            if m and not ln.strip().endswith("."):
                print(i, m.group(1), m.group(3)[:90])
