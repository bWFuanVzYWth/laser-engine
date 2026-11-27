# render_analysis

在 workspace 根目录构建工具与示例。

```powershell
cargo build --release -p render_analysis -p cornell_box -p cornell_box_spectral
target/release/render_analysis analyze reference.exr candidate.exr --tile 32 --tiles-csv tiles.csv
target/release/render_analysis bench target/release/cornell_box.exe > runs.csv
```

## 两张图像的空间误差

输入为尺寸相同、采用相同曝光的线性 RGB 图像。示例通过 `--output frame.exr` 导出 OpenEXR，保留三个通道的 32 位浮点线性值，包括负值和高亮。分析工具也可读取原有的 PFM，两种格式可混合比较。所有差值均为候选图减参考图。全图给出 RGB RMSE 和有符号 RGB 均值。亮度使用线性 BT.709 权重。

对亮度差减去整图均值后做全帧二维 FFT。频率单位为周期/像素，按径向倍频程统计，包含上界。每个频段的功率为其中所有系数模平方之和除以像素数的平方。各频段功率之和等于亮度差的空间方差，加上单列的 DC 功率即为亮度 MSE。`y_low_power` 汇总波长至少 32 像素的非零频率。比较宽条纹或大块亮暗斑时可同时观察该值和各频段分布。同一张误差图的频谱包含稳定偏差和随机噪声，也包含有限 spp 参考图的误差。径向汇总会丢失纹理方向。

局部统计默认使用不重叠的 32×32 像素块，边缘块按实际像素数归一化。P95、P99 和最坏块按每块 RGB RMSE 排序，每块一票。`--tiles-csv` 导出所有块的左上角坐标、像素数、RMSE 和亮度差均值，坐标从左上角开始。可以通过 `--tile` 改变观察尺度。

## Cornell Box 基准

两个示例都用 Cycles Pure，每 64 个样本更新一次扰乱种子。路径积分使用余弦加权的 Lambert 采样和双侧 MIS，从第 5 次散射开始轮盘赌。光谱示例在 400–700 nm 内均匀分四层，每条路径共享一个层内偏移 `u`，第 `k` 层的分位点为 `(k + u) / 4`。

基准默认测量 1920×1080 和 3840×2160，每个分辨率用同一渲染器生成 4096 spp、种子 10101 的参考图。默认按六个独立种子各测 500 ms；`--spp` 可改用固定采样数。标准输出为逐次测量 CSV，普通基准还在标准错误输出跨种子汇总的 RGB RMSE。

```powershell
target/release/render_analysis bench target/release/cornell_box.exe --spp 64
target/release/render_analysis bench target/release/cornell_box_spectral.exe --spectral-suite --spectrum-csv spectrum.csv
```

`--spectral-suite` 对每个种子各测一次时间预算和固定 64 spp，另外报告暗部 RMSE 和色差。暗部由参考图的线性 BT.709 亮度区间 [0.01, 0.1) 定义。`ry_*` 和 `by_*` 分别统计线性 R−Y 和 B−Y 的误差，低频功率排除直流。两种基准都可用 `--spectrum-csv` 导出亮度误差的径向频谱。

时间预算包含 CPU 提交和等待 GPU 完成的时间，读回线性 HDR、写入临时 EXR 和误差分析都在预算之外。窗口在呈现前执行显示转换，离屏显示截图（`--output frame.png`）在导出时转换一次。
