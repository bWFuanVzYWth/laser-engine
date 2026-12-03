"""双分辨率测量冻结 Conditional 和首命中分裂分叉。产物全部位于 target。"""
import csv
import re
import subprocess
import sys
from pathlib import Path
from statistics import median

import numpy as np
from report import table

ROOT = Path("target/experiment/conditional-fork")
DEMO = Path("target/release/cornell_box_restir.exe")
ANALYSIS = Path("target/release/render_analysis.exe")
SEEDS = (39133,981241)
SIZES = [(1920,1080),(3840,2160)]


def run(*args):
    return subprocess.check_output(list(map(str,args)),text=True)


def image(p):
    with p.open("rb") as f:
        assert f.readline().strip()==b"PF"
        w,h=map(int,f.readline().split())
        assert float(f.readline())==-1
        return np.memmap(p,dtype="<f4",mode="r",offset=f.tell(),shape=(h,w,3))[::-1]


def mse(a,b):
    return np.square(a-b).mean(dtype=np.float64)


def dump(file,rows):
    with (ROOT/file).open("w",encoding="utf8",newline="") as f:
        w=csv.DictWriter(f,fieldnames=rows[0])
        w.writeheader()
        w.writerows(rows)


def rows(file):
    with (ROOT/file).open(encoding="utf8") as f:
        return list(csv.DictReader(f))


def demo(w,h,paths,*args):
    flags=["--conditional-paired"] if paths==0 else ["--conditional-split","--paths",paths]
    return run(DEMO,"--headless","--width",w,"--height",h,*flags,*args)


def capture():
    ROOT.mkdir(parents=True,exist_ok=True)
    sweep=[]
    for w,h in SIZES:
        for pose in (0,2):
            ref=ROOT/f"ref-{h}-{pose}.pfm"
            if not ref.exists():
                run("target/release/cornell_box.exe","--headless","--pixel-center","--bounces",11,"--width",w,"--height",h,"--walk-pose",pose,"--frames",8192,"--seed",9123456,"--output",ref)
        ref=image(ROOT/f"ref-{h}-0.pfm")
        # 每轮循环错开配置以分散温度和频率变化。
        counts=[0,2,4,8]
        timing={p:[] for p in counts}
        for i in range(3):
            for p in counts[i:]+counts[:i]:
                output=demo(w,h,p,"--frames",72)
                timing[p].append(float(re.search(r"steady frame mean ([.0-9]+)",output)[1]))
        for p in counts:
            record=dict(height=h,paths=p,ms=median(timing[p]),run1=timing[p][0],run2=timing[p][1],run3=timing[p][2])
            for n in (1,64):
                file=ROOT/f"pilot-{h}-{p}-{n}.pfm"
                demo(w,h,p,"--frames",n,"--seed",10101,"--output",file)
                record[f"rmse{n}"]=np.sqrt(mse(image(file),ref))
            sweep.append(record)
            print(record,flush=True)
    dump("sweep.csv",sweep)
    # 双分辨率均快于冻结版的配置中，优先降低单帧误差；使用独立种子验证。
    winners=[p for p in (2,4,8) if all(next(r["ms"] for r in sweep if r["height"]==h and r["paths"]==p)<=next(r["ms"] for r in sweep if r["height"]==h and r["paths"]==0) for _,h in SIZES)]
    best=max(winners or [2])
    (ROOT/"selected.txt").write_text(str(best))
    for w,h in SIZES:
        for seed in SEEDS:
            for p in (0,best):
                prefix=ROOT/f"{h}-{p}-{seed}"
                print(prefix,flush=True)
                demo(w,h,p,"--seed",seed,"--frames",64,"--frames-dir",str(prefix)+"-frames")
                demo(w,h,p,"--seed",seed,"--motion-budgets",str(prefix)+"-motion")


if __name__=="__main__":
    capture()
