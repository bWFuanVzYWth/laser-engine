"""逐时刻重放持续运动，并为该帧的真实姿态生成独立参考图。"""
from fork_bench import ROOT, SEEDS, SIZES, demo, dump, image, mse, rows, run
import numpy as np


def measure():
    result=[]
    best=int((ROOT/"selected.txt").read_text())
    for w,h in SIZES:
        for p in (0,best):
            for seed in SEEDS:
                dest=ROOT/f"{h}-{p}-{seed}-moving"
                if not (dest/"budgets.csv").exists():
                    demo(w,h,p,"--seed",seed,"--motion-duration-ms",500,"--motion-budgets",dest)
                for r in rows(dest.relative_to(ROOT)/"budgets.csv"):
                    budget=int(r["budget_ms"])
                    ref=dest/f"ref-{budget}.pfm"
                    if not ref.exists():
                        run("target/release/cornell_box.exe","--headless","--width",w,"--height",h,"--bounces",11,"--pixel-center","--walk-fraction",r["pose_fraction"],"--frames",1024,"--seed",9123456,"--output",ref)
                    assert int(r["accumulated"])==1
                    result.append(dict(h=h,paths=p,seed=seed,**r,rmse=np.sqrt(mse(image(dest/f"{budget}.pfm"),image(ref)))))
                print(h,p,seed,flush=True)
    dump("moving.csv",result)


if __name__=="__main__":
    measure()
