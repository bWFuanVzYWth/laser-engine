# 三棱镜色散

打开渐进窗口，按 R 重置累积，Esc 退出。

```powershell
cargo run --release -p dispersion_prism
```

离屏渲染可保存 PNG 或线性 EXR。

```powershell
cargo run --release -p dispersion_prism -- --headless --frames 4096 --output target/prism-overview.png
```

默认从斜上方同时观察光源狭缝、棱镜和磨砂屏，窗口变窄时等比放宽取景。
在 1024×640 窗口中，每次显示更新累积 4 spp。启动时按窗口面积选择 1 至 4 spp，
也可以用 `--spp-per-frame` 手动指定。离屏默认每帧 1 spp，`--frames` 统计提交次数。
60° 的 N-SF11 棱镜把白光狭缝的准直光投到约 500 mm 外的屏上。
按照 d 线最小偏向布置，Cauchy 模型给出的 F、C 线角分离约为 4°。
`--view screen` 正面观察谱带特写。`--view direct` 用较宽的出光锥，从棱镜后方直接观察白条的谱像。
`--dispersion 0` 将折射率固定为 d 线数值，便于用相同种子对照。

相机与光源子路径共享一个按 PBRT 可见光分布采样的 hero 波长。屏幕散射在瞄向狭缝的窄矩形、
覆盖该波长出射方向的宽矩形和余弦提案之间混合，正反向 PDF 都使用该混合密度。折射和可见性
由实际求交确定。直达的均匀背景光按等能谱积分。磨砂屏解析积出均匀环境项，余下部分由路径采样估计。

每个 raygen invocation 只写自己的像素。相机与光源子路径在同一循环内推进，只保留两个端点
及固定大小的平方 MIS 递推量。默认 BDPT 在每个 8×8 像素块的四个连续样本中选择一个估计内部连接，
在每种总顶点数下再均匀抽取一个切分。连接贡献按实际访问概率倒数补偿，MIS 仍使用完整策略的密度。
视图的窄光束完全落在玻璃入射面上，宽光束视图额外采面积灯 NEE。策略集合限定为 `t >= 2`。

`--technique pt` 在同一棱镜场景中使用单向 PT。`--technique connections`
每个样本都估计经 MIS 加权的内部连接项。直达屏幕的谱带主要由引导的相机路径采样。

测量等时间 RMSE 时，用 `--headless --budget-ms 2000 --seed 20261 --output target/prism-2s.exr`。
时间从 GPU 预热并清空计数后开始，包含逐帧提交与等待，EXR 读回在计时结束后执行。

[SCHOTT N-SF11 光学数据](https://us.shop.schott.com/advanced-optics/en/Optical-Glass/N-SF11/c/glass-N-SF11)

## 离线 SPPM

```powershell
cargo run --release -p dispersion_prism -- --scene water-caustic --technique sppm --headless --frames 512 --output target/water-sppm.exr
```

每次迭代在 GPU 发射一批光子，按空间格排序，再由一条带抖动的相机路径查询光子。
面积灯直射由相机独立采样。穿过镜面链的光子可落到漫反射表面，接收点再通过相机侧
镜面读取焦散。每条光子路径均匀保留一个间接顶点，通量乘以候选顶点数。逐像素历史
按 SPPM 更新半径、计数与通量。有限迭代数下，查询半径会平滑焦散细节。

`--sppm-photons` 设置每轮发射光子数，默认 131,072。`--sppm-radius` 设置世界空间的
初始查询半径，默认使用场景包围盒对角线的 1%。每次提交对应一轮迭代，`--spp-per-frame`
取 1。相机和光子逐轮共享一个重新采样的 hero 波长，`--dispersion 0` 固定折射率，
`--dispersion 1` 启用场景的色散曲线。

RTX 4090 上，Water Caustic 以 384×384、9 次反弹、固定折射率及种子 20261、20262、20263
各渲染 2 秒。SPPM 的中位迭代数为 3,696，水面下方区域对现有 PT 参考图的中位 RMSE
为 1.33，PT 为 6.14。参考图任一半与平均图的区域 RMSE 为 1.34。

[Hachisuka 与 Jensen，Stochastic Progressive Photon Mapping](https://cseweb.ucsd.edu/~henrik/papers/sppm/)

## 离线 VCM 原型

```powershell
cargo run --release -p dispersion_prism -- --scene water-caustic --technique vcm --vcm-photons 65536 --headless --width 384 --height 384 --frames 512 --output target/water-vcm.exr
```

每轮的相机路径与光路径共享一个 hero 波长。光侧在每条路径的独占槽中记录连续散射顶点，
按空间键排序。相机在各个连续散射点估计直接光、从配对光路径的有效槽中抽取一个顶点做连接，
并合并椭圆核内的光顶点。连接项按抽中的槽概率补权，合并项按实际发射路径数与裁切后的核面积归一化。
两者与相机直接命中光源共用平方 MIS。每条活动路径只保留当前端点及三个递推量。

VCM 在所有场景和分辨率下默认每轮发射 524,288 条光路，初始合并半径为 0.004。
`--vcm-path-vertices` 设置每条光路独占的缓存槽数，必须为 2 的幂，默认 4。每个块按其槽数对齐，
默认预留 2,097,152 个槽，恰好填满同样大小的排序缓冲区。
纯镜面事件只递推路径状态。缓存尾部最多四槽按通量优先级对溢出的连续顶点抽样，按逆保留概率补权。
连接和合并使用缓存顶点的真实深度检查完整光路长度。

第二次散射后开始使用带折射率补偿的平方根俄罗斯轮盘赌。光侧使用 Importance 输运，
以初始发射通量归一化轮盘赌的重要性。256 次反弹是固定的 GPU 安全保护，`--bounces` 可设得更低。
`--vcm-photons` 可设为 256–1,048,576，优先于 `--sppm-photons`。两者都可覆盖默认的光路数。
`--sppm-radius` 可独立覆盖初始合并半径。第 i 轮使用 `R_i = R_0 * i^(-1/6)`。
缓存按发射路径和每路槽数分配，
与像素数无关。原型支持示例的单面积灯、连续漫反射及镜面介电界面，使用相机至少有一个
表面顶点的策略 `t >= 2`。有限半径的合并仍会平滑焦散。

椭圆沿入射光束在接收面上的投影展开，长半轴等于查询半径，短半轴至少为其一半。
同材质、共边且法线连续的三角形共享接收面，光顶点须和相机端点位于同一接收面。
几何边界通过只读树查询。在归一化后的单位圆内沿有向边积分，得到截断后的核面积。
该面积参与合并归一化，也按各候选合并顶点进入 MIS 递推。曲面使用局部切平面近似。
[Photon Differentials](https://erleben.github.io/pubs/2007/schjoeth.ea07/schjoeth.ea07.pdf) · [网格几何上的光子密度估计](https://www.cg.tuwien.ac.at/research/publications/2002/Hey-thesis/Hey-thesis-pdf.pdf)

RTX 4090 上，Water Caustic 以 3840×2160、固定折射率和种子 20261–20263 比较圆核与带
几何裁切的椭圆核。每轮 32,768 条光路时，中位吞吐为 12.69 和 12.23 spp/s。每轮
131,072 条光路时为 2.69 和 2.82 spp/s。384×384、768 spp 的同种子对照中，水下区域
平均亮度由 0.13761 变为 0.13804，参考图为 0.1372，线性 RGB RMSE 均约为 1.335。

哈希格按键前缀建立查询目录，并连续存放候选的位置和通量。合并查询只读取通过半径和格坐标
检查的完整顶点。每轮发射至少 131,072 条光路时，使用更细的网格减少候选项。目录占
约 64 KiB，候选数据额外占每个预留槽 16 字节。

`--vcm-index` 默认 `rtnn`，可选 `hash` 以对照哈希格。两者共享椭圆核、边界裁切和 MIS。
RTNN 按 Morton 键排序，每八个连续顶点构成一个叶，按合并半径扩张盒子。每轮按叶容量构建 BLAS 和 TLAS，
空叶由 GPU 写为 inactive AABB，原语计数无需回读。所有索引的最大分配量与光顶点槽容量有关。

```powershell
target/release/dispersion_prism.exe --scene water-caustic --headless --technique vcm --width 3840 --height 2160 --frames 32 --vcm-profile
```

`--vcm-profile` 逐轮输出发射、排序及建索引、相机派发的 GPU 毫秒数。RTNN 的建索引时间包含 BLAS 和 TLAS。

引入椭圆核前，RTX 4090 上以固定折射率和相同光路数对比圆核缓存优化。以种子 20261–20263 各累积
到 2 秒的预算并完成当前迭代，表中为按实际耗时计算的每秒 spp 中位数。

| 场景 | 分辨率 | 每轮光路数 | 优化前 | 优化后 |
|---|---:|---:|---:|---:|
| Water Caustic | 768×768 | 32,768 | 101.83 | 152.03 |
| Cornell Glass | 768×768 | 32,768 | 98.40 | 166.60 |
| Water Caustic | 768×768 | 131,072 | 20.48 | 33.47 |
| Cornell Glass | 768×768 | 131,072 | 23.67 | 37.14 |
| Water Caustic | 3840×2160 | 32,768 | 8.95 | 13.65 |
| Water Caustic | 3840×2160 | 131,072 | 1.62 | 2.89 |

原型初测在 RTX 4090 上以 384×384、固定折射率和种子 20261–20263 各运行 2 秒。SPPM 与 VCM 每轮
发射 32,768 条光路径。表中为中位数，区域和 PT 参考与本页对应场景的对照一致。

| 场景与方法 | spp | 区域线性 RGB RMSE |
|---|---:|---:|
| Water Caustic，BDPT | 1,294 | 10.41 |
| Water Caustic，SPPM | 1,712 | 1.3348 |
| Water Caustic，VCM | 597 | 1.3347 |
| Cornell Glass，BDPT | 1,516 | 0.03200 |
| Cornell Glass，VCM | 565 | 0.03477 |

Water 的 VCM 区域平均线性亮度中位数为 0.1379，PT 参考为 0.1372。该参考在这一裁剪区
的半样本差异约为 1.34 RMSE，限制了对 SPPM 与 VCM 细小差异的判断。

[VCM 原论文](https://iliyan.com/publications/VertexMerging/) · [平方权重所用递推](https://iliyan.com/publications/ImplementingVCM/)

## 离线 SMS

```powershell
cargo run --release -p dispersion_prism -- --scene cornell-glass --technique sms --headless --dispersion 1 --frames 1024 --output target/cornell-sms.exr
```

`--technique sms` 在连续散射点采样面积光源并尝试接通一段镜面链。三个场景共用
`offline_pt::sms`，场景适配器提供最近求交、材质响应、几何和着色法线、末段可见性。
求解器目前支持有限面积光源与理想镜面反射、折射。它沿射线传播位置和方向的微分，
用 2×2 Newton 求解接收点方向，并通过灯面 Jacobian 计算贡献。每个线程的求解状态
大小与镜面链长和总反弹深度无关。

`--sms-bounces` 设置待求解的最大镜面链长，默认 2，可设为 1 到 8。普通路径继续采样
较长镜面链。每次接收点随机选择一个可用链长，同链长的普通路径命中与 SMS 互补。
`--sms-trials` 默认 8，限制每个逆概率估计的 Bernoulli 次数。截断后的缺额由普通 PT
的独立试验估计。解的匹配按起始方向容差和镜面事件序列判断。

相机路径和镜面求解共享同一个波长下的 IOR。`--dispersion 0` 固定折射率，
`--dispersion 1` 启用 Cauchy 色散。Water Caustic 默认仍用原场景 IOR 1.8，
手动启用时用 Abbe 数 55.8 构造示例介质的色散曲线。

## 离线光子引导 SMS

```powershell
cargo run --release -p dispersion_prism -- --scene water-caustic --technique photon-guided-sms --headless --frames 512 --output target/water-photon-guided-sms.exr
```

每轮复用 GPU 光子发射和排序，记录从光源经镜面链到首个连续散射面的落点。
种子缓存按位置和光源编号索引，格内按 Morton 码排序。查询最多检查八个空间格，
每格只检查排序位置附近的少量候选。相机路径最多查询前两个有剩余深度的连续散射
顶点，找到种子便停止。示例适配器提供一个有限面积光源，求解器接受任意已采样的
面积灯端点。光子与相机每轮共享一个 hero 波长。

给定接收点、灯面位置和光子种子，确定性 Newton 求解最多选中一个根。SMS 将这个根
的实际路径贡献除以光源选择概率与条件灯面密度的乘积。普通 PT 命中光源时用同一颗种子和实际灯面
位置复现求解，按首射线方向容差和镜面事件序列判断是否由 SMS 覆盖。其余路径由 PT
积分。这种互补依赖有限面积灯的路径支持，以及两次求解采用一致的几何和可见性规则。

PT 后续方向从原有 BSDF 提案和至多两组光子方向锥中采样。每组方向锥有窄、宽两种
尺度，宽度取决于光子落点的偏移与首个镜面顶点的距离。路径权重与直接光 MIS 都使用
完整混合 PDF。原有 BSDF 提案保留一半概率，覆盖光子方向锥之外的路径。每条相机路径
只保存固定大小的引导和重求状态。

`--sms-bounces` 控制镜面链上限，`--sppm-photons` 控制每轮种子光子数，
`--sppm-radius` 控制种子查找范围，进而影响求解初值和方向提案。
`--sms-trials` 用于原来的 `--technique sms`。光子引导模式每轮一个相机样本。

RTX 4090 上，384×384 的 Water Caustic 以种子 20261、20262、20263 各渲染 2 秒，
采用 9 次反弹和固定折射率。水下区域取 `x=[54,330)`、`y=[145,348)`，RMSE 在原始线性
RGB 上与两份独立的 65,536 spp PT 参考图的平均值比较。

| 方法 | 中位 spp | 水下中位 RMSE | 最亮 0.1% 像素的中位亮度占比 |
|---|---:|---:|---:|
| 光子引导 SMS，PT 使用原有提案 | 990 | 14.89 | 94% |
| 光子引导 SMS，PT 混合光子方向 | 1,390 | 11.58 | 80% |

普通 SMS、PT、SPPM 的同配置区域 RMSE 分别为 32.44、6.14、1.33。用原有提案
各渲染 1,024 spp 并拆分贡献时，PT 的镜面链尾项占区域亮度的 90–94%，分别落在 52、
39、34 个像素上，区域共有 56,028 个像素。混合提案降低了尾项集中度，但高能路径仍然
会在有限样本数下造成亮点和各次渲染间的波动。

[Photon-Driven Manifold Sampling](https://doi.org/10.1145/3675375)

## 玻璃兔与龙

```powershell
cargo run --release -p dispersion_prism -- --scene cornell-glass
```

使用与 `cornell_box_glass` 相同的几何、相机、墙面光谱和余弦面积灯。两条子路径共享
400–700 nm 的 hero 波长，玻璃按几何法线折射。Cornell 默认折射率固定为 1.52，可用
`--dispersion 1` 启用按 Abbe 数 64.2 拟合的色散。Cornell 的 BDPT 每个样本都生成光源子路径，
复用流式连接与平方 MIS，路径状态大小与反弹深度无关。

用同一个可执行文件切换 `--technique pt` 和 `--technique bdpt` 可对比采样效率。
以下命令让两种方法采用相同的波长采样、反弹上限和计时方式。

```powershell
cargo build --release -p dispersion_prism
$common = @('--scene', 'cornell-glass', '--headless', '--width', '384', '--height', '384', '--bounces', '12', '--dispersion', '0', '--seed', '20261')
target/release/dispersion_prism.exe @common --technique pt --budget-ms 2000 --output target/cornell-pt.exr
target/release/dispersion_prism.exe @common --technique bdpt --budget-ms 2000 --output target/cornell-bdpt.exr
```

RTX 4090 上离屏 2 秒的中位数取自种子 20261、20262 和 20263。线性 RGB 参考由两次独立
16,384 spp 的 PT 渲染平均，参考种子为 926661 和 104427。玻璃与地面区域按左上角原点截取
`x=[74,327)`、`y=[205,368)`。

| 方法 | 2 秒累积 spp | 整图 RMSE | 玻璃与地面 RMSE |
|---|---:|---:|---:|
| PT | 6,280 | 0.01107 | 0.01686 |
| BDPT | 2,400 | 0.01662 | 0.02581 |

种子 20261 在同为 1,024 spp 时，整图 RMSE 为 PT 0.02520、BDPT 0.02489。这里的 BDPT
在每种总路径长度抽取一个内部切分，策略限定为 `t >= 2`。

独立的四波长 `cornell_box_glass --geometric-normals` 在同样时间内累积 9,465 spp，中位整图 RMSE
为 0.00569。该入口同时使用四波长采样和俄罗斯轮盘赌，反映现有实现的整体效率。

## Water Caustic

```powershell
cargo run --release -p dispersion_prism -- --scene water-caustic
cargo run --release -p dispersion_prism -- --scene water-caustic --headless --frames 16384 --output target/water-caustic.exr
```

移植自 Benedikt Bitterli 的 CC0 场景，保留波浪水面、相机侧界面、针孔相机和单个小面积灯。
两片界面使用原场景的固定折射率 1.8。水面保留顶点法线，几何法线用于介质侧判断和射线偏移。
灯和房间的 RGB 参数在启动时用引擎的光谱重建转换。 [来源与再生成方式](assets/water_caustic/README.md)

使用 `--technique pt`、`--technique bdpt` 和 `--technique connections` 检查相机路径和内部连接。
主要焦散先经波浪水面再落到漫反射墙面，视线还需穿过相机侧界面。流式 BDPT 保留 `t >= 2`，
这类仅含一个漫反射顶点的镜面链依赖相机路径命中小灯，短时间内会有明显的高亮采样噪声。

RTX 4090 上用 384×384、9 次反弹和种子 20261、20262、20263 各跑 2 秒。水面下方区域
`x=[54,330)`、`y=[145,348)` 的线性 RGB RMSE 以两张独立 65,536 spp 的 PT 图平均作参考。

| 方法 | 2 秒中位 spp | 水面下方的中位 RMSE |
|---|---:|---:|
| PT | 6,837 | 6.25 |
| BDPT | 2,484 | 7.81 |

参考图任一半与平均图的区域 RMSE 为 1.34。该比较对稀有高亮样本敏感。
