"""在独立于验证集的两个种子上按等时 RGB RMSE 选配置，保存所有结果。"""
import csv
import io
from pathlib import Path
from statistics import median
import subprocess
import sys

import numpy as np
from report import read_frame, table

render = Path("target/release/restir_experiment.exe")
analysis = Path("target/release/render_analysis.exe")
configs = {
    "baseline": [f"baseline --history {h}" for h in (5,20)],
    "conditional": [f"conditional --gather-prefixes {n}" for n in (0,1,4,8)],
    "mcmc": [f"mcmc-{mode} --mutations {n}" for mode in ("replay","vertex","partial") for n in (1,5)],
    "compatibility": [f"compatibility --radius {r}" for r in (30,50,100)],
    "rgb": [f"rgb --history {h}" for h in (5,20,64)],
}


for family in ("conditional","mcmc","compatibility"):
    configs[family] = [f"{c} --history {h}" for c in configs[family] for h in (5,20)]


def run(exe, *args):
    return subprocess.check_output([exe, *map(str,args)], text=True)


def measure(root, config, seeds, reference, times, budget, reuse):
    args = config.split()
    folders = []
    errors = np.zeros(256)
    single_mse = 0
    ref = read_frame(reference)
    for seed in seeds:
        folder = root / ("_".join(args) + f"-{seed}")
        if not (reuse and folder.exists()):
            run(render,*args,"--seed",seed,"--frames-dir",folder)
        total = np.zeros_like(ref)
        for i in range(256):
            frame = read_frame(folder/f"{i:06}.pfm")
            total += frame
            single_mse += np.mean((frame-ref)**2)/(256*len(seeds))
            errors[i] += np.mean((total/(i+1)-ref)**2)/len(seeds)
        folders.append(folder)
    noise = list(csv.DictReader(io.StringIO(run(analysis,"noise",*folders,reference,"--threshold",0.25))))
    with (root / ("_".join(args) + f"-{seeds[0]}-noise.csv")).open("w",newline="") as file:
        writer=csv.DictWriter(file,fieldnames=noise[0].keys())
        writer.writeheader()
        writer.writerows(noise)
    ms = median(times)
    count = max(1,min(256,int(budget/ms)))
    data = noise[0]
    return dict(config=config, ms=ms, frames=count, equal=np.sqrt(errors[count-1]),
                final=np.sqrt(errors[-1]), single=np.sqrt(single_mse), rho=float(data["low_rho"]),
                cov=float(data["low_rho"])*float(data["low_variance"]), accumulated=float(data["low_accum_variance"]),
                events=float(data["event_ppm"]), excess=100*(float(data["repeat_probability"])-float(data["independent_probability"])))


def main(root,reuse=False):
    root.mkdir(parents=True,exist_ok=reuse)
    reference = root/"reference.pfm"
    if not reuse:
        run(render,"reference","--seed",9123456,"--frames",16384,"--output",reference)
    all_configs = sum(configs.values(),[]) + ["mcmc-replay --mutations 0 --history 5","mcmc-replay --mutations 0 --history 20"]
    if reuse:
        with (root/"timings.csv").open() as file:
            times={row[0]:list(map(float,row[1:])) for row in csv.reader(file)}
    else:
        times = {c:[] for c in all_configs}
        for step in range(5):
            for c in all_configs[step:]+all_configs[:step]:
                output = run(render,*c.split(),"--frames",512)
                times[c].append(float(output.split("steady_ms ")[1]))
        with (root/"timings.csv").open("w",newline="") as file:
            csv.writer(file).writerows([[c,*values] for c,values in times.items()])
    budget=min(100.,256*min(map(median,times.values())))
    train = [measure(root,c,(10101,707070),reference,times[c],budget,reuse) for c in all_configs]
    winners = [min((r for r in train if r["config"] in options),key=lambda r:r["equal"]) for options in configs.values()]
    gather_only = [r for r in train if r["config"].startswith("conditional") and not r["config"].startswith("conditional --gather-prefixes 0 ")]
    best_gather = min(gather_only, key=lambda r:r["equal"])
    if best_gather not in winners:
        winners.insert(2,best_gather)
    validation = [measure(root,r["config"],(39133,981241),reference,times[r["config"]],budget,reuse) for r in winners]
    hd = []
    for r in winners:
        c=r["config"]
        samples=[float(run(render,*c.split(),"--width",1920,"--height",1080,"--frames",48).split("steady_ms ")[1]) for _ in range(3)]
        hd.append([c,*samples])
    with (root/"1080p.csv").open("w",newline="") as file:
        csv.writer(file).writerows([["config","run1_ms","run2_ms","run3_ms"],*hd])
    headers = ["配置","ms/帧",f"{budget:.1f} ms 帧数","等时 RMSE","256 帧 RMSE","单帧 RMSE","低频 ρ(1)","低频 Cov(1)","累积低频方差","事件/百万","同像素超额 pp"]
    def section(rows):
        return table(headers,[[r["config"],f'{r["ms"]:.3f}',r["frames"],*[f'{r[k]:.4g}' for k in ("equal","final","single","rho","cov","accumulated","events","excess")]] for r in rows])
    for name,rows in [("validation",validation),("sweep",train)]:
        with (root/f"{name}.csv").open("w",newline="") as file:
            writer=csv.DictWriter(file,fieldnames=list(rows[0]))
            writer.writeheader()
            writer.writerows(rows)
    html="""<!doctype html><html lang="zh"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>Cornell Box 独立种子复测</title><style>body{font:16px/1.6 'Microsoft YaHei',sans-serif;max-width:1400px;margin:3vw auto;padding:1em;color:#173629;background:#fafaf7}.scroll{overflow:auto}td,th{padding:.55em;border-bottom:1px solid #bbb;text-align:right;white-space:nowrap}td:first-child{text-align:left}table{border-collapse:collapse}p{max-width:85ch}</style><h1>Cornell Box · 独立种子复测</h1>
<p>静止 128×128 Lambert Cornell Box，RTX 4090，线性 RGB 参考图为独立 16384 帧均值。每配置五轮，每轮前 8 帧预热、后 504 帧计时，计时不含读回。按最快配置也有足够原始帧的公共预算（见表头），以中位帧时换算完整帧数，再从实拍序列计算前缀 RMSE。训练种子 10101、707070，每种方法选择等时 RMSE 最低的配置，验证种子为 39133、981241。Conditional 另列启用独立 final gather 的最佳配置，以保留该机制的消融对照。低分辨率计时有轮次波动，原始五轮数值见 timings.csv。</p>
<h2>留出验证集</h2>""" + section(validation) + "<h2>1080p 帧时</h2><p>同一 RTX 4090，1920×1080，每轮 8 帧预热加 40 帧计时，三轮独立启动。</p>" + table(["配置","ms/帧（中位数）"],[[r[0],f"{median(r[1:]):.2f}"] for r in hd]) + "<h2>参数扫描</h2>" + section(train) + """
<h2>实现与度量</h2><p>Conditional 保留支持前缀与后缀，final gather 独立采样积分前缀，按二次顶点的几何邻近选择支持点，按双向位移和 MIS 计算条件估计。一个前缀包含 canonical 后缀，其余只取借用项。支持点在屏幕邻域内搜索；静止 Lambert 首跳的前缀吞吐量与 PDF 之比为常数。</p>
<p>MCMC 覆盖随机重放的完整路径变异（replay）、混合位移的重连顶点变异（vertex）与部分路径变异（partial）。比较 1 和 5 次 MH 更新，额外给出同位移的零变异消融。Compatibility 用预计算 R² 同心圆盘、32 个候选、A-ES 加权选择与提前停止。RGB 共用主可见性和初采路径，分别维护三个通道的 reservoir。</p>
<p>低频排除 DC，波长 ≥32 像素。萤火虫候选为正亮度残差超过 0.25 的事件，同像素超额为同运行次帧复现率减独立种子基线（百分点）。仅覆盖针孔相机、静态漫反射与矩形灯，未对照作者逐路径输出，1080p 只测帧时，未测试动态画面。</p></html>"""
    (root/"report.html").write_text(html,encoding="utf-8")
    for row in validation:
        print(row,flush=True)


if __name__=="__main__":
    main(Path(sys.argv[1]), "--reuse-captures" in sys.argv[2:])
