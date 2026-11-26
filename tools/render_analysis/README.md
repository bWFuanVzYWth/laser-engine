# render_analysis

在 workspace 根目录构建工具与示例。

```powershell
cargo build --release -p render_analysis -p cornell_box
target/release/render_analysis analyze reference.pfm candidate.pfm --tile 32 --tiles-csv tiles.csv
target/release/render_analysis bench target/release/cornell_box.exe > runs.csv
```

## 两张图像的空间误差

输入为尺寸相同、采用相同曝光的线性 RGB PFM。所有差值均为候选图减参考图。全图给出 RGB RMSE 和有符号 RGB 均值。亮度使用线性 BT.709 权重。

对亮度差减去整图均值后做全帧二维 FFT。频率单位为周期/像素，按径向倍频程统计，包含上界。每个频段的功率为其中所有系数模平方之和除以像素数的平方。各频段功率之和等于亮度差的空间方差，加上单列的 DC 功率即为亮度 MSE。`y_low_power` 汇总波长至少 32 像素的非零频率。比较宽条纹或大块亮暗斑时可同时观察该值和各频段分布。同一张误差图的频谱包含稳定偏差和随机噪声，也包含有限 spp 参考图的误差。径向汇总会丢失纹理方向。

局部统计默认使用不重叠的 32×32 像素块，边缘块按实际像素数归一化。P95、P99 和最坏块按每块 RGB RMSE 排序，每块一票。`--tiles-csv` 导出所有块的左上角坐标、像素数、RMSE 和亮度差均值，坐标从左上角开始。可以通过 `--tile` 改变观察尺度。

## Cornell Box 基准

默认测量 1920×1080 和 3840×2160。每个分辨率单独生成 4096 spp、种子 10101 的参考图。使用与默认候选相同的 Cycles Pure（默认每组 64 点）、64 次反弹上限和第 5 次散射起赌的平方根策略。候选按 6 个独立种子和起赌深度 1–8、12 逐项渲染，每项预热后约 500 ms。标准输出为逐次测量 CSV，标准错误给出按种子汇总的 RMSE（先平均 MSE，再开平方）。

```powershell
target/release/render_analysis bench target/release/cornell_box.exe --starts 5 --spp 8
```

`--spp` 改用等采样数比较，此时计时列留空。两个预算模式均在渲染结束后读回 PFM 并分析，读回与分析耗时均在渲染预算之外。

### 积分器消融

```powershell
target/release/render_analysis bench target/release/cornell_box.exe --ablation-suite > pt-ablation.csv
```

`budget` 行在相同渲染预算下逐项替换采样域、深层直接光采样概率或半球采样分布。`no_rr` 行在 128 spp、64 次反弹、关闭轮盘赌的条件下比较两种半球采样。`net` 行测默认采样器在 32、63、64、65 和 128 spp 的误差。各组共用默认积分器的独立参考图。暗部 RMSE 的掩码由参考图的线性 BT.709 亮度区间 [0.01, 0.1) 决定。

单独计数时可运行 `cornell_box --headless --ablation nee-half --count-shadow-rays`。HDR 均值此时表示每像素每样本实际发出的阴影射线数。

`--depth-suite` 比较全程 Cycles Pure 和完成 0–4 次散射后切换至 PCG4D。相机抖动使用 Cycles Pure。`--cycles-suite` 在 1、32、48、64 spp 和等时间预算下比较 Cycles Pure 与 PCG4D。搭配 `--spectrum-csv spectrum.csv` 可导出最终亮度误差的径向频谱。

Cornell Box 默认使用 Cycles Pure，每满 64 个样本后更新扰乱种子继续累积。使用 `--cycles-spp` 可显式指定每组长度，使用 `--sampler pcg4d` 可选择白噪声基线。
