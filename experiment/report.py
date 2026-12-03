"""生成 Cornell Box 变体的自包含 HTML 报告。输入为实验可执行文件的原始 PFM 和分析 CSV。"""
import argparse
import base64
import csv
import io
from pathlib import Path
from statistics import median

import matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plt
import numpy as np
from PIL import Image

VARIANTS = ["baseline", "mcmc", "conditional", "compatibility", "rgb"]
NAMES = ["ReSTIR PT", "MCMC", "Conditional", "Compatibility", "RGB"]
SEEDS = [10101, 707070]


def read_frame(path):
    with path.open("rb") as file:
        if file.readline().strip() != b"PF":
            raise ValueError(f"Invalid RGB PFM: {path}")
        w, h = map(int, file.readline().split())
        if file.readline().strip() != b"-1.0":
            raise ValueError(f"Expected capture format: {path}")
        return np.fromfile(file, "<f4").reshape(h, w, 3)[::-1].astype(np.float64)


def data_image(data):
    return '<img src="data:image/png;base64,' + base64.b64encode(data.getvalue()).decode() + '">'


def preview(array):
    data = io.BytesIO()
    Image.fromarray(np.uint8(255 * np.clip(array, 0, 1))).save(data, "PNG")
    return data_image(data)


def read_csv(path):
    with path.open(encoding="utf-8-sig") as file:
        return list(csv.DictReader(file))


def error_curves(root, variant, reference):
    errors = np.zeros(256)
    single = 0
    for seed in SEEDS:
        total = np.zeros_like(reference)
        folder = root / f"{variant}-{seed}"
        for i in range(256):
            frame = read_frame(folder / f"{i:06}.pfm")
            total += frame
            errors[i] += np.mean((total / (i + 1) - reference) ** 2) / len(SEEDS)
            single += np.mean((frame - reference) ** 2) / (256 * len(SEEDS))
        if seed == SEEDS[0]:
            example = total / 256
    return np.sqrt(errors), single ** 0.5, example


def table(headers, rows):
    head = "".join(f"<th>{v}</th>" for v in headers)
    body = "".join("<tr>" + "".join(f"<td>{v}</td>" for v in row) + "</tr>" for row in rows)
    return f"<div class='scroll'><table><thead><tr>{head}</tr></thead><tbody>{body}</tbody></table></div>"


def generate(root):
    reference = read_frame(root / "reference.pfm")
    timings = {}
    for v in VARIANTS:
        lines = (root / f"{v}-time.txt").read_text().splitlines()
        timings[v] = [float(s.split()[1]) for s in lines if s.startswith("steady_ms ")]
        if len(timings[v]) != 5:
            raise ValueError("Expected five timing runs")
    budget = min(map(median, timings.values())) * 256
    quality, tails, images, bands = [], [], [], []
    recurrence = []
    figure, axes = plt.subplots(1, 2, figsize=(9, 3.3), layout="constrained")
    for v, name in zip(VARIANTS, NAMES):
        times = timings[v]
        ms = median(times)
        n = min(256, int(budget / ms))
        errors, single, example = error_curves(root, v, reference)
        covariance = read_csv(root / f"{v}-cov.csv")
        noise = read_csv(root / f"{v}-noise.csv")
        for row in noise:
            same, independent = row["repeat_probability"], row["independent_probability"]
            excess = 100 * (float(same) - float(independent)) if same and independent else None
            neighbor = row["neighbor_excess"]
            recurrence.append([name, row["lag"], row["eligible_events"],
                               f"{excess:+.3f}" if excess is not None else "—",
                               f"{100 * float(neighbor):+.3f}" if neighbor else "—"])
        first = {k: float(value) for k, value in noise[0].items() if value}
        if v == "baseline":
            baseline = errors[-1]
        quality.append([name, f"{ms:.3f}", f"{min(times):.3f}–{max(times):.3f}", f"{single:.5f}",
                        f"{errors[-1]:.5f}", f"{100*(errors[-1]/baseline-1):+.1f}%", n, f"{errors[n-1]:.5f}"])
        bands.append([name, f"{float(covariance[-1]['y_accum_variance']):.3g}",
                      f"{first['low_accum_variance']:.3g}"] +
                     [f"{float(row['low_rho']):.3f}" for row in noise] +
                     [f"{first['clipped_low_rho']:.3f}"])
        tails.append([name, int(first['event_count']), f"{first['event_ppm']:.1f}",
                      f"{first['event_mse_share']:.1%}", f"{first['repeat_probability']:.1%}",
                      f"{first['independent_probability']:.2%}", f"{first['neighbor_excess']:+.2%}"])
        delta = np.sqrt(np.mean((example-reference)**2, axis=2))
        images.append(f"<figure>{preview(plt.get_cmap('magma')(np.minimum(delta/.03,1))[:,:,:3])}<figcaption>{name}</figcaption></figure>")
        axes[0].loglog(np.arange(1,257), errors, label=name)
        axes[1].semilogx([int(row["lag"]) for row in noise], [float(row["low_rho"]) for row in noise], marker='o')
    axes[0].set(xlabel="Accumulated frames", ylabel="Linear RGB RMSE")
    axes[1].set(xlabel="Lag (frames)", ylabel="Low-frequency correlation")
    axes[0].legend(fontsize=8)
    for ax in axes:
        ax.grid(alpha=.2)
    data = io.BytesIO()
    figure.savefig(data, format="png", dpi=150)
    plt.close(figure)
    header = """<!doctype html><html lang="zh-CN"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>Cornell Box · ReSTIR PT 实验</title><style>
    *{box-sizing:border-box}body{font:16px/1.65 'Source Sans 3','Microsoft YaHei',sans-serif;color:#172b38;background:#fafaf7;margin:0 auto;padding:3vw;max-width:1200px}h1{font-size:clamp(28px,5vw,52px);line-height:1.12}h2{margin:2em 0 .4em}p{max-width:85ch}table{border-collapse:collapse;width:100%;font-variant-numeric:tabular-nums}td,th{text-align:right;padding:.65em;border-bottom:1px solid #c7d0cc;white-space:nowrap}td:first-child,th:first-child{text-align:left}th{color:#25604e}.scroll{overflow:auto}img{max-width:100%}.gallery{display:flex;gap:1em;flex-wrap:wrap}figure{margin:0}figure img{width:140px;image-rendering:pixelated}figcaption{font-size:.85em}a{color:#076451}</style>
    <h1>Cornell Box 的帧间噪声与累积误差</h1>
    <p>RTX 4090 · 128 × 128 · 固定针孔相机 · Lambert 材质与均匀矩形灯 · 两个种子各连续 256 帧。</p>"""
    parts = [header, "<h2>耗时与参考图误差</h2>",
             table(["变体","ms/帧","五次范围","单帧 RMSE","256 帧 RMSE","相对基线","等时帧数","等时 RMSE"],quality),
             f"<p>参考图来自独立种子 9123456 的 16384 帧初采均值，与实验使用相同像素中心、场景与路径深度。RGB RMSE 对通道、像素和两个种子的平方误差求均值后开方。单帧列另对所有帧取均值。每轮测 512 帧，前 8 帧预热，共五轮轮换顺序，取稳态中位数。计时含 CPU 提交与末尾 GPU 等待，关闭读回和写盘。等时列用约 {budget:.1f} ms 除以中位帧时，取完整帧，再对已采集的相应前缀实算误差。</p>",
             data_image(data), "<h2>低频亮度噪声</h2>",
             table(["变体","256 帧方差","其中低频","ρ(1)","ρ(4)","ρ(16)","ρ(32)","截断后 ρ(1)"],bands),
             "<p>对两次运行同帧的逐像素亮度差除以 √2，保留波长至少 32 像素的非直流 FFT 系数。ρ 为滞后交叉功率除以平均单帧低频功率。截断列先将各运行的正残差裁至 0.25，再计算各自差分后的相关性。</p>",
             "<h2>萤火虫候选的复现与扩散</h2>",
             table(["变体","事件数","每百万像素帧","亮度误差能量占比","次帧同位置","独立运行基线","八邻域超额"],tails),
             "<p>两次运行中高于参考亮度 0.25 的像素帧记为一次事件。每个起点事件在下一帧同位置和八邻域寻找超阈值事件；八邻域超额为同运行减独立运行的概率差，边界按实际邻居数加权。阈值随线性曝光变化，统计包含普通亮度尖峰，不能由此判定路径来源。</p>",
             "<h3>出现亮点后，隔几帧还会亮？</h3><p>两列超额复现率均以百分点计。给定起始帧已经超阈值，将本次运行与另一种子在相同目标位置和帧的超阈值概率相减。间隔只约束两个端点，中间允许熄灭。八邻域列按单个相邻像素统计。</p>",
             table(["变体","间隔（帧）","有效起点事件","同像素超额（百分点）","八邻域超额（百分点）"], recurrence),
             "<h2>256 帧累积图的逐像素 RGB 误差</h2><p>种子 10101。五图共用色标，黑色对应 0，亮黄色对应像素 RGB RMSE ≥ 0.03。</p><div class='gallery'>",*images,"</div>",
             "<h2>实验实现与论文的对应关系</h2><ul>",
             '<li>MCMC 在时间合并后对一步 NEE 路径的灯面端点做一次均匀面积 MH 提议，接受率使用亮度目标乘几何项，接受后修正贡献权重。实验覆盖直接光子集；论文中的多维路径变异适用范围更广。<a href="https://doi.org/10.1145/3629166">Sawhney 等</a></li>',
             '<li>Conditional 每帧独立抽取 Lambert 首跳，在二次顶点上重采样后缀，直接光另取一个独立灯面样本。此实现保留 point reservoir 和二次顶点的时空复用，固定场景下观测到较低低频持续性，但更多单帧高亮事件。<a href="https://research.nvidia.com/labs/rtr/publication/kettunen2023conditional/">Kettunen 等</a></li>',
             '<li>Compatibility 在半径 30 像素的盘内最多提议 32 个邻居，采用位置指数权重与法线点积八次幂，用 A-ES 选三个邻居并提前停止。新实现采用预计算 R² 圆盘，定向边单独计算逆位移。<a href="https://research.nvidia.com/labs/rtr/publication/junkins2026compatibility/">Junkins 等</a></li>',
             '<li>RGB 用三个通道目标函数、三套 reservoir、同一初采种子，分别对通道做 MIS、重采样和累积。通道共用主可见性和初采追踪，计时包括全部通道。<a href="https://webpages.tuni.fi/vga/publications/RGB_ReSTIR.html">RGB ReSTIR</a></li></ul>',
             "<p>基线与变体均来自同一实验 crate。两个质量种子为 10101、707070。统计包含冷启动，参考图仍有有限采样误差。所有结论均针对本次场景、分辨率与阈值。</p></html>"]
    (root / "report.html").write_text("\n".join(parts),encoding="utf-8")
    for row in quality:
        print(*row)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("root", type=Path, default=Path("target/experiment/restir"), nargs="?")
    generate(parser.parse_args().root)
