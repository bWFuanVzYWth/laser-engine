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

默认使用单向光谱 PT，每个相机样本独立选择 hero 波长。屏幕散射混合狭缝方向引导与余弦提案，
折射和可见性由实际求交决定。直达背景和磨砂屏的均匀环境项以线性颜色累积。

以固定时间比较时使用 `--headless --budget-ms 2000 --seed 20261`。计时从 GPU 预热并清空计数
后开始，包含逐帧提交和等待，图像读回在计时结束后执行。

[SCHOTT N-SF11 光学数据](https://us.shop.schott.com/advanced-optics/en/Optical-Glass/N-SF11/c/glass-N-SF11)

## 离线 VCM

```powershell
cargo run --release -p dispersion_prism -- --scene water-caustic --technique vcm --headless --frames 512 --output target/water-vcm.exr
```

每轮的光路与所有相机路径共用一个 hero 波长。光侧只缓存连续散射顶点，发射时为每个槽写入
独立的 RTNN 包围盒，空槽标为非活动。每条光路由一个线程追踪，派发规模由光路预算决定。
相机路径每轮取 1 spp，在接收点估计直接光、从配对光路选顶点连接，并用 RTNN 返回的图元号
直接访问光路槽。各策略共用平方 MIS，椭圆核的几何边界裁切进入合并面积和 MIS 密度。
直接光和顶点连接用内联光线查询测试遮挡。

默认每轮发射 524,288 条光路，每路 4 个对齐槽。用 `--vcm-photons` 和 `--vcm-path-vertices`
覆盖。每路槽数须为 2 的幂。溢出顶点按通量优先级
抽样并按逆保留概率补偿。光路和相机路径在第二次散射后使用带折射率补偿的平方根轮盘赌。
256 次反弹是固定安全上限，`--bounces` 可设得更低。第 i 轮的合并半径为 `R_0 * i^(-1/8)`。
默认首轮收集半径为 1 投影像素，可用 `--vcm-radius-pixels` 覆盖。按相机深度换算后，首轮世界空间半径限制在 0.00025 至 0.064 场景单位。

`--vcm-profile` 在离屏逐轮输出发射、RTNN 构建和相机派发的 GPU 毫秒数。发射包含包围盒写入，
RTNN 构建包含 BLAS 和 TLAS。工作区每槽 64 字节顶点、16 字节连接附加数据和 32 字节包围盒，另需按总槽数预留
设备相关的加速结构和构建临时空间。启动日志分别报告这两项开销。

VCM 的缓存布局、索引、边界处理和 MIS 位于 [VCM crate](../../crates/vcm)。示例提供几何、光谱材质、
面积灯与相机适配函数。[VCM 原论文](https://iliyan.com/publications/VertexMerging/) · [MIS 递推](https://iliyan.com/publications/ImplementingVCM/)

## 玻璃兔与龙

```powershell
cargo run --release -p dispersion_prism -- --scene cornell-glass
```

复用 `cornell_box_glass` 的几何、相机、墙面光谱和余弦面积灯。波长在 400–700 nm 内采样。
默认折射率固定为 1.52，`--dispersion 1` 启用按 Abbe 数 64.2 拟合的色散。

## Water Caustic

```powershell
cargo run --release -p dispersion_prism -- --scene water-caustic
```

移植自 Benedikt Bitterli 的 CC0 场景，保留波浪水面、相机侧界面、针孔相机和单个小面积灯。
两片界面的默认折射率为 1.8。水面保留顶点法线，几何法线用于介质侧判断和射线偏移。
灯和房间以引擎的光谱重建转换。[来源与再生成方式](assets/water_caustic/README.md)
