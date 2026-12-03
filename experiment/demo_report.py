"""生成实际 demo 的时间协方差、尾部事件、收敛曲线和空间误差报告。"""
import csv
import io
from statistics import median

import matplotlib.pyplot as plt
import numpy as np

from demo_comparison import METHODS, ROOT, SEEDS
from report import data_image, preview, read_csv, read_frame, table
from sampling import save
from tune import analysis, run, render

NAMES = {"conditional":"Conditional＋对称分层", "restir":"基线 ReSTIR PT", "pt":"无 ReSTIR（Sobol PT）"}
Y = np.array([.2126,.7152,.0722])


def analysis_csv(name, command, *args):
    output = run(analysis, command, *args)
    (ROOT/f"{name}-{command}.csv").write_text(output, encoding="utf8")
    return list(csv.DictReader(io.StringIO(output)))


def analyze():
    reference = ROOT.parent/"restir-tuned-final/reference.pfm"
    if not reference.exists():
        reference = ROOT/"center-ref.pfm"
        run(render,"reference","--seed",9123456,"--frames",16384,"--output",reference)
    aa = read_frame(ROOT/"aa-ref.pfm")
    timings = read_csv(ROOT/"timings.csv")
    def ms(name,w):
        return median(float(r["ms"]) for r in timings if r["method"]==name and int(r["width"])==w)
    budget=min(100.,256*min(ms(name,128) for name in METHODS))
    results, temporal, spatial, covariances, pictures, curves = [], [], [], [], [], []
    for name in METHODS:
        label=NAMES[name]
        path=ROOT/"aa-ref.pfm" if name=="pt" else reference
        ref=read_frame(path)
        folders=[ROOT/f"{name}-{seed}" for seed in SEEDS]
        lags=analysis_csv(name,"noise",*folders,path,"--threshold",.25)
        cov=analysis_csv(name,"covariance",*folders)[-1]
        covariances.append([label,*[float(cov[k]) for k in ("y_frame_variance","y_lag1_covariance","y_mean_pair_covariance","y_accum_variance")]])
        for lag in lags:
            a,b=map(float,(lag["repeat_probability"],lag["independent_probability"]))
            temporal.append([label,int(lag["lag"]),float(lag["low_rho"]),float(lag["clipped_low_rho"]),100*a,100*b,100*(a-b),100*float(lag["neighbor_excess"])])
        mse=np.zeros(256)
        raw_mse=aa_mse=0.
        error_map=np.zeros(ref.shape[:2])
        totals=np.zeros_like(error_map)
        for j,folder in enumerate(folders):
            total=np.zeros_like(ref)
            for i in range(256):
                frame=read_frame(folder/f"{i:06}.pfm")
                total+=frame
                residual=frame-ref
                raw_mse+=np.square(residual).mean()/512
                error_map+=(residual@Y>.25)/512
                avg=total/(i+1)
                mse[i]+=np.square(avg-ref).mean()/2
                if j==0 and i==255:
                    sample=frame
                    final=avg
            aa_mse+=np.square(avg-aa).mean()/2
            totals+=np.square(avg-ref).mean(axis=2)/2
        tile=totals.reshape(8,16,8,16).mean(axis=(1,3))
        ty,tx=np.unravel_index(tile.argmax(),tile.shape)
        spatial.append([label,int(tx*16),int(ty*16),np.sqrt(tile.max()),tile.max()/tile.sum()*100])
        curve=np.sqrt(mse)
        curves.append((label,name,curve))
        count=min(256,int(budget/ms(name,128)))
        n=lags[0]
        results.append([label,ms(name,1920),ms(name,128),count,np.sqrt(raw_mse),curve[count-1],curve[-1],np.sqrt(aa_mse),
                        float(n["low_accum_variance"]),float(n["event_ppm"]),100*float(n["event_mse_share"])])
        tone=lambda a: np.power(np.clip(a/(1+a),0,1),1/2.2)
        pictures.append([label,preview(tone(sample)),preview(tone(final)),preview(np.minimum(np.sqrt(totals)/.03,1)),preview(np.minimum(error_map/.10,1))])
    heads=["方法","1080p ms","128² ms",f"{budget:.1f} ms 帧数","单帧 RMSE","等时 RMSE","256 帧 RMSE","256 帧对 AA 参考 RMSE","累积低频方差","事件/百万","事件占亮度 MSE %"]
    save(ROOT/"summary.csv",heads,results)
    save(ROOT/"recurrence.csv",["method","lag","rho","clipped_rho","repeat_pct","independent_pct","excess_pp","neighbor_excess_pp"],temporal)
    def tab(headers,rows):
        return table(headers,[[f"{v:.5g}" if isinstance(v,float) else v for v in row] for row in rows])
    fig,ax=plt.subplots(figsize=(7.2,3.2),layout="constrained")
    for _,name,curve in curves:
        ax.loglog(range(1,257),curve,label=name)
    ax.set(xlabel="Accumulated frames",ylabel="Linear RGB RMSE")
    ax.legend()
    ax.grid(alpha=.2)
    fig.savefig(ROOT/"convergence.png",dpi=150)
    plt.close(fig)
    html="""<!doctype html><html lang="zh"><meta charset="utf-8"><title>Cornell Box · 三个 demo 的噪声与收敛</title>
<style>body{font:16px/1.7 system-ui;max-width:1450px;margin:3vw auto;padding:1rem;color:#192e31}.scroll{overflow:auto}td,th{padding:.45em;border-bottom:1px solid #ccc;white-space:nowrap;text-align:right}img{max-width:100%}td img{width:145px;image-rendering:pixelated}</style><h1>Cornell Box · 三个 demo 的噪声与收敛</h1>
<p>RTX 4090。实际窗口算法以 headless 运行。静止相机、相同校准材质、10 次反弹，两个独立种子 39133 和 981241，各 256 帧，线性 HDR。基线使用原 demo 的历史上限 20，Conditional 使用 5。普通 PT 使用 Sobol 和亚像素抖动；两个 ReSTIR demo 使用像素中心。前三项 RMSE 各用采样目标匹配的独立 16384 spp 参考，另列统一抗锯齿参考以显示轮廓误差。参考图也有有限采样误差。</p>
<p>质量为 128²。等时帧数按该分辨率下的公共预算向下取整。1080p 仅测帧时。五轮轮换顺序，128² 每轮 512 帧，1080p 每轮 80 帧，前 8 帧预热，余下计提交与完成时间，排除读回和显示变换。</p>"""
    html+=tab(heads,results)
    html+=f"<h2>当前算法的取舍</h2><p>相对基线，组合版的单帧 RGB RMSE 为 {results[0][4]/results[1][4]:.2f} 倍，滞后 1 帧低频相关从 {temporal[4][2]:.3f} 降至 {temporal[0][2]:.3f}；亮点事件频率为基线的 {results[0][9]/results[1][9]:.1f} 倍。固定时间预算下组合版和普通 PT 的 RMSE 分别为 {results[0][5]:.5f} 和 {results[2][5]:.5f}。运行中移动相机会使组合版重建支持点历史，动态画面没有纳入本次数据。</p>"
    html+="<h2>收敛曲线</h2>"+data_image(io.BytesIO((ROOT/"convergence.png").read_bytes()))
    html+="<h2>局部误差</h2><p>前两列用同一 Reinhard 和伽马显示。后两列越亮表示误差或事件率越高，分别在 RGB RMSE 0.03、事件率 10% 饱和；采用同一显示尺度。</p>"+table(["方法","第 256 张原始帧","256 帧均值","256 帧局部 RMSE","萤火虫发生率"],pictures)
    html+=tab(["方法","最差 16×16 块 x","y（从上）","块 RMSE","占全图累积平方误差 %"],spatial)
    html+="<h2>亮度协方差</h2><p>以两种子同帧之差估计，最后一列是 256 帧均值的方差，包含全频带。</p>"+tab(["方法","单帧方差","相邻帧协方差","所有不同帧对平均协方差","均值方差"],covariances)
    html+="<h2>低频与亮点的时间相关性</h2><p>低频去 DC，波长 ≥32 px。亮点事件为亮度正残差 &gt;0.25，包含高亮边界的采样波动。裁剪 ρ 对超过阈值的正残差截断后测量。超额为同种子后续复现概率减去独立种子基线；邻域项测量相邻位置的超额事件概率。相关量未给出置信区间。</p>"+tab(["方法","滞后","低频 ρ","裁剪 ρ","同像素复现 %","独立基线 %","同像素超额 pp","邻域超额 pp"],temporal)
    (ROOT/"report.html").write_text(html+"</html>",encoding="utf8")
