# Laser Engine

Laser Engine 是一组用 Rust 和 Slang 实现的图形库。它提供原生和 Web 的窗口与绘制接口、Vulkan 硬件光追、光谱渲染，以及从稀疏体素到三角形场景的几何算法。应用决定场景从哪里来、何时更新、用哪条管线绘制，以及如何把结果交给窗口或已有渲染器。

这些库可以分开使用。一个已有 Vulkan 设备的应用可以只接入光追调度和着色器。一个离线几何工具可以只取矩形分解或稀疏体素存储。构建引擎和仓库内的示例都不需要 Minecraft、Prime PT 或其他应用仓库。

[源码入口](#源码入口) · [设备与依赖](#设备与依赖) · [从体素到一帧图像](#从体素到一帧图像) · [算法与适用范围](#算法与适用范围) · [构建和验证](#构建和验证) · [性能与画质分析](#性能与画质分析)

## 源码入口

| 要查的问题 | 建议从这里读 |
| --- | --- |
| 如何将菜单叠加到光追结果 | [UI 输入、布局与提交时序](crates/ui/README.md)、[实例准备](crates/render2d_gpu/src/lib.rs)、[Vulkan 合成](crates/laser_vulkan/src/overlay.rs) |
| 一个窗口从创建到呈现需要哪些对象 | [hello_triangle 的事件循环](examples/hello_triangle/src/main.rs)、[渲染器](examples/hello_triangle/src/renderer.rs)和[着色器构建脚本](examples/hello_triangle/build.rs) |
| 已有三角网格，如何接入硬件光追或离屏累积 | [RGB Cornell Box](examples/cornell_box/src/renderer.rs) 展示场景、着色器、帧参数与 `RayDispatch` 的关系。[场景数据](scenes/cornell_box/assets/README.md)独立于积分器 |
| RGB、光谱路径追踪和双向方法有什么差异 | [光谱 Cornell Box](examples/cornell_box_spectral/README.md)、[三棱镜与焦散](examples/dispersion_prism/README.md)和[等时间对照](tools/render_analysis/README.md) |
| 世界很大，哪些数据要保留，编辑后哪些几何要替换 | [区块生命周期](crates/chunk_manager/src/lib.rs)、[持久化体素 DAG](crates/svdag/src/lib.rs)、[体素建网](crates/voxel_mesh/src/lib.rs) |
| 修改 [Prime PT](https://github.com/bWFuanVzYWth/prime-pt) 等宿主中的材质、光照或重建 | 从[体素管线接入](crates/voxel_pt/README.md)确认应用交给引擎的数据，再看[各着色阶段的输入、输出和近似](crates/voxel_pt/STAGES.md) |

对宿主项目做修改时，**先定位差异出现在哪次交接**。模型选错、资源没有更新，先看应用如何采集和发布场景。几何正确但某一面采错纹素，看 [UV 规则](crates/voxel_surface/src/material_key.rs)和[表面解码](crates/voxel_surface/shaders/surface.slang)。静止时正确、移动时玻璃后的内容变糊，重点查前后帧相机、场景身份和[光学导引](crates/voxel_pt/shaders/rr_guides.slang)。

## 设备与依赖

[工作区清单](Cargo.toml)列出各个 crate 和可选功能。[根库](src/lib.rs)重导出常用接口。`voxel_pt`、`voxel_surface`、`voxel_material`、`svdag` 和 `voxel_mesh` 等由应用直接依赖。只需要一项算法时，直接引用对应目录可以避免引入根库中无关的依赖。例如 `rectangle_decomposition` 自身无需 Slang。

| 应用已有的条件 | 根库 feature | 设备归属和代码入口 |
| --- | --- | --- |
| 需要通用绘制，可在原生或 Web 构建 | `wgpu`，按需加 `window` | [laser_wgpu](crates/laser_wgpu/src/lib.rs) 管理设备、呈现表面与上传，[laser_window](crates/laser_window/src/lib.rs) 接入窗口事件。着色器走 WGSL |
| 独立程序，需要光追，可带窗口或离屏运行 | `vulkan-standalone` | [设备初始化](crates/laser_vulkan/src/gpu.rs)用 wgpu 持有 Vulkan 实例和可选呈现表面，ash 创建逻辑设备、管理队列提交和同步 |
| 已有 Vulkan 设备，希望把光追图像写回宿主 | `vulkan` | 宿主提供 [BorrowedDevice](crates/laser_vulkan/src/lib.rs)，通过 [RayDispatch::new_borrowed](crates/laser_vulkan/src/dispatch.rs) 创建私有管线和命令池。设备、队列、图集和目标附件归宿主 |

### 依赖写法

以下片段分别用于与 `laser-engine` 并列的应用，在应用的 `Cargo.toml` 中按需选用。独立光追程序可将第一段的 `vulkan` 换成 `vulkan-standalone`。

```toml
[dependencies]
laser_engine = { path = "../laser-engine", features = ["vulkan", "capture"] }
```

若只需在已有设备上调用 Vulkan 接口，可直接关闭 `laser_vulkan` 默认启用的 `standalone`。

```toml
[dependencies]
laser_vulkan = { path = "../laser-engine/crates/laser_vulkan", default-features = false }
```

Cargo 会合并依赖图中同一包的功能。检查宿主是否引入了 wgpu 时，单独选择宿主包并排除测试依赖。例如在本仓库运行 `cargo tree --locked -p voxel_pt -e normal,build`，可以查看体素管线自身的依赖。

### 着色器与平台边界

- [shader_build](crates/shader_build/src/lib.rs) 供各 crate 的 `build.rs` 调用。Slang 在构建期编译。`hello_triangle` 将顶点和片元入口放进同一个 WGSL 模块。硬件光追阶段只提供 Vulkan SPIR-V。
- `circular-bloom` 提供圆孔泛光的着色器和可选 Vulkan 调度。同时启用 `wgpu` 可使用独立滤波器。`bloom` 还包含 FFT 泛光。`atmosphere` 和 `bloom` 会引入 [laser_compute](crates/laser_compute/src/lib.rs) 的 wgpu 计算设备，这些计算管线使用 Vulkan 和 SPIR-V，Web 端请单独确认目标模块具有 WGSL 入口。
- `streamline` 接入 Windows x64 的 NVIDIA DLSS 光线重建（RR）。[SDK 版本、安装脚本、进程所有权与失败处理](crates/streamline/README.md)单独维护。`capture` 提供 [PNG 与线性 HDR 图像读写](crates/laser_capture/src/lib.rs)。

## 从体素到一帧图像

以下以动态体素场景为例。普通三角形渲染器可以从 `TriangleScene` 和 `RayProgram` 直接进入 [Vulkan 调度](crates/laser_vulkan/src/dispatch.rs)，自行提供积分器。

### 场景数据

1. **确定覆盖范围。** 应用把观察位置、范围和构建预算交给 `chunk_manager`。`plan` 返回待构建请求和覆盖变更。应用自行调度工作，完成后把资源交给 `State::complete`。未知区域和已确认的空气必须区分，否则源数据暂缺时会把仍然有效的几何替换成空块。
2. **生成局部几何。** `voxel_mesh` 可以从程序地形、稀疏体素或两者的组合提取四边形。应用也可以使用自己的网格生成器。应用负责把局部坐标和相机放进一致的坐标系。体素光追按米计算传播距离，网格单位会直接影响水和玻璃的吸收。
3. **准备材质与命中记录。** [voxel_material](crates/voxel_material/src/lib.rs) 组织图集、介质和发光纹素采样表。[voxel_surface](crates/voxel_surface/src/geometry.rs) 按解码键打包几何和属性。[voxel_pt](crates/voxel_pt/src/pipeline.rs) 能让多个键共享命中着色器，原始键和着色器绑定表（SBT）槽位的对应关系仍须保留。
4. **发布可见集合。** 工作线程可以准备 `PreparedSection`。持有设备的线程上传几何，构建底层加速结构（BLAS），再用待发布的实例集合更新顶层加速结构（TLAS）。确认新覆盖可用后再发布。旧几何可能仍被之前的提交读取，必须等最后一次使用完成后再释放。

### 采样、重建与显示

[路径追踪入口](crates/voxel_pt/shaders/path_trace.slang)组织主循环和输出，[路径顶点](crates/voxel_pt/shaders/path_vertex.slang)处理每次命中的散射与下一跳。一次提交可包含以下阶段，具体取决于所选管线。

| 阶段 | 输入、输出与容易混淆的地方 |
| --- | --- |
| 光学导引与大气透视 | RR 使用反射、透射内容的运动与等效深度。视距雾需要真实的首交距离。两者在折射面后通常不同 |
| 路径追踪 | 四个波长共用几何路径，沿途保留各波长响应，再积分成线性 RGB。首表面路径分裂时两条路径共用相机点和波长包，在重建或显示之前求均值 |
| 历史 | 原生单路径用 `history_frames` 区分当前帧与静态累积。RR 使用导引和自己的时域历史。宿主只在成功提交后推进相机和帧号 |
| 输出 | 线性 HDR 可以直接读回。显示路径可接泛光、自动测光和 [Prime DRT](crates/drt/src/lib.rs)。比较辐射亮度应选显示变换之前的数据 |

### 宿主需要保证什么

`new_borrowed` 和 `submit_to_atlases` 的安全条件见 [dispatch.rs](crates/laser_vulkan/src/dispatch.rs)。实例、物理设备、逻辑设备和队列必须彼此匹配。逻辑设备须已启用缓冲区设备地址、加速结构和光追管线。宿主串行使用同一队列，在调用前提交先行工作。图集和附件按接口要求处于 `GENERAL` 布局，颜色附件支持传输写入且尺寸和输出一致。

提交成功只表示工作已进入队列。宿主要让借入的图像和视图存活到 GPU 完成，退出时先结束在途工作并释放渲染会话，再销毁设备。跳帧时保留上次成功提交的相机。重建输出目标时，重置依赖旧分辨率的历史。

## 算法与适用范围

| 模块 | 可以复用的部分 | 使用边界 |
| --- | --- | --- |
| [rectangle_decomposition](crates/rectangle_decomposition/src/optimal.rs) | 把同标签区域的凹角连成横竖弦，通过二分图匹配选择互不冲突的弦，输出最少数量的矩形 | 固定 64×64，`u16` 标签，零为空。支持孔洞和多个连通分量。最优性针对单张标签图，具体切法可以改变 |
| [svdag](crates/svdag/src/lib.rs) 与 [svdag_view](crates/svdag_view/src/lib.rs) | 每层取 6 个 Morton 位，64 叉节点共享相同子图。可保留根快照，按两个根的可达节点差集准备上传 | 每轴 20 位，叶值 `u32`。差集描述物理节点，不能直接当作发生编辑的世界坐标列表 |
| [chunk_manager](crates/chunk_manager/src/lib.rs) | 预算、距离优先级、异步请求失效、父子覆盖切换和延迟回收 | 资源是应用自己的类型。只用调度时无需把世界存进 DAG。调度器不创建工作线程，接缝和 LOD 邻接要求由应用处理 |
| [sampling](crates/sampling/src/lib.rs)、[brdf](crates/brdf/src/lib.rs) 与 [OpenPBR](crates/openpbr/README.md) | 低差异序列、方向采样、材质求值和多波长共路径权重 | OpenPBR 实现覆盖 MERS 材质子集，具体分量和适用假设见模块文档 |
| [light_tree](crates/light_tree/src/lib.rs) 与 [pt](crates/pt/README.md) | 两级树选择发光实例与面，并反查其概率。镜面链从接收点出发，寻找经光滑介质到达远处圆盘光源的路径 | 灯树按实例与模板组织。有限方向的镜面链依赖界面朝向与折射率，未覆盖的路径仍由普通采样处理 |
| [color 数据](crates/color/data/README.md) 与 [atmosphere 数据](crates/atmosphere/data/README.md) | 标准观察者、RGB 光谱重建、大气参数与标定来源 | 大气求解的固定波段与路径随机采样的波长是两个维度。水吸收数据和未覆盖的散射见[介质说明](crates/voxel_pt/STAGES.md#水吸收与路径介质) |

## 构建和验证

从 [Laser Engine 源码仓库](https://github.com/bWFuanVzYWth/laser-engine) 获取代码。使用 Git 时，在准备存放项目的目录运行以下命令。

```powershell
git clone https://github.com/bWFuanVzYWth/laser-engine.git
Set-Location laser-engine
git config core.hooksPath .githooks
```

下面的命令均从引擎根目录运行。按要检查的包选择工具。

- **Rust** 使用 edition 2024。根库依赖的 SIMD 实现需要 nightly。本机验证版本为 `nightly-2026-10-21`。Windows x64 使用 MSVC 工具链和 Windows SDK。
- **Slang** 从[编译器发布页](https://github.com/shader-slang/slang/releases)获取。含光追的构建已用 2026.20 验证。`slangc` 应在 `PATH` 上，或用 `SLANGC` 指定可执行文件。发布 SPIR-V 还需要 [Vulkan SDK](https://vulkan.lunarg.com/sdk/home#windows) 的 `spirv-opt`，可用 `SPIRV_OPT` 指定。
- **优化级别**在开发和发布构建中均为 O3，适用于 Rust 和 Slang。开发构建保留完整调试信息。发布构建启用 Rust fat LTO、单个代码生成单元，剥离符号和着色器调试信息。MSVC 上最终程序和动态库关闭 PDB 输出。

以下命令分别检查 CPU 算法、原生渲染示例与体素管线、关闭独立设备功能后的接口。无需启动图形窗口。

```powershell
cargo test --locked -p chunk_manager -p rectangle_decomposition --lib
cargo check --locked -p voxel_pt -p cornell_box -p hello_triangle
cargo check --locked --no-default-features -p laser_vulkan -p circular_bloom --all-targets
```

Web 目标的编译检查与实际 GPU 管线测试分开运行。最后一条命令在本机 wgpu 适配器上创建使用两个 WGSL 入口的渲染管线。

```powershell
rustup target add wasm32-unknown-unknown
cargo check --locked --target wasm32-unknown-unknown -p laser_engine --features wgpu,window -p hello_triangle
cargo test --locked --release -p hello_triangle -- --ignored
```

运行示例可用 `cargo run --locked -p hello_triangle` 或 `cargo run --locked --release -p cornell_box`。后者需要支持 Vulkan 硬件光追的设备。光谱与离屏示例的参数见上方[源码入口](#源码入口)。

形式化验证有独立入口。[矩形分解](crates/rectangle_decomposition/tests/formal.rs)和 [SVDAG](crates/svdag/tests/formal.rs) 的测试会检查 Verus 版本（当前为 `0.2026.10.26.d17fbd0`），需要对应的 Rust 工具链。[区块管理器的证明入口](crates/chunk_manager/tests/formal.rs)覆盖规划、可见集合与异步协议。用 `VERUS` 指定可执行文件，或将它放入 `PATH`。证明范围、可信适配层和未覆盖行为以各模块的源码文档为准。

```powershell
cargo test --locked -p rectangle_decomposition --test formal -- --ignored
cargo test --locked -p svdag --test formal -- --ignored
cargo test --locked -p chunk_manager --test formal -- --ignored
```

## 性能与画质分析

- **几何和调度**可分别查看[矩形分解基准](crates/rectangle_decomposition/benches/decomposition.rs)与[区块生命周期基准](crates/chunk_manager/benches/lifecycle.rs)。输入分布会改变冲突图规模和每帧发布量，比较时要同时保留输入和输出计数。
- **渲染质量**可用 [render_analysis](tools/render_analysis/README.md) 对线性图像或序列比较误差和噪声。固定样本数看单样本表现，固定预热后的时间预算看相同成本能得到怎样的画面。运动镜头还要检查连续帧。
- **GPU 耗时**可用 [nsight_trace](tools/nsight_trace/README.md) 分析抓帧。先定位耗时阶段，再结合着色器取指、访存和跨阶段存活的状态查原因。可参阅[命中着色器特化的消融对照](tools/nsight_trace/reports/2026-12-14-hit-classification.md)与[导引、雾和后处理的分阶段测量](tools/nsight_trace/reports/2026-12-14-auxiliary.md)。比较时记录设备、驱动、相机、输入与输出分辨率，以及重建和采样设置。
