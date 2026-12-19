# TODO

[开发与优化](#开发与优化) · [VCM](#vcm) · [待审查](#待审查) · [暂缓研究](#暂缓研究) · [高优先级待证明事项](#高优先级待证明事项) · [已完成](#已完成)

## 开发与优化

### 引擎结构与调度

- [ ] **渲染器拆分与依赖整理**。沿[现有渲染后端与宿主接口](README.md#设备与依赖)梳理剩余耦合，继续拆分渲染器，压平 crate 依赖。
- [ ] **多线程调度**。梳理现有并行工作与串行等待，明确仍需调度的任务。二维扫描已支持[分带并行](crates/render2d_gpu/src/jump_bins.rs)。
- [ ] **SVDAG**。继续整理和优化[存储](crates/svdag/src/lib.rs)与[只读视图](crates/svdag_view/src/lib.rs)。已有[批量操作基准](crates/svdag/benches/batch/main.rs)。

### 二维渲染与 UI

- [ ] **动态绘制**。用[4K 覆盖层基准](crates/laser_vulkan/benches/overlay.md)定位分形、密集曲线等场景的 CPU 准备开销和 GPU 长尾。跨块行分桶已改用 Q26 端点，整帧收益仍不明确。
- [ ] **静态 UI**。检查未变化界面的重复布局、绘制准备和缓存复用开销。对照[已发布快照与增量复用](crates/ui/README.md)区分静止帧和局部编辑。

### 光传输与采样

- [ ] **水下单次散射**。[当前水介质](crates/voxel_pt/STAGES.md#水吸收与路径介质)仅模拟吸收。实时路径沿相机可见水段采一个散射点，直达项用吸收加散射的解析消光。只估计日月盘经水平水面一次折射的入射光，核对真实交点、遮挡、Fresnel、方向密度和两段水中衰减。用零散射、均匀介质解析解和独立参考验证水下及隔水观察，比较等时误差。
- [ ] **采样的极端亮度与长序列**。实时分层、离线渐进与共享波长已拆分，见[采样契约与测量](crates/sampling/README.md)。补 4K、8192 spp 跨机复测，在强焦散和亚像素光源场景区分少量高亮的方差、参考噪声与全图误差。跟踪多种子等时尾部和运动 RR 的时域稳定性。

### 诊断工具

- [ ] **扩展渲染分析**。[render_analysis](tools/render_analysis/README.md) 已支持单图误差、序列协方差与噪声频谱，[nsight_trace](tools/nsight_trace/README.md) 已支持抓帧分析。后续要补的分析项待明确。

## VCM

[水焦散示例](examples/spectral_caustics/README.md#离线-vcm)和 [VCM 核心](crates/vcm/src/lib.rs)已可运行。Prime PT 的离屏应用已有可选的静态相机路径，支持太阳、局部灯和独立相机探测。游戏已开放实验性离线 VCM，沿用设备预算、相机探测和色散。

- [ ] **Prime PT VCM 的 HWSS 与萤火虫分析**。当前一轮共用单波长。分离彩噪与极亮离群样本，按路径类型、波长和策略记录贡献尾部。评估 HWSS 在色散分支、缓存和双向 MIS 中的正确性、方差与吞吐。

- [ ] **阳光镜面链接入 Prime PT VCM**。在相机子路径命中日盘项内引入 [PT 镜面链提案](crates/voxel_pt/shaders/trace_specular_chain.slang)，保留该项原有 VCM 权重。未覆盖的方向仍由 BSDF 采样。用单次反射、穿玻璃、全反射和水下场景对照均值与等时方差，检查与连接、合并重复计能或漏计。
- [ ] **场景提供介质边界**。覆盖部分接触的玻璃板、浸水灯和任意嵌套。场景保证界面两侧和发射起点介质唯一、方向一致，接触区域按需拆分。双向追踪只保存当前介质，不引入介质栈。按[光学回归用例](examples/spectral_caustics/README.md#光学回归)验证正反向传输。

### 性能与容量

- [ ] **4K 基准**。建立至少 1024 spp 的对照，记录等时 RMSE、低频误差功率、焦散条纹对比度和墙角亮度。
- [ ] **分阶段计时**。示例的 `--vcm-profile` 已区分发射、RTNN 构建和相机派发。进一步拆分连接与合并耗时，测候选图元数、各级筛除率、边界裁切成本和寄存器溢出，评估复用同一接收点的边界段和变换。
- [ ] **单轮光路预算**。以[示例参数](examples/spectral_caustics/src/main.rs)上限 `2^22` 条光路和逐槽 RTNN 为基线，降低 BLAS 构建开销与预留显存。评估 GPU 有效顶点压紧、按键基数排序、分组建盒和稀疏格索引，保留配对顶点索引。对照[当前工作区](crates/vcm/src/cache.rs)评估拆成多个独立的 32 位寻址缓冲，记录临时空间峰值与构建成本，在更高档位复测多轮 4K 渲染。

### 估计器与场景覆盖

- [ ] **焦散与间接光**。分开分配光子预算和带宽，按路径类保留通量与抽样密度。在现有[太阳和局部灯发射引导](crates/voxel_pt/shaders/offline_photon.inc.slang)上评估多灯引导和多尺度局部半径，按实际发射 PDF 补权。
- [ ] **合并面积**。扩展强曲率、非流形、实例接缝和遮挡边界的有效面积估计。
- [ ] **大视距**。分近远区域评估像素半径、焦散锐度和误差频谱，再试用独立导频估计局部有效光子密度。
- [ ] **大型场景与 Prime PT 生产接入（暂缓）**。补相机端连接和通用发光端点。在多光源、阳光、大尺度稀疏几何和实例接缝场景验证发射与逆向密度、光子覆盖、自适应半径和峰值显存。

参考资料包括 [MIS 递推技术报告](https://iliyan.com/publications/ImplementingVCM/)、[Lumen](https://github.com/yuphin/Lumen) 和 [GPU 光传输比较](https://cgg.mff.cuni.cz/~jaroslav/papers/2014-gpult/)。

## 待审查

- [ ] **图片导出**。审查 [laser_capture](crates/laser_capture/src/lib.rs) 的线性 HDR EXR 与显示编码 PNG 导出路径。
- [ ] **柏林噪声 SIMD**。审查 [SIMD 实现及其与标量参考的对照测试](crates/perlin_noise/src/simd.rs)。

## 暂缓研究

- [ ] **ReSTIR**。如重启研究，先比较运动场景的等时误差、累积收敛和 RR 表现。旧实现与许可见历史提交 `a51c834`。
- [ ] **[面光源镜面链](crates/pt/README.md#面光源镜面链实验)**。Late、Split 和 Reuse 已完成实验，暂缓接入 Prime PT。后续按接收点联合选择灯面、镜面和反射或折射事件，比较等时误差、残余高亮样本和移动镜头开销。太阳镜面链继续保留。
- [ ] **[水面镜面链](crates/pt/README.md#适用边界)**。先用真实三角形法线采样斜水面的单次反射和折射，再补齐轴对齐空气与水之间跨轴出射的方向。采样密度和主路径覆盖判定须一致，混合介质等未覆盖路径仍由普通 PT 估计。用平水、斜流水、侧壁出射和浸水玻璃验证亮度均值、等时误差与 GPU 开销。

## 高优先级待证明事项

按[离线验证约定](docs/verification.md)记录输入域、假设、证据和剩余缺口。模型、生产实现和设备实测分开验收。证明不增加运行时开销。优先缩小浮点误差能影响的决策范围，改动生产路径时复核精度、最坏复杂度、常见帧和长尾性能。

涉及浮点时，标出首次舍入、最后一次影响离散结果的位置及跨阶段传递的值。已有整数、端点或局部坐标能表达的决策尽量沿用原值。必须量化时说明精度依据、并列规则和上下界，检查下游是否重复推算同一边界。

### P0 数值与离散决策

- [ ] [采样](crates/sampling/shaders/cycles_sobol.slang)与[灯树](crates/light_tree/shaders/light_tree.slang)。旧版 f32 转换在 IEEE 模型中选不到最后一个 24 位槽，现已改取原始样本高 24 位。验证连续样本值域、整数选择器的可达性和等大原像。对静态、动态及实例内分割证明区间无重叠、无遗漏、每个正功率叶有槽，选灯与反查使用相同的区间宽度。覆盖实时直射光和离线光子发射。
- [ ] [光子发射](crates/voxel_pt/shaders/offline_photon.inc.slang)与 VCM 连接。已改用最高位二选一和 32 位乘积高半选索引。证明槽数为 2 的幂时等价于取高位，对任意正槽数核对余数分配与补偿。灯树评分只在每个节点决定一次整数分界，核对正反路径的舍入规则。
- [ ] [矩形](crates/geometry2d/src/lib.rs)、UI 与 render2d。保留 `[0, 99.9) ∩ [16.3, 116.3)` 误含右端点的反例。布局转裁剪时已一次确定端点，后续沿用同一对端点。证明半开求交的包含性、空集与共边规则、嵌套裁剪单调性，以及命中和绘制对裁剪边界的解释一致。
- [ ] [SVDAG 射线遍历](crates/svdag_view/src/raycast_dda.rs)。在声明的射程内证明 f64 到 Q40 的舍入、单调性与非零方向处理，交叉乘法不溢出。按同一定点模型证明面、棱、角并列时稳定前进，跨 LOD 跳步等价于逐步推进。另界定入口量化对实数射线的影响。
- [ ] [VCM 半径场](crates/vcm/shaders/cache.slang)与 [RTNN 包围盒](crates/vcm/shaders/vcm_pass.inc.slang)。方向 `[3, 4, 5]`、斜率 `0.001` 时已存梯度模长可超过理论斜率。推导缩放、点积、半径截断、扩边及盒端点的单侧误差界，验证两条光子路径不会剔除应参与合并的候选。尚未复现漏查。
- [ ] [二维扫描与分桶](crates/render2d_gpu/src/jump_bins.rs)。在事件分类正确的前提下证明绘制序前缀、相邻交换与格壁替换保持合成和积分矩。沿用 Q26 端点确定块行，检查负边界、末行和滤波外扩，证明跨块分桶不漏边。曲线计算单独验证块内局部坐标的转换误差。分类错误时仍需保证索引安全、终止和失败不发布。
- [ ] [Mitchell 重建](crates/render2d_gpu/shaders/mitchell.slang)。核对分段积分、对称性、常量保持与单轴绝对权重和 `545/512`。分开验证两遍共享存储寻址、读写顺序、FP32 中间过冲与 FP16 存储范围。
- [ ] [颜色](crates/color/src/rgb_spectrum.rs)与 [DRT](tools/drt/src/aces2_data.rs)。证明变换定义域、LUT 端点与邻点寻址、插值权重和宿主与着色器的数据布局一致。
- [ ] [FFT Bloom](crates/fft_bloom/shaders/pupil_integral.slang)。证明相位 0 到 256 与宿主 257 行表一致，八个抽头不越界，周期寻址、卷积归一化与设计相符。

### P0 生产实现与已有证明的衔接

- [ ] [区块管理器](crates/chunk_manager/DESIGN.md)。将生产槽池、家族锁、候选索引、全局计数与 GPU 退役接入已验证的家族模型，在明确容量、重试和宿主进展前提下证明背压时端到端构建数最优性与进展。
- [ ] [SVDAG](crates/svdag/src/lib.rs)。审查生产实现与已有证明的边界，核对 GPU 只读副本的布局、寻址和 Slang 解码与宿主读取一致。
- [ ] [GPU 存储与派发](docs/verification.md#生产内核与组合前提)。核对借用期间的范围、步长、对齐、实际数量上界和补齐线程的提前退出。连接二维块头、裁剪引用、批次与 Slang、WGSL 消费端。证明压紧前缀保留、屏障前后共享访问有序及间接派发不越界。
- [ ] [Vulkan 生命周期](docs/gpu.md)。将发布、放弃、完成和重写对应到实际队列提交、栅栏及设备资源退役。单列设备丢失、多队列和外部 API 假设。
- [ ] [二维缓存](crates/render2d_gpu/src/slots.rs)。证明旧槽按坐标唯一消费，位图匹配，轮廓前缀与仅颜色变化的判定可靠，增量结果与完整重绘在约定精度内等价。
- [ ] [UI 发布与路由](crates/ui/src/publication.rs)。验证描述的显式依赖、宿主排定、旧凭据失效、取消记录完整，以及命中、IME 与 reconcile 的副作用边界。
- [ ] [公共引理](crates/verus_std_ext/src/lib.rs)。按调用方需要复用整数精确表示、2 的整数次幂缩放、定点舍入、半开区间、离散分布、仿射组合与单侧误差界。逐项标明从规格到 Rust、Slang 和 SPIR-V 的对应关系。

### P1 几何保守性与光传输

- [ ] 大气与体积光。证明 [LUT](crates/atmosphere/shaders/volume.slang) 坐标有界、[阴影需求](crates/atmosphere/shaders/shadow_demand.slang)覆盖采样支持域，检查边缘截断。
- [ ] ray_geometry 与 voxel_surface。验证射线偏移、自相交规避、共享边归属与实例接缝，区分可保证的尺度范围与退化情况。
- [ ] pt 与 [offline_pt](crates/offline_pt/shaders/offline_pt.slang)。证明轮盘赌存活与补偿一致、分批累积等价于实数均值。量化长序列计数转换及 FP32 更新舍入造成的停滞。
- [ ] [发光面 Alias](crates/voxel_pt/shaders/emitter_alias.slang) 与 VCM。验证混合采样、拒绝分支、路径和顶点选择的实际概率，核对面积与立体角密度的雅可比、发射与逆向密度。
- [ ] [VCM MIS](crates/vcm/shaders/mis.slang)。证明递推与显式路径权重等价，处理零密度、离散散射、椭圆核与边界裁切后的面积归一化。

### P2 连续模型与精度界

- [ ] BRDF 与 OpenPBR。审查采样和求值支持域，按材质与传输模式验证互易性及能量约束。
- [ ] [光谱](crates/color/shaders/visible_wavelengths.slang)。核对逆 CDF 与 PDF、波长单位、端点截断及多波长积分权重。
- [ ] 大气数据溯源与理论闭环。核对标定来源、辐射传输、透射率及数值积分误差。
- [ ] render2d 曲线。验证根隔离、交点排序、相切、重合与近退化拓扑，分别记录实数结论和机器算术下的失效区间。

## 已完成

### 渲染与色彩

- [x] [Cornell Box](examples/cornell_box/src/main.rs)、[光谱 Cornell Box](examples/cornell_box_spectral/README.md) 和 [PT 基础实现](crates/pt/src/lib.rs)。
- [x] [光谱焦散示例](examples/spectral_caustics/README.md)，支持固定折射率对照和离屏输出。
- [x] [Prime DRT](crates/drt/src/prime_drt.rs)（原条目“AgX HSV”），包含曝光、色相恢复、HSV 饱和度调整和显示峰值校准。
- [x] **MIS 启发式对照**。固定场景、种子和 spp，只切换平衡与平方幂启发式（β = 2），用多组种子和高 spp 参考比较收敛与耗时。16–1024 spp 下平方启发式在 Cornell Box 的 RMSE 低 2.0%–2.7%，在 Prime PT 暗部机位高 0.2%–0.4%，开阔地差异在 0.05% 内。

### VCM 阶段成果

- [x] 单面积灯、共享 hero 波长、圆核及统一连接与合并 MIS 原型。
- [x] 按入射光束在接收面上的投影构建椭圆核，在相连的同材质接收面内合并。几何边界裁切面积参与归一化和 MIS 密度计算。
- [x] 按光路数派发发射，逐槽写 RTNN 包围盒，以图元号直接访问光顶点。连接附加数据与合并记录分离，直接光和顶点连接采用内联阴影查询。
- [x] 自适应收集半径默认首轮 1 投影像素，按相机深度换算，逐轮收缩并限制上下界。RTNN 叶盒已按半径场扩边，浮点保守性仍待证明。
- [x] [体素离线 VCM](crates/voxel_pt/shaders/offline_vcm.slang) 已接入 Prime PT 离线快照与静态回放。默认按设备上限规划光路预算，开启相机探测引导和色散。离屏可单独统计合并次数和查看焦散贡献。

### 体素与区块管理

- [x] 实现 64 叉 SVDAG 和 GPU 只读副本，保留 simple_engine/hashdag 已验证的性质与反例检查。
- [x] 按[区块管理器设计](crates/chunk_manager/DESIGN.md)重写规划器。在逐层无缝切换约束下，以从当前帧快照达到完整覆盖所需的新发构建数为首要代价，按精确距离选取可执行操作，同距离稳定排序。
- [x] 形式化逐层家族交换、入域缺口、持久脏叶与域外清退的最少发布数、冷缓存下完整覆盖交换的最少构建数，以及单个异步家族分别按构建与发布计数的下界。
