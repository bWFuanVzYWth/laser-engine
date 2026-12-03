"""在相同种子和历史长度下测试 Conditional 后缀的分层对称配对。"""
import csv
from pathlib import Path
from statistics import median
import sys

from sampling import save, time_config
from tune import measure, read_frame, render, run, table


def main(root):
    root.mkdir(parents=True, exist_ok=False)
    reference = root.parent / "restir-tuned-final/reference.pfm"
    if not reference.exists():
        reference = root / "reference.pfm"
        run(render, "reference", "--seed", 9123456, "--frames", 16384, "--output", reference)
    configs = [v + " --history 5" for v in (
        "baseline", "histogram-paired", "conditional", "conditional-paired",
        "conditional --gather-prefixes 1", "conditional-paired --gather-prefixes 1",
    )]
    times = {}
    for width, height, frames in [(128, 128, 512), (1920, 1080, 80)]:
        samples = {c: [] for c in configs}
        for step in range(5):
            for c in configs[step:] + configs[:step]:
                samples[c].append(time_config(c, width, height, frames))
        save(root / f"time-{width}.csv", ["config", *range(1, 6)], [[c, *v] for c, v in samples.items()])
        times[width] = samples
    budget = min(100., 256 * min(map(median, times[128].values())))
    seeds = (39133, 981241)
    rows = [measure(root, c, seeds, reference, times[128][c], budget, False) for c in configs]
    save(root / "validation.csv", list(rows[0]), [list(r.values()) for r in rows])
    data = []
    noise = []
    for r in rows:
        c = r["config"]
        data.append([c, f"{median(times[1920][c]):.3f}", f"{r['ms']:.3f}", r["frames"],
                     *[f"{r[k]:.5g}" for k in ("single", "equal", "final", "rho", "accumulated", "events", "excess")]])
        with (root / ("_".join(c.split()) + f"-{seeds[0]}-noise.csv")).open() as f:
            for n in csv.DictReader(f):
                noise.append([c, n["lag"], *[f"{float(n[k]):.5g}" for k in (
                    "low_rho", "repeat_probability", "independent_probability", "neighbor_excess")]])
    diagnostics = []
    for c in (configs[1], configs[3], configs[5]):
        output = root / ("_".join(c.split()) + "-pairs.pfm")
        run(render, *c.split(), "--frames", 256, "--seed", seeds[0], "--neighbor-stats", "--output", output)
        accepted, broken, hits = read_frame(output).sum(axis=(0, 1))
        diagnostics.append([c, f"{accepted / hits:.4f}", f"{broken / accepted:.5g}"])
    html = """<!doctype html><html lang="zh"><meta charset="utf-8"><title>Conditional 后缀分层配对</title>
<style>body{font:16px/1.65 system-ui;margin:3vw}.scroll{overflow:auto}td,th{padding:.46em;border-bottom:1px solid #ccc;white-space:nowrap;text-align:right}</style>
<h1>Conditional 后缀分层配对</h1><p>组合版按屏幕 8×8 块内的二次命中三角形分组，再按后缀亮度分层。对称边复用反向位移。首跳和最终条件估计沿用 Conditional。gather-prefixes 1 另采一个独立积分前缀。</p>
<p>RTX 4090，静止 Cornell Box，history=5，随机种子 39133、981241 各 256 帧。参考为独立 16384 spp。质量在 128² 上测量，两种分辨率帧时均取交错五轮中位数，排除前 8 帧和读回。</p>"""
    html += table(["配置","1080p ms","128² ms",f"{budget:.1f} ms 帧数","单帧 RMSE","等时 RMSE","256 帧 RMSE","低频 ρ₁","累积低频方差","事件/百万","次帧超额复现 pp"],data)
    html += "<h2>对称性</h2>" + table(["配置","每个有效支持点的有效邻居数","同槽失配比例"], diagnostics)
    html += "<h2>时间相关性</h2><p>低频波长至少 32 像素，去 DC。萤火虫阈值为正亮度残差 0.25。</p>" + table(["配置","间隔/帧","低频 ρ","同像素复现概率","独立种子基线","邻域超额"], noise)
    (root / "report.html").write_text(html + "</html>", encoding="utf8")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
