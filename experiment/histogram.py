"""固定 history=5，对照并行排序、对称选样和反向缓存的耗时与误差。"""
from pathlib import Path
from statistics import median
import sys

import numpy as np
from sampling import save, time_config
from tune import measure, read_frame, render, run, table


def main(root):
    root.mkdir(parents=True,exist_ok=False)
    configs=[v+" --history 5" for v in ("baseline","histogram","histogram-parallel","histogram-paired","histogram-paired --retrace-pairs")]
    timings={}
    for w,h,n in [(128,128,512),(1920,1080,80)]:
        samples={c:[] for c in configs}
        for step in range(5):
            for c in configs[step:]+configs[:step]:
                samples[c].append(time_config(c,w,h,n))
        save(root/f"time-{w}.csv",["config","ms1","ms2","ms3","ms4","ms5"],[[c,*v] for c,v in samples.items()])
        timings[w]=samples
    rows=[]
    seeds=(39133,981241)
    ref=root.parent/"restir-tuned-final/reference.pfm"
    for c in configs:
        print(c,flush=True)
        rows.append(measure(root,c,seeds,ref,timings[128][c],100,False))
    save(root/"validation.csv",list(rows[0]),[list(r.values()) for r in rows])
    checks=[]
    for a,b in [(configs[1],configs[2]),(configs[3],configs[4])]:
        maximum=0
        identical=0
        for seed in seeds:
            def series(c):
                return root/("_".join(c.split())+f"-{seed}")
            for idx in range(256):
                file=f"{idx:06}.pfm"
                diff=np.abs(read_frame(series(a)/file)-read_frame(series(b)/file)).max()
                identical+=int(diff==0)
                maximum=max(maximum,diff)
        checks.append([a,b,identical,maximum])
    diag=[]
    for c in configs[1:4]:
        file=root/(c.split()[0]+"-neighbors.pfm")
        run(render,*c.split(),"--neighbor-stats","--seed",seeds[0],"--frames",256,"--output",file)
        accepted,broken,hits=read_frame(file).sum(axis=(0,1))
        diag.append([c,accepted/hits,broken/accepted])
    save(root/"neighbors.csv",["config","accepted_per_hit","broken_fraction"],diag)
    save(root/"checks.csv",["first","second","identical_frames","max_abs_diff"],checks)
    shift_dir=root/"shift-check"
    run(render,*configs[3].split(),"--check-shifts","--seed",seeds[0],"--frames",256,"--frames-dir",shift_dir)
    shift_max=np.maximum.reduce([read_frame(file).max(axis=(0,1)) for file in shift_dir.glob("*.pfm")])
    result=[]
    for r in rows:
        c=r["config"]
        result.append([c,median(timings[1920][c]),r["ms"],r["frames"],*[r[k] for k in ("equal","single","final","rho","accumulated","events","excess")]])
    def pretty(headers,rows):
        return table(headers,[[f"{v:.6g}" if isinstance(v,float) else v for v in row] for row in rows])
    html="""<!doctype html><html lang="zh"><meta charset="utf-8"><title>Histogram 排序与配对</title>
<style>body{font:16px/1.65 system-ui;margin:3vw;color:#173528}.scroll{overflow:auto}td,th{padding:.45em;border-bottom:1px solid #ccc;text-align:right;white-space:nowrap}</style>
<h1>Histogram 排序与对称配对</h1><p>RTX 4090，固定 history=5 的静止 Cornell Box。两种分辨率分别交错运行五轮取中位数，整帧计时含提交与等待，排除读回。128² 每轮 512 帧，1080p 每轮 80 帧，各去掉前 8 帧。128² 质量用种子 39133、981241 各 256 帧和独立 16384 spp 参考图；等时质量按 128² 帧时换算。低频去 DC，波长至少 32 像素。萤火虫亮度正残差阈值 0.25。</p>"""
    html+=pretty(["配置","1080p ms","128² ms","100 ms 帧数","等时 RMSE","单帧 RMSE","256 帧 RMSE","低频 ρ₁","累积低频方差","事件/百万","次帧超额复现 pp"],result)
    html+="<h2>配对检查</h2><p>种子 39133，256 帧。有效邻居通过几何筛选。失配指另一端同槽未指回或未通过筛选。</p>"+pretty(["配置","每命中有效邻居","失配边占比"],diag)
    html+="<h2>逐帧等价性</h2>"+pretty(["配置 A","配置 B","完全相同帧数 / 512","最大绝对 RGB 差"],checks)
    html+="<p>parallel 用 8×8 共享内存双调排序并直接写邻居。paired 在三个亮度层间循环移位，同槽双向配对，落单留空。retrace-pairs 保留相同邻居并显式重算反向位移。</p></html>"
    html=html.replace("</html>",f"<p>256 帧同状态逐边检查中，吞吐量最大绝对差为 {shift_max[0]:.4g}，Jacobian 与重连 Jacobian 最大绝对差分别为 {shift_max[1]:.4g} 和 {shift_max[2]:.4g}。独立运行时，重采样选择可能随历史分叉。</p></html>")
    (root/"report.html").write_text(html,encoding="utf8")


if __name__=="__main__":
    main(Path(sys.argv[1]))
