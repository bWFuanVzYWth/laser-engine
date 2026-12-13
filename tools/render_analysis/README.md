# render_analysis

在 workspace 根目录构建工具与示例。

```powershell
cargo build --release -p render_analysis -p cornell_box -p cornell_box_spectral
target/release/render_analysis analyze reference.exr candidate.exr --tile 32 --tiles-csv tiles.csv
target/release/render_analysis bench target/release/cornell_box.exe > runs.csv
```

## Rust 集成

依赖 workspace 内的 `tools/render_analysis` 后，可直接传入 `render_analysis::Image`。空间误差使用 `analysis::Analyzer::compare`，连续帧使用 `covariance::analyze`。低频与正残差统计使用 `noise::analyze(&reference, frames, &options)`，其中 frames 为已知长度、逐帧返回 `Result<(Image, Image)>` 的迭代器。图像所有权随每次迭代交给库，返回结构体独立持有结果。输入或读回出错时返回 Err。磁盘序列可由 `covariance::paired_frames` 提供。

```powershell
target/release/render_analysis noise run_a run_b reference.exr --threshold 0.25 --wavelength 32 --lags 1,4,16,32
```

阈值以线性 BT.709 正亮度残差计量。低频排除 DC，按给定波长截取 FFT 径向频段，报告累积方差及各时间间隔的归一化交叉功率。截断对照先裁剪每次运行的正残差，再做频域统计。事件率以每百万像素帧计，复现率以符合时间间隔的起点事件数归一。对侧独立运行提供位置基线，八邻域超额按有效邻居计数。无事件或无频段能量时相应比例返回 None，CSV 留空。参考图须与测试图匹配曝光、像素滤波和几何。

## 通用图像与序列输入

`analyze` 与 `covariance` 可用于任意来源的 EXR 和 PNG。PNG 按 sRGB 转线性，忽略 alpha 和嵌入的色彩配置。渲染辐射量分析使用显示变换前的 EXR。

`render_analysis covariance run_a run_b` 从两个目录读取同一渲染配置、不同随机种子的重复实验。文件名主体使用连续整数，起点任意，按数值对齐。每行 CSV 对应从首帧至第 n 帧的前缀。两个实验应使用相同时间线、曝光和像素配准。

令 d_t 为同一像素在两次运行中第 t 帧的 BT.709 亮度差。两次运行独立同分布时，d_s d_t / 2 的期望等于该像素第 s、t 帧间的噪声协方差。工具先在同一像素计算乘积，再对全图取平均。CSV 依次给出帧数、平均单帧方差 V、相邻帧平均协方差、所有不同帧对的平均协方差 C，以及前 n 帧算术平均的方差 A。A 由每个像素的平均差平方除以 2 直接计算，满足 A = V/n + (n−1)C/n。单帧行的协方差留空。

### Cornell Box 连续 256 帧实测

以下复现命令适用于归档前的引擎提交 `a51c834`，在该版本的仓库根目录运行。每个采集目录须为新目录。两个渲染器从冷启动开始，ReSTIR 保留 reservoir 历史，常规路径追踪器保留完整的采样索引。

```powershell
cargo build --release -p cornell_box -p cornell_box_restir -p render_analysis
foreach ($name in 'cornell_box_restir', 'cornell_box') {
    foreach ($seed in 10101, 707070) {
        & "target/release/$name.exe" --headless --width 128 --height 128 --bounces 10 --frames 256 --seed $seed --frames-dir "target/$name-256-$seed"
        if ($LASTEXITCODE) { throw "capture failed" }
    }
    target/release/render_analysis.exe covariance "target/$name-256-10101" "target/$name-256-707070" > "target/$name-covariance.csv"
}
```

| RTX 4090，128×128，静止相机 | 平均单帧方差 | 相邻帧协方差 | 所有不同帧对平均协方差 | 256 帧均值方差 |
| --- | ---: | ---: | ---: | ---: |
| cornell_box_restir | 3.89072e−4 | 3.32322e−4 | 2.33302e−5 | 2.47589e−5 |
| cornell_box | 8.18534e−2 | −1.82610e−2 | −3.07013e−4 | 1.39258e−5 |

两次重复实验给出方差的点估计。ReSTIR 使用像素中心主射线，常规示例使用亚像素抖动，两者的边缘采样会影响全图统计。指标只测跨种子的随机误差，固定偏差需要参考图衡量。

## 两张图像的空间误差

### Oklab 彩色噪声

```powershell
target/release/render_analysis oklab reference.exr candidate.exr --exposure 2.0
target/release/render_analysis oklab-noise reference.exr seed101.exr seed313.exr seed577.exr seed853.exr --exposure 2.0
```

输入须为线性 BT.709/D65；PNG 会先解码 sRGB。同一组图像共用固定正曝光，不执行色调映射或负值裁剪，Oklab 使用有符号立方根。`ok_ab_rmse = sqrt(mean(Δa²+Δb²))` 同时包含噪声与偏差，另给出 L RMSE、a/b 均值偏差及逐像素色度误差 P95/P99。RGB RMSE 保持原始未曝光的线性单位。Oklab 输出不乘 100，比较报告可统一乘 100 展示。

`oklab-noise` 接收至少两张同场景、同 spp、不同独立种子的图像，逐像素计算 K−1 样本方差，再输出 `sqrt(mean(Var(a)+Var(b)))`；共同的纹理与固定色偏不计为随机彩噪。参考图只用于验证尺寸和选取暗部。`--dark-min`、`--dark-max` 默认 0.001、0.1，暗部由参考图曝光后的 BT.709 亮度半开区间确定；没有暗部像素时相应 CSV 字段留空。参考残余噪声、曝光和白点必须随实验记录。

输入为尺寸相同、采用相同曝光的线性 RGB 图像。示例通过 `--output frame.exr` 导出 OpenEXR，保留三个通道的 32 位浮点线性值，包括负值和高亮。所有差值均为候选图减参考图。全图给出 RGB RMSE 和有符号 RGB 均值。亮度使用线性 BT.709 权重。

对亮度差减去整图均值后做全帧二维 FFT。频率单位为周期/像素，按径向倍频程统计，包含上界。每个频段的功率为其中所有系数模平方之和除以像素数的平方。各频段功率之和等于亮度差的空间方差，加上单列的 DC 功率即为亮度 MSE。`y_low_power` 汇总波长至少 32 像素的非零频率。比较宽条纹或大块亮暗斑时可同时观察该值和各频段分布。同一张误差图的频谱包含稳定偏差和随机噪声，也包含有限 spp 参考图的误差。径向汇总会丢失纹理方向。

局部统计默认使用不重叠的 32×32 像素块，边缘块按实际像素数归一化。P95、P99 和最坏块按每块 RGB RMSE 排序，每块一票。`--tiles-csv` 导出所有块的左上角坐标、像素数、RMSE 和亮度差均值，坐标从左上角开始。可以通过 `--tile` 改变观察尺度。

## Cornell Box 基准

两个示例都用 Cycles Pure，每 64 个样本更新一次扰乱种子。路径积分使用余弦加权的 Lambert 采样和双侧 MIS，从第 5 次散射开始轮盘赌。光谱示例在 400–700 nm 内均匀选取主波长，第 `k` 个通道的分位点为 `frac(u + k / 4)`，其中 `k = 0` 对应主波长。

基准默认测量 1920×1080 和 3840×2160，每个分辨率用同一渲染器生成 4096 spp、种子 10101 的参考图。默认按六个独立种子各测 500 ms；`--spp` 可改用固定采样数。标准输出为逐次测量 CSV，普通基准还在标准错误输出跨种子汇总的 RGB RMSE。

```powershell
target/release/render_analysis bench target/release/cornell_box.exe --spp 64
target/release/render_analysis bench target/release/cornell_box_spectral.exe --spectral-suite --spectrum-csv spectrum.csv
```

`--spectral-suite` 对每个种子各测一次时间预算和固定 64 spp，另外报告暗部 RMSE 和色差。暗部由参考图的线性 BT.709 亮度区间 [0.01, 0.1) 定义。`ry_*` 和 `by_*` 分别统计线性 R−Y 和 B−Y 的误差，低频功率排除直流。两种基准都可用 `--spectrum-csv` 导出亮度误差的径向频谱。

时间预算包含 CPU 提交和等待 GPU 完成的时间，读回线性 HDR、写入临时 EXR 和误差分析都在预算之外。窗口在呈现前执行显示转换，离屏显示截图（`--output frame.png`）在导出时转换一次。

## Cornell Box 的 RGB 与光谱传输消融

RGB 示例默认使用 `--rgb-parameters calibrated`。以光谱示例的 400–700 nm 灯谱 E、材质反射率 R 和 CIE 1931 2° 配色函数计算线性 BT.709。令 P 表示与配色函数积分、除以 106.856895、再将 XYZ 转换到 RGB 的投影。灯为 P(E)，材质为逐通道 P(E·R)/P(E)。这使当前灯的一次漫反射在期望上与光谱解一致。多次反射会改变入射光谱，固定的三个反射系数只能近似后续的积分。

从仓库根目录复现实验。指标使用显示转换前的浮点图像。

```powershell
cargo build --release -p cornell_box -p cornell_box_spectral -p render_analysis
$out = 'target/cornell-ablation'
New-Item -ItemType Directory -Force $out | Out-Null
foreach ($depth in 1,16) {
    $renderArgs = @('--headless','--width',256,'--height',256,'--frames',2048,'--seed',101,'--bounces',$depth)
    $ref = "$out/$depth-101-spectral.exr"
    target/release/cornell_box_spectral.exe @renderArgs --output $ref
    foreach ($mode in 'legacy','lamp-only','calibrated') {
        $candidate = "$out/$depth-101-$mode.exr"
        target/release/cornell_box.exe @renderArgs --rgb-parameters $mode --output $candidate
        target/release/render_analysis.exe analyze $ref $candidate
    }
}
```

| 全图线性 RGB RMSE | 仅直接光 | 最多 16 次反射 |
| --- | ---: | ---: |
| 旧参数 | 0.610082 | 0.615599 |
| 校准灯谱 | 0.008501 | 0.014933 |
| 校准灯谱与材质 | 0.000573 | 0.000795 |

灯面本身在 HDR 指标中权重很大。以独立种子 303 将完整校准和光谱参考分别重渲染到 16384 spp，在参考图最大通道介于 0.01 和 1 的表面像素上，直接光 RMSE 为 0.0000250，多次反射为 0.0004874。16 次反射时，红墙附近区域（x=12..27、y=110..141）的 RGB 减光谱平均红通道差为 −0.001271。上述数值包含有限采样噪声。

### 灯与材质独立压缩

`--rgb-parameters independent` 将灯谱 E 投影为 P(E)，材质使用固定等能参考白光 W 的逐通道比值 P(W·R)/P(W)，其中 W(λ)=1。材质只标定一次，理想白板的反射率为 (1,1,1)。RGB 传输在每次反射时逐通道相乘，光谱参考在路径上逐波长相乘后再投影。

沿用上面的命令，使用种子 303、16384 spp，分别渲染 independent、calibrated 和 spectral 的深度 1 与 16。用深度 16 减深度 1 估计间接光。固定选取深度 16 光谱参考中最大通道介于 0.01 与 1 的像素，分别对直接光、间接光、总光计算 RGB 误差向量的 L2 范数与对应参考范数之比。独立标定得到 3.091%、3.126%、3.018%，使用场景灯联合标定得到 0.035%、1.111%、0.519%。图像统计包含有限采样噪声。

也可直接比较固定路径的光谱积分。省略两种模型共有的几何和 Lambert 因子，将灯谱依次乘上路径中的反射谱后投影，再与 RGB 连乘结果比亮度。独立标定时，一次红墙反射的亮度误差为 +8.15%，两次红墙为 +20.48%，红墙再绿墙为 −24.32%。这些误差由波长积分得到，与图像采样数无关。
