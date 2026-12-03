"""运行三种采样变体的固定时间预算扫描及独立种子验证。"""
import csv
from pathlib import Path
from statistics import median
import sys

from tune import measure, render, run, table


def main(root):
    root.mkdir(parents=True, exist_ok=False)
    reference = root.parent / "restir-tuned-final/reference.pfm"
    if not reference.exists():
        reference = root / "reference.pfm"
        run(render, "reference", "--seed", 9123456, "--frames", 16384, "--output", reference)
    choices = ["baseline", "histogram", "blue-dither", "path-guiding"]
    configs = [f"{family} --history {h}{suffix}"
               for family in choices for h in (5, 20)
               for suffix in ([""] if family != "path-guiding" else
                              [f" --guide-percent {a}" for a in (0, 25, 50)])]
    timings = {c: [] for c in configs}
    for step in range(5):
        for c in configs[step:] + configs[:step]:
            timings[c].append(time_config(c, 128, 128, 512))
    save(root/"timings.csv", ["config", *range(1,6)], [[c,*v] for c,v in timings.items()])
    budget = min(100., 256*min(map(median, timings.values())))
    def evaluate(c, seeds):
        print(c, seeds, flush=True)
        return measure(root, c, seeds, reference, timings[c], budget, False)
    train = [evaluate(c, (10101,707070)) for c in configs]
    winners = [min((r for r in train if r["config"].split()[0]==family
                    and not r["config"].endswith("--guide-percent 0")), key=lambda r:r["equal"])
               for family in choices]
    valid = [evaluate(r["config"], (39133,981241)) for r in winners]
    hd = [[r["config"], *[time_config(r["config"],1920,1080,48) for _ in range(3)]] for r in valid]
    save(root/"1080p.csv", ["config","run1","run2","run3"],hd)
    labels = ["配置","128² ms","等时帧数","等时 RMSE","256 帧 RMSE","单帧 RMSE","低频 ρ₁","低频 Cov₁","累积低频方差","事件/百万","同像素超额复现 pp"]
    def section(name, rows):
        keys=list(rows[0])
        values=[[r[k] for k in keys] for r in rows]
        save(root/f"{name}.csv",keys,values)
        return table(labels,[[f"{v:.5g}" if isinstance(v,float) else v for v in row] for row in values])
    html = f"""<!doctype html><html lang="zh"><meta charset="utf-8"><title>Cornell Box 采样实验</title>
<style>body{{font:16px/1.6 system-ui;margin:3vw}}.scroll{{overflow:auto}}td,th{{padding:.4em;text-align:right;white-space:nowrap;border-bottom:1px solid #ccc}}</style>
<h1>Cornell Box 采样实验</h1><p>RTX 4090，静止针孔相机，128² 漫反射场景。每次采集 256 帧，线性 RGB 参考 16384 spp。
以两个训练种子选择 {budget:.2f} ms 下 RMSE 最低的启用配置，再以另外两个种子复测。低分辨率帧时为五轮中位数，含提交和同步，排除读回。</p>
<h2>独立验证</h2>{section("validation",valid)}<h2>1080p 帧时</h2>{table(["配置","ms/帧，三轮中位数"],[[r[0],round(median(r[1:]),3)] for r in hd])}
<h2>时间相关性</h2><p>低频去除 DC，保留波长 ≥32 px。同像素超额复现为当前种子事件后续复现率减独立种子基线。事件为亮度正残差 &gt;0.25。</p>"""
    details=[]
    for r in valid:
        c=r["config"]
        file=root/("_".join(c.split())+"-39133-noise.csv")
        with file.open() as f:
            for n in csv.DictReader(f):
                details.append([c,n["lag"],n["low_rho"],n["repeat_probability"],n["independent_probability"],n["neighbor_excess"]])
    html+=table(["配置","帧间隔","低频 ρ","同像素复现概率","独立基线","邻域超额"],details)
    html+=f"<h2>调参种子</h2>{section('sweep',train)}"
    html+="""<h2>实现范围</h2><p>Histogram 在固定 8×8 块按三角形及亮度排序，用随机数字移位 Sobol 选三个分层邻居，加中心路径后以排序逆 CDF 重采样。候选数及几何筛选沿用本实验 PT。</p>
<p>Blue Dither 使用自生成 64×64 蓝噪声秩表、帧间随机平移与格内抖动来驱动空间候选的逆 CDF。仅为机制对照，尚未取得该文全文。</p>
<p>Path Guiding 在屏幕 8×8 块从最终路径首方向进行无权重在线 EM，拟合四分量 vMF，下一帧以余弦 BSDF 与引导混合采样并校正 PDF。仅训练首跳，论文的世界空间多顶点模型仍有差距。0% 仅用于消融。</p></html>"""
    (root/"report.html").write_text(html,encoding="utf8")


def time_config(c, w, h, frames):
    output=run(render,*c.split(),"--width",w,"--height",h,"--frames",frames)
    return float(output.split("steady_ms ")[1])


def save(file, header, rows):
    with file.open("w",newline="",encoding="utf8") as f:
        writer=csv.writer(f)
        writer.writerow(header)
        writer.writerows(rows)


if __name__=="__main__":
    main(Path(sys.argv[1]))
