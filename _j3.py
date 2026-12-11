import json, io
t = io.open(r"D:\RustTSC\_j3.txt", encoding="utf-8-sig").read()
i = t.find("{")
d = json.loads(t[i:])
for j in d.get("jobs", []):
    print(f"{j['name']}: {j['conclusion']}  id={j['id']}")
    for s in j.get("steps", []):
        if s.get("conclusion") not in ("success", "skipped", None):
            print(f"    FAILED: {s['name']}")
