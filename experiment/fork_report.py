from fork_bench import ROOT, SEEDS, SIZES, run, ANALYSIS, rows, dump, image, mse
import numpy as np
from report import table


def main():
    selected=int((ROOT/"selected.txt").read_text())
    static=[];motion=[];details=[]
    for w,h in SIZES:
        print(h,flush=True)
        for p in (0,selected):
            name="冻结版" if not p else f"分裂 {p} 路"
            folders=[ROOT/f"{h}-{p}-{s}-frames" for s in SEEDS]
            refpath=ROOT/f"ref-{h}-0.pfm"
            ref=image(refpath)
            for cmd in ("noise","covariance"):
                file=ROOT/f"{h}-{p}-{cmd}.csv"
                if not file.exists():
                    args=[refpath,"--threshold",.25] if cmd=="noise" else []
                    file.write_text(run(ANALYSIS,cmd,*folders,*args),encoding="utf8")
            raw=rows(f"{h}-{p}-noise.csv")
            cov=rows(f"{h}-{p}-covariance.csv")[-1]
            sq=final=bias=worst=0.
            cold=0.
            for folder in folders:
                total=np.zeros_like(ref)
                for i in range(64):
                    sample=image(folder/f"{i:06}.pfm")
                    observed=mse(sample,ref)
                    sq+=observed/128
                    if i==0:cold+=observed/2
                    total+=sample/64
                final+=mse(total,ref)/2
                delta=total-ref
                bias+=np.mean(delta@[.2126,.7152,.0722])/2
                blocks=np.add.reduceat(np.add.reduceat(np.square(delta).mean(axis=2),np.arange(0,h,32),axis=0),np.arange(0,w,32),axis=1)
                counts=np.minimum(32,h-np.arange(0,h,32))[:,None]*np.minimum(32,w-np.arange(0,w,32))
                worst=max(worst,np.sqrt((blocks/counts).max()))
            n=raw[0]
            t=next(v for v in rows("sweep.csv") if int(v["height"])==h and int(v["paths"])==p)
            static.append(dict(h=h,method=name,ms=float(t["ms"]),single=np.sqrt(sq),cold=np.sqrt(cold),rmse64=np.sqrt(final),bias=bias,worst32=worst,events=float(n["event_ppm"]),tail=float(n["event_mse_share"])*100,lowvar=float(n["low_accum_variance"]),cov1=float(cov["y_lag1_covariance"]),pairCov=float(cov["y_mean_pair_covariance"]),var64=float(cov["y_accum_variance"])))
            for n in raw:
                details.append(dict(h=h,method=name,lag=int(n["lag"]),rho=float(n["low_rho"]),clip=float(n["clipped_low_rho"]),cov=float(n["low_rho"])*float(n["low_variance"]),repeat=float(n["repeat_probability"])*100,independent=float(n["independent_probability"])*100,excess=100*(float(n["repeat_probability"])-float(n["independent_probability"])),neighbor=100*float(n["neighbor_excess"])))
            ref=image(ROOT/f"ref-{h}-2.pfm")
            for budget in [200,300,400,500]:
                errors=[];elapsed=[];counts=[]
                for seed in SEEDS:
                    folder=ROOT/f"{h}-{p}-{seed}-motion"
                    point=next(r for r in rows(folder.relative_to(ROOT)/"budgets.csv") if int(r["budget_ms"])==budget)
                    assert float(point["pose_fraction"])==1 and float(point["completed_ms"])<=budget
                    elapsed.append(float(point["completed_ms"]));counts.append(int(point["accumulated"]))
                    errors.append(mse(image(folder/f"{budget}.pfm"),ref))
                motion.append(dict(h=h,method=name,budget=budget,ms=np.mean(elapsed),history=np.mean(counts),rmse=np.sqrt(np.mean(errors))))
    dump("static.csv",static);dump("motion.csv",motion);dump("tails.csv",details)
    def grid(labels,data):
        return table(labels,[[f"{v:.5g}" if isinstance(v,float) else v for v in r.values()] for r in data])
    html="""<!doctype html><html lang="zh"><meta charset="utf-8"><title>Conditional 分叉 · 1080p 与 4K</title>
<style>body{font:16px/1.65 system-ui;margin:3vw;color:#17342d}.scroll{overflow:auto}td,th{padding:.45em;white-space:nowrap;text-align:right;border-bottom:1px solid #ccc}</style>
<h1>Conditional 分叉 · 原生 1080p 与 4K</h1>
<p>冻结版为 conditional-paired-frozen-v1。新版本在同一主命中上追踪多条 Sobol 后缀，以 MIS 合并面积灯与 BSDF 采样、逐深度直接求和。两版均为像素中心针孔，无降噪、无亮度截断。8192 spp 参考图由独立的 Cornell 路径追踪器在每个原生分辨率、每个评估姿态分别生成，光程上限对齐。参考本身有统计误差。验证种子 39133、981241。静止基准从冷启动开始，每个种子取连续 64 帧。</p>
<h2>静止画面和负面指标</h2>"""
    html+=grid(["高度","版本","ms/帧","单帧 RMSE","冷启动 RMSE","64 帧 RMSE","亮度偏差","最差 32² 块 RMSE","事件/百万","事件占亮度 MSE %","累积低频方差","全频 Cov₁","平均帧对 Cov","全频累积方差"],static)
    html+="<h2>等时运动与恢复</h2><p>相机在前 100 ms 平移并转向，此后静止。计时阶段逐帧等 GPU 完成，以实际完成时刻选预算内最后一帧；重放相同姿态和种子读回。有效历史列是停止后进入均值的帧数。连续运动中 demo 会重置显示均值。本指标量化相机停下后的恢复，场景几何、材质和灯静止。</p>"+grid(["高度","版本","预算 ms","实际完成 ms（两种子均值）","有效历史","RGB RMSE"],motion)
    html+="<h2>低频残差与萤火虫传播</h2><p>BT.709 亮度；低频排除 DC、保留波长 ≥32 原生像素。亮点定义为正残差超过 0.25。裁剪 ρ 仅在分析时限制亮点幅度；邻域为八邻域。概率列为百分数，超额列为百分点。</p>"+grid(["高度","版本","间隔","低频 ρ","裁剪 ρ","低频 Cov","同像素复现 %","独立基线 %","超额 pp","邻域超额 pp"],details)
    html+="<h2>配置选择</h2><p>RTX 4090，释放构建。独立调参种子 10101，交错三轮各 72 帧，去掉前 8 帧。选择两档分辨率耗时均低于冻结版的最大已测后缀数。着色器保留理论出处；本场景只测试漫反射、矩形灯与固定中心采样。</p>"+grid(["高度","后缀数（0=冻结）","中位 ms","轮次1","轮次2","轮次3","冷启动 RMSE","64 帧 RMSE"],rows("sweep.csv"))
    moving=rows("moving.csv")
    trajectory=[]
    for _,h in SIZES:
        for p in (0,selected):
            label="冻结版" if not p else f"分裂 {p} 路"
            for budget in (200,300,400,500):
                group=[r for r in moving if int(r["h"])==h and int(r["paths"])==p and int(r["budget_ms"])==budget]
                assert len(group)==len(SEEDS)
                trajectory.append(dict(h=h,label=label,budget=budget,completed=np.mean([float(r["completed_ms"]) for r in group]),rmse=np.sqrt(np.mean([float(r["rmse"])**2 for r in group]))))
    html+="<h2>相机持续运动 500 ms</h2><p>每帧平移并转向，有效历史为 1。每个预算使用最后一个已完成帧的实测相机姿态，各自生成独立的 1024 spp 像素中心参考。较慢版本在同一预算内的最后姿态可能稍早。仅测试相机运动，没有动画几何或光源。</p>"+grid(["高度","版本","预算 ms","完成 ms","RGB RMSE"],trajectory)
    dump("continuous-summary.csv",trajectory)
    html+="<h2>抗锯齿与普通路径追踪对照</h2><p>以独立 8192 spp 像素面积积分重新评估两个版本的 64 帧图像；固定像素中心会在轮廓处留下采样误差。Sobol PT 行使用匹配的中心参考，8 spp 与 512 spp 对应分叉版每像素 1 帧与 64 帧的路径数。该表比较路径数，帧时另见上表。</p>"+grid(["高度","版本","参考积分域","样本数/帧数","RGB RMSE"],rows("controls.csv"))
    html+="<p>分叉不分配路径 reservoir 工作区，冻结版按 448 字节/补齐像素分配，1080p 与 4K 约 0.87 和 3.46 GiB。两者均包含公共显示图像。两种子估计无法证明长期无偏，罕见事件的复现率受事件数限制。原始数据见 <a href='static.csv'>静态</a>、<a href='motion.csv'>停下后恢复</a>、<a href='moving.csv'>持续运动</a>、<a href='tails.csv'>噪声</a>。</p>"
    (ROOT/"report.html").write_text(html+"</html>",encoding="utf8")


if __name__=="__main__":
    main()
