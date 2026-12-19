"""Paired Linux foreground file-search benchmark; no providers, auto extraction or real data."""
import argparse
import hashlib
import json
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from isolation import child_env


def run(exe, env, cwd, args):
    return subprocess.run([str(exe), *args], cwd=cwd, env=env, capture_output=True, check=True).stdout


def fixture(exe, root):
    cwd=root/"code"
    cwd.mkdir()
    env=child_env(root/"home", PARAGMA_SESSION="managed-search", PARAGMA_NO_USAGE="1", PARAGMA_LOOK="off")
    run(exe,env,cwd,["open","fixture"])
    proj=root/"home"/"projects"/"fixture"
    rows=[]
    # All originals and captions are synthetic. The test queries metadata
    # and accepted captions only; it never opens the payload itself.
    for n in range(1,1001):
        name=f"artifact-{n:04}.bin"
        owner=f"n{n+100}"
        rev="abcdef0123456789"
        content=f"---\nid: {owner}\ntype: note\ntitle: Evidence {n}\n---\n\n## Attachments\n- [{name}]({name}) · 2 B · 2026-01-01 · hash {rev}\n"
        (proj/f"owner-{n}.md").write_text(content)
        key=hashlib.sha256(f"paragma:file:v1:{owner}:{name}".encode()).hexdigest()[:32]
        rows.append(dict(source=f"file:{owner}:{key}",revision=rev,selector="line=1",origin="manual",text=f"an approved excerpt from source {n}"))
    (proj/".pg"/"file-excerpts-v1.json").write_text(json.dumps(rows))
    return cwd,env


def main():
    ap=argparse.ArgumentParser(description=__doc__)
    ap.add_argument("before",type=Path)
    ap.add_argument("after",type=Path)
    ap.add_argument("--runs",type=int,default=11)
    a=ap.parse_args()
    paths=[a.before.resolve(),a.after.resolve()]
    with tempfile.TemporaryDirectory(prefix="pg-files-perf-") as tmp:
        base=Path(tmp)
        (base/"base").mkdir();(base/"new").mkdir()
        fixtures=[fixture(e,base/k) for e,k in zip(paths,["base","new"])]
        results={}
        for query in ["no such accepted sentence","excerpt source 1000"]:
            seen=None
            times=[[],[]]
            for i in range(a.runs+1):
                for j in ([0,1] if i%2 else [1,0]):
                    cwd,env=fixtures[j]
                    start=time.perf_counter()
                    out=run(paths[j],env,cwd,["find","--files",query])
                    ms=(time.perf_counter()-start)*1000
                    if seen is None: seen=out
                    assert seen==out,"answers or evidence order changed"
                    if i: times[j].append(ms)
            if query.startswith("excerpt"): assert b"file:n1100:" in seen
            results[query]={k:{"p50_ms":round(statistics.median(t),2),"p95_ms":round(sorted(t)[int((len(t)-1)*0.95)],2)}
                            for k,t in zip(["before","after"],times)}
        print(json.dumps({"rows":1000,"runs":a.runs,"results":results},indent=2))
if __name__=="__main__":
    main()
