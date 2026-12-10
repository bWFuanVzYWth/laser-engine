# Earth / balanced 大气标定

来自 simple_engine `ed33c3ed6c93` 的 atmosphere，物理模型源自 Sky Tracer 的 sky-realtime，版本为 `9e9430d52c50aa3df97fdf0fb6515abc67f44bef`。以下两份文本以十进制保存原始 earth.zip 数据。medium 每行四个采样分量，params 每行一个具名参数组。表中校验值对应构建时还原的小端字节。宿主直接上传小端介质表，按 32 位字还原参数。SkyView 的五组拟合系数取自同版本 mapping_fit.json 的 sky 字段。

| 文件 | 内容 | SHA-256 |
| --- | --- | --- |
| medium.txt | 12,474 行 float4，包括消光、散射、相函数和求积节点 | be1ae66c600c6df21ea730cd24b10bb88b9f6dfa00200539a4cc65420c7aefb5 |
| params.txt | 400 B，Earth/balanced v63 参数，含四波长至线性 Rec.2020 的标定列 | fa3defbf0e576edac74525f286e787b418ddefbce42718ee2299feaf834e763b |

模型半径 6360 km，大气厚度 120 km。上述原始参考表的波长依次为 450、510、580、650 nm，保留供旧 RGB 接口回归；当前原生光谱入口使用下述重拟合四节点。输入长度以 km 计，地形接口以米计。

## 当前四节点：PBRT/D65 连续谱恢复（2026-12-08）

节点为 **440、470、600、660 nm**。`medium4-0.txt` / `params4-0.txt` 从原始41波段物理模型
直接导出；没有从八节点介质表补值。`spectral4-provenance.json` 核对节点/物性配对，
`spectral4-fit.json` 记录冻结教师查询、数据哈希、目标和盲测。复用了上一轮已校验的完整教师
查询谱，包含全部多重散射和高空，不把旧教师太阳直接当作 D65。

先以教师原太阳逐带功率还原传输，再在固定D65下拟合。区域等权与波长权重分开：
七类姿态区域等权，逐姿态相对谱损失的波长权重为 `Δλ * D65² * ||CIE XYZ||² / pPBRT`。
这是单波长XYZ估计器的二阶矩型可加目标，不是最终RGB积分误差，不允许不同波长的误差
靠积分相互抵消；四通道CDF分层的协方差未计入，不声称整包最优。D65与PBRT PDF均固定。

GPU计算区间重建损失，FP64块归并，无原子操作；动态规划在41个波段网格上选择四节点，
与独立CPU重建核对。保留生产的log-log插值、零端点线性规则和端点外推。
该目标下盲测加权谱误差P95为5.551%，RGB误差P95为5.679%；不是实时求解器总误差。

运行时只求解一组float4，完整40高度层、160太阳节点、八轮散射不变，第二组不创建。
SkyView/太阳/Fog原生谱均为四通道，Fog输运保持FP32。旧RGB接口仍用原四节点标定。
下面八节点部分为历史记录，物理文件与旧拟合记录保留以便复现。

```powershell
python crates/atmosphere/tools/fit_four_nodes.py --dataset C:/repositories/prime_pt/output/atmosphere8-refit-20261205/spectra --out C:/repositories/prime_pt/output/atmosphere4-20261208/pbrt-fit
python crates/atmosphere/tools/import_four_bands.py --original C:/WorkSpace/sky_tracer --fit-record C:/repositories/prime_pt/output/atmosphere4-20261208/pbrt-fit/report.json
```

## 历史：原生八波段与重新拟合（2026-12-05）

当前节点为 **430、450、490、550、570、610、650、670 nm**。
`medium8-0/1.txt` 和 `params8-0/1.txt` 从 Sky Tracer 原始 41 波段物理模型直接导入，
包含选定波段各自的消光、散射、4096 项相函数及求积数据，不从旧四节点补值。
[spectral8-provenance.json](spectral8-provenance.json) 是节点与物理表的共同标定，
构建时核对表的 SHA-256（文本统一 LF），并由它同时生成 Rust/Slang 节点常量和 D65 源谱。

`Parameters::spectral_group(0/1)` 提供连续两个 float4 组，`SPECTRAL_MEDIA` 提供对应物理表。
`laser_vulkan::RayDispatch::initialize_atmosphere` 在同一设备为两组各求解完整八轮散射，
均保留全部 40 高度层、160 太阳节点和 phase/cone 网格。
`sky_view_spectrum` 返回两组原生 log-float4 缓冲，`sky_sun_spectrum` 返回八个原生太阳分量。
两份最终源项各为 `20×48×1600 RGBA16F`，合计 **24,576,000 B**；启动时临时场在 fence 后释放。
仅查询太阳或观察者变化时更新 SkyView，不重新求解散射。旧 `sky_view`/wgpu RGB 参考接口单独保留四节点标定。

节点优化用的是仍完整存在的 `C:/WorkSpace/sky_tracer/out/teacher_reference_safetensors_v7`：
41 个逐带 safetensors 共 19,000,163,584 B，逐带读取时核对原 checksum。
新生成 3584 个训练、1792 个选择和 3584 个盲测查询，太阳/海拔姿态互斥，七区域均衡。
按当前 D65/log-log 传输重建拟合，目标为区域均衡的相对 RGB 平方误差，加 0.25 倍
CIE 响应加权的相对光谱平方误差，避免仅靠 RGB 抵消掩盖谱形失真。
GPU 代价使用 FP32 重建、FP64 归并且无原子操作；动态规划提供种子，多起点坐标搜索细化复合目标。
只对动态规划的可加子目标保证给定网格上的最优，不声称复合目标全局最优。

独立盲测有效 3322 个点（过滤参考 RGB 范数≤1e-8）：

| 节点 | RGB 相对差 P95 | P99 | 加权光谱相对差 P95 |
| --- | ---: | ---: | ---: |
| 原四节点 | 11.867% | 15.060% | 12.530% |
| 等距八节点 400..680/40 nm | 3.181% | 3.724% | 4.525% |
| 旧拟合八节点 420/450/480/520/530/580/630/690 | 4.490% | 5.608% | 6.276% |
| 当前重拟合八节点 | **0.794%** | **1.402%** | **2.745%** |

这是完整冻结教师辐亮度的**光谱重建误差**，不等于实时求解器总误差或物理真值。
参考仅覆盖 380–780 nm 的 41 个原始波段，不声称带内或范围外精度。
Sky Tracer `docs/numerics.md` 中旧八节点的 0.155% 针对直接散射与地面边界的拟合 RGB 求积，不能混用。
完整拟合轨迹、区域数据和来源见 [spectral8-fit.json](spectral8-fit.json)。

复现时使用新的输出目录：

```powershell
python crates/atmosphere/tools/prepare_spectral_fit.py --original C:/WorkSpace/sky_tracer --out C:/path/to/new-fit
python crates/atmosphere/tools/optimize_spectral_nodes.py --dataset C:/path/to/new-fit/spectra --out C:/path/to/new-fit/fit
python crates/atmosphere/tools/import_eight_bands.py --original C:/WorkSpace/sky_tracer --nodes 430,450,490,550,570,610,650,670 --fit-record C:/path/to/new-fit/fit/report.json
```

## 启动时求解

生产路径不加载预烘焙的散射或光学厚度表。旧四节点参考 `Parameters::earth()` 使用上述物理标定，
将 `low_height_count` 设置为全部 40 层，等价于 Sky Tracer 的
`Config { compact_rayleigh: false, ..Config::balanced() }`。
其余网格、求积节点、四波长和八轮输运保持原标定。

2026-12-05 起，太空太阳源谱统一为 **D65**。四节点参考 `Parameters::earth()` 也保留同一源谱约定。
`params.txt` 与 `params.le` 仍保存原始标定以便追溯；构建脚本另生成 `d65_params.le`，
使用与 RGB 发光重建相同的归一化 D65 表在 450/510/580/650 nm 取样，
公共尺度 `SOLAR_D65_SCALE` 保持旧太阳在 360–830 nm 的 CIE Y 积分。
这只生成物理参数，不提前烘焙大气；启动时仍求解完整八轮多重散射。

原生光谱消费者使用 `atmosphere_spectrum::solar_transfer`：先以求解所用的太阳节点
除去源谱，再对传输系数作 log-log 插值/外推，最后乘完整 D65 谱及上述公共尺度。
四个 D65 辐亮度节点本身不能准确表达完整 D65，直接插值它们会再次引入白点误差。
不经过 RGB，也不再对最终光谱积分应用太阳→D65 的全局 Bradford 适应。
RGB 接口的历史拟合列按旧源/新源节点比例变换，保留旧接口标定；原生谱不使用这些列。
旧参考 GPU 测试继续检查该 RGB 接口，原生 D65 的传感器中性和日落消光另在 Prime PT 验证。

每个四通道组的完整源项为 RGBA16F 三维 atlas `20 × 48 × 1600`，含 160 个
`20 × 12 × 40`（相位、锥面、高度）太阳子体积，按 4 列排列，存储仍为 12,288,000 B。
mean 为 RGBA32F `160 × 40`，
ground 为 RGBA32F `160 × 1`，tau 为 RGBA16F `512 × 128`。
保留的 `800 × 1` high 纹理仅兼容既有 shader binding，运行时不使用高空矩压缩分支。

原生 Vulkan 路径由 `laser_vulkan::sky_solve` 在渲染设备和同一队列初始化，
每轮以四个高度层分批，依次执行方向生成、入射积分、角度矩、源项和地面更新，
使用两套场交替读写。首次 SkyView 生成前等待初始化完成，释放临时场和求解资源；
后续太阳与相机变化仅更新 SkyView。太阳盘也使用这次求解产生的 tau。

## 与原始实现对照

可复现命令（`--original` 指向 Sky Tracer 仓库）：

```powershell
python crates/atmosphere/tools/compare_original.py --original C:/WorkSpace/sky_tracer --target-dir target/atmosphere-compare
cargo test --release -p atmosphere --features gpu-tests --test sky -- --ignored --nocapture
```

2026-12-03，RTX 4090，原始提交 `9e9430d52c50aa3df97fdf0fb6515abc67f44bef`，
原始 WGSL 与引擎 Slang 均关闭高空压缩、执行八轮输运。完整源项逐元素比较
6,144,000 个半精度通道，其中 41,102 个不同，相对 L2 误差 0.00425488%；
光学厚度比较 262,144 个通道，其中 23 个不同，相对 L2 误差 0.00101524%。
对照先将三维布局重排回原始顺序。差异包含硬件过滤权重与半精度舍入；
比较工具检查有限性、尺寸及误差阈值。

该逐值对照使用引擎的 wgpu/Slang 求解路径，覆盖与原生 Vulkan 共用的计算入口。
原生 Vulkan 另通过 prime_pt 的三个渲染回归测试（开启 Vulkan validation）；
太阳附近三个方向相对原始 SkyView 参考的最大 RGB 相对误差为 0.00720%。
引擎的独立参考测试覆盖低空白昼、暮光、40 km 高空、400 km 太空及缓存复用。

## 插值与局部性

- tau：保持二维硬件双线性插值光学厚度，然后取 `exp(-tau)`。
- ground：从两个 `Load` 加手动 lerp 改为一次硬件线性采样，保留 RGBA32F 精度。
  Vulkan 检查该格式的线性过滤能力；wgpu 宿主须启用 `FLOAT32_FILTERABLE`。
- source：每个太阳节点独占 phase/cone/height 子体积，三线性过滤只发生在子体积内部。
  `x=phase`，`y=(sun%4)*12+cone`，`z=(sun/4)*40+height`。
  太阳高度角维度手动插值，不在太阳轴上进行硬件过滤。
- 相邻高度使用不同的太阳坐标映射。同一太阳区间内，将原四个权重按太阳节点合并，
  每组重新计算高度比例，使用两次三线性采样；太阳区间不同时保持四次采样。
  因球面几何下局部太阳高度沿光线变化，不承诺整帧永远只访问同两个太阳块。
- mean：保持原四次读取和对数域插值，随后 exp；不预乘到 source，避免改变插值结果。
- SkyView：仍为 log RGB 手动采样，保留 chart 边界和太空薄弧的特殊处理。

原生 Vulkan 初始化的八个求解入口各创建一次 pipeline/sampler，并为各批次分配独立
描述符集合，替代每个 dispatch 都创建管线；临时资源仍在初始化 fence 完成后释放。

性能采用现有 Criterion 初始化、投影更新和海拔更新基准做二维/三维 A/B 对照。
本机短时测量受波动影响，尚未证明初始化或完整视图更新有稳定提速；
减少 texture 指令不等于减少底层纹素访问，不能据此宣称帧耗时下降。
