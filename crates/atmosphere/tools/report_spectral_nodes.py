"""将冻结教师重拟合结果输出为可离线打开的HTML；不重新挑选候选。"""
import argparse
import html
import io
import json
from pathlib import Path
import matplotlib
matplotlib.use('Agg')
import matplotlib.pyplot as plt


def main():
    """固定选定节点，展示独立盲测及旧基线，保留目标与适用范围。"""
    p = argparse.ArgumentParser(__doc__)
    p.add_argument('report', type=Path)
    a = p.parse_args()
    data = json.loads(a.report.read_text(encoding='utf-8'))
    rows = [(k, v) for k, v in data['baselines'].items()]+[('refitted8', data['selected'])]
    fig, ax = plt.subplots(figsize=(10, 3.6), constrained_layout=True)
    for y, (name, row) in enumerate(rows):
        points = row['nodes_nm']
        color = '#007f86' if name == 'refitted8' else '#737c8c'
        ax.plot(points, [y]*len(points), 'o-', color=color, linewidth=1)
        for wavelength in points:
            ax.annotate(f'{wavelength:g}', (wavelength, y), xytext=(0, 8), textcoords='offset points',
                        ha='center', fontsize=8, rotation=35)
    ax.set_yticks(range(len(rows)), [r[0] for r in rows])
    ax.set_xlim(375, 785)
    ax.set_ylim(-.45, 3.65)
    ax.set_xlabel('wavelength (nm)')
    ax.grid(axis='x', alpha=.2)
    svg = io.StringIO()
    fig.savefig(svg, format='svg')
    fig.savefig(a.report.parent/'nodes.png', dpi=140)
    plt.close(fig)
    table = ''
    for name, row in rows:
        b = row['blind']
        table += f'<tr><th>{html.escape(name)}</th><td>{b["rgb_percent"]["p95"]:.3f}%</td><td>{b["rgb_percent"]["p99"]:.3f}%</td><td>{b["spectral_percent"]["p95"]:.3f}%</td></tr>'
    nodes = ' / '.join(f'{v:g}' for v in data['selected']['nodes_nm'])
    page = f'''<!doctype html><html lang="zh-CN"><meta charset="utf-8"><title>大气八波段重拟合</title>
<style>body{{max-width:1100px;margin:40px auto;padding:0 24px;font:16px/1.7 Segoe UI,Microsoft YaHei,sans-serif;color:#1e293b;background:#f8fafc}}h1{{font-size:28px}}table{{border-collapse:collapse;width:100%;background:white}}th,td{{padding:10px 16px;border-bottom:1px solid #dce3eb;text-align:left}}svg{{width:100%;height:auto}}code{{background:#e3eef0;padding:4px}}.card{{background:white;padding:24px;border-radius:12px;margin:20px 0}}small{{color:#526078}}</style>
<h1>当前 D65 连续光谱重建：八节点重拟合</h1><p><code>{nodes} nm</code></p>
<div class="card">{svg.getvalue()}</div>
<div class="card"><h2>新姿态独立盲测</h2><table><tr><th>方案</th><th>RGB 相对误差 P95</th><th>RGB 相对误差 P99</th><th>加权光谱相对误差 P95</th></tr>{table}</table>
<p>三组新随机种子分别生成 3584 个训练、1792 个选择、3584 个盲测查询。排除参考 RGB 范数 ≤ 1e-8 的真空/极暗查询，盲测有效 {data['selected']['blind']['samples']} 点。太阳/海拔姿态互斥；七区域等权。</p></div>
<div class="card"><h2>目标与方法</h2><p>区域均衡的相对线性 BT.709 平方误差，加 0.25 倍 CIE 响应加权相对光谱平方误差。所有输入都先消去原太阳谱，再乘完整 D65；重建与运行时相同，采用传输系数 log-log 插值/外推。</p>
<p>GPU 评估代价；可加光谱目标动态规划提供种子，再对复合目标进行多起点离散坐标搜索。只有动态规划的可加子目标有给定网格上的全局最优保证，最终复合目标不声称全局最优。CPU f64 对照检查 GPU 目标。</p>
<p>GPU：{html.escape(data['gpu_device'])}；最终训练目标 GPU/CPU：{data['gpu_train']:.10g} / {data['cpu_train']:.10g}。</p></div>
<div class="card"><h2>范围</h2><p>数据来自完整 41 波段旧教师 LUT，含全部已收敛多重散射和地面边界，不含太阳盘。这里只测重建误差，既不是新八波段实时求解器的总误差，也不是物理真值、采样彩噪或耗时测量。参考网格为 380–780 nm、10 nm 步长，不声称带内或网格外精度。</p>
<p>历史文档 0.155% 的目标是直接散射与地面边界的拟合 RGB 求积，不能与本表混用。完整节点、区域指标、SHA-256 和拟合轨迹见 <a href="report.json">report.json</a>。</p></div></html>'''
    (a.report.parent/'report.html').write_text(page, encoding='utf-8')


if __name__ == '__main__':
    main()
