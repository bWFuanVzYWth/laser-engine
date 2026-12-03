"""测量像素抗锯齿目标的误差，以及相同路径数的普通 Sobol PT 控制组。"""
from fork_bench import ROOT, SEEDS, SIZES, dump, image, mse, run
import numpy as np


def controls():
    data=[]
    for w,h in SIZES:
        calc=lambda *args:run("target/release/cornell_box.exe","--headless","--width",w,"--height",h,"--bounces",11,*args)
        aa=ROOT/f"ref-{h}-aa.pfm"
        if not aa.exists():
            calc("--frames",8192,"--seed",9123456,"--output",aa)
        center=image(ROOT/f"ref-{h}-0.pfm")
        for p in (0,8):
            err=0
            for seed in SEEDS:
                folder=ROOT/f"{h}-{p}-{seed}-frames"
                total=np.zeros_like(center)
                for i in range(64):
                    total+=image(folder/f"{i:06}.pfm")/64
                err+=mse(total,image(aa))/2
            data.append(dict(h=h,method=f"paths={p}",reference="AA",samples="64 frames",rmse=np.sqrt(err)))
        for n in (1,8,64,512):
            err=0
            for seed in SEEDS:
                file=ROOT/f"pt-{h}-{n}-{seed}.pfm"
                if not file.exists():
                    calc("--pixel-center","--frames",n,"--seed",seed,"--output",file)
                err+=mse(image(file),center)/2
            data.append(dict(h=h,method="Sobol PT",reference="center",samples=n,rmse=np.sqrt(err)))
    dump("controls.csv",data)


if __name__=="__main__":
    controls()
