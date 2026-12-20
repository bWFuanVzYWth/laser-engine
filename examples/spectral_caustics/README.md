# 光谱焦散

默认打开 640×640 的水面焦散场景，按 R 重置累积，Esc 退出。

```powershell
cargo run --locked --release -p spectral_caustics
```

所有场景都支持单向光谱 PT 和 VCM。默认使用 PT，每个相机样本独立选择 hero 波长。PT 默认使用固定折射率，VCM 默认启用色散。用 `--dispersion 0` 或 `--dispersion 1` 显式设置，便于同种子对照。

| 场景 | `--scene` | d 线折射率 | Abbe 数 |
|---|---|---:|---:|
| 水面焦散 | `water-caustic` | 1.8 | 55.8 |
| Cornell Box 玻璃兔与龙 | `cornell-glass` | 1.52 | 64.2 |
| 方形光导与反射灯面 | `light-guide` | 1.5 | 64.2 |
| 小孔成像 | `pinhole` | — | — |

## 离屏渲染

```powershell
cargo run --locked --release -p spectral_caustics -- --scene cornell-glass --headless --frames 512 --output target/cornell-glass.png
```

`--output` 支持显示编码的 PNG 和线性 HDR EXR。`--frames` 统计提交次数。PT 窗口模式按初始面积选择每帧 1 至 4 spp，离屏默认每帧 1 spp，可用 `--spp-per-frame` 调整。VCM 每轮固定 1 spp。

以固定时间比较时使用 `--headless --budget-ms 2000 --seed 20261`。计时从 GPU 预热并清空计数
后开始，包含逐帧提交和等待，图像读回在计时结束后执行。

## 光学回归

[两个独立小场景](src/optics_tests.rs)各用 12 个三角形，无需游戏资产。以下测试需要支持 Vulkan 光追和光线查询的设备。默认测试跳过 GPU 用例。

```powershell
cargo test --release --locked -p spectral_caustics -- --include-ignored --test-threads=1
cargo run --release --locked -p spectral_caustics -- --scene light-guide --technique vcm --headless --width 128 --height 128 --frames 128 --bounces 64 --dispersion 0 --vcm-photons 65536 --output target/guide.exr
```

测试使用相同固定折射率、128 spp 和线性 BT.709 亮度。允许有限采样与合并核带来的均值偏差。阈值只用于回归判定。

- **光导** 长宽比 10∶1，灯面与玻璃直接接触，底部贴白色漫反射板。检查近、中、远三段的衰减、远端最低透光量和 PT 与 VCM 全图平均亮度差（8%）。灯面同时发光和反射，路径再次命中灯面时仍可继续散射。
- **小孔** 偏心矩形灯经过方孔，在等距接收板上倒像。检查质心、几何支持域外漏光和两种积分器的平均亮度差（5%）。支持域按灯和孔的几何投影求得，外扩三个像素覆盖像素足迹和合并核。

后续优先补成对的对照场景。光导贴合与留空气隙对照远端通量，临界角两侧对照反射和透射。玻璃板局部贴灯、浸水灯和三层嵌套用场景显式提供界面两侧和起点介质，交换光源与接收端后核对折射率修正的互易关系与逐段吸收。薄墙双接收板检查合并漏光，同一面光拆成多片检查采样密度和总能量。区块接缝、远坐标平移和动态更新留给游戏集成测试。

## 离线 VCM

```powershell
cargo run --locked --release -p spectral_caustics -- --scene water-caustic --technique vcm --headless --frames 512 --output target/water-vcm.exr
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
RTNN 构建包含 BLAS 和 TLAS。工作区每槽 64 字节顶点、16 字节连接附加数据和 24 字节包围盒，另需按总槽数预留
设备相关的加速结构和构建临时空间。启动日志分别报告这两项开销。

VCM 的缓存布局、索引、边界处理和 MIS 位于 [VCM crate](../../crates/vcm)。示例提供几何、光谱材质、
面积灯与相机适配函数。[VCM 原论文](https://iliyan.com/publications/VertexMerging/) · [MIS 递推](https://iliyan.com/publications/ImplementingVCM/)

## 玻璃兔与龙

```powershell
cargo run --locked --release -p spectral_caustics -- --scene cornell-glass
```

复用 `cornell_box_glass` 的几何、相机、墙面光谱和余弦面积灯。波长通过数字移位在 400–700 nm 的条件 PBRT CDF 上分层。PT 和 VCM 都使用该区间概率质量除以原密度作为逆密度。

## Water Caustic

```powershell
cargo run --locked --release -p spectral_caustics -- --scene water-caustic
```

移植自 Benedikt Bitterli 的 CC0 场景，保留波浪水面、相机侧界面、针孔相机和单个小面积灯。
两片界面沿用原场景的 d 线折射率，色散采用示例指定的 Abbe 数拟合。
水面保留顶点法线，几何法线用于介质侧判断和射线偏移。
灯和房间以引擎的光谱重建转换。[来源与再生成方式](assets/water_caustic/README.md)
