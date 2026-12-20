# 体素路径追踪

离线快照使用 [四波长前缀与色散后缀](DISPERSION.md)，入口为 `Stages::offline`。

[引擎总览](../../README.md) · [着色阶段与数据布局](STAGES.md)

应用提供场景、相机、图集和设备或窗口，按需直接依赖下列 crate。引擎构建不读取任何游戏资源。

| crate | 输入和职责 |
| --- | --- |
| [voxel_material](../voxel_material/src/presets.rs) | 将 `Sheet` 中的矩形、介质和可选静态材质平面编成 `Atlas`。没有预设时传入 `&[]`，未使用的图集传入 `Sheet::EMPTY` |
| [voxel_surface](../voxel_surface/src/lib.rs) | 共享 `Camera`、UV 规则和 `DecodeKey`。编译着色器的构建依赖启用 `build`，准备与上传几何的运行时依赖启用 `geometry` |
| [voxel_pt](src/lib.rs) | 选择光追和导引阶段，绑定光谱表、材质、雾与逐帧参数。`streamline` 启用 Windows RR，`vcm` 提供离线 VCM 变体 |

## 管线与几何

1. 收集本代场景所有可能用到的 `DecodeKey`，升序去重。调用 [Stages::hit_constants](src/pipeline.rs) 生成特化常量。**每个原始键保留一个 SBT 槽位**。即使两行常量相同，也不能再次去重或排序。建网和选灯使用原始键，路径追踪的属性布局为 `Layout::PathTraced`。
2. 根据实际启用的不透明度微贴图（OMM）和着色器执行重排（SER）能力调用 `Stages::path_trace`，选择下表中的模式、RR 和视距雾。按需将 `SamplingStrategies` 实例的 `constants()` 返回值借给 `stages.program.specialization`，再调用 `Stages::specialize` 绑定上一步的常量。程序字节码与常量须保留到管线创建完成。
3. 首次提交前调用 `initialize_tables` 安装颜色、光谱和 OpenPBR 能量表。使用 Earth 大气时还要调用 `RayDispatch::initialize_atmosphere`。用 `upload_materials` 一次替换材质和发光采样表，返回设备地址与以字为单位的偏移。成功替换后，新提交只能使用新地址。
4. 工作线程借用同代只读目录，调用 [SectionMaterials::prepare](../voxel_surface/src/geometry.rs) 得到独占的上传数据，空区块返回 `None`。设备所有者执行 `PreparedSection::upload`，得到 `RayGeometry`。场景发布成功后才能退役旧几何，释放前还须确认在途提交不再引用它。

纯色几何可用 `PreparedSection::colors`，要求第零个 SBT 槽为 `DecodeKey::COLOR`。每面提供一个 `0xRRGGBB`，可附加 `COLOR_GLASS` 或 `COLOR_WATER`，无需 UV 和纹理规则表。位置单位为米，微体素网格应在提交前换算。

## 帧与历史

| [FrameMode](src/pipeline.rs) | 原生输出 | 启用 RR 后 |
| --- | --- | --- |
| `Single` | `history_frames = 0` 输出当前样本，静态累积时传入此前已接受的帧数 | 每帧提供一条路径的结果，时间历史由 RR 管理 |
| `PrimarySplit` | 两次派发共用相机点和波长包，输出本帧两路的线性均值 | 求均值后再转换到 RR 的颜色空间并钳制 |

固定折射率的静态累积使用 `Single`。需要色散的离线累积使用 `Stages::offline`，其分带工作区由会话自动准备。需要在两种采样模式间切换时，`Stages::interactive` 可同时准备两个入口，随后用 `RayDispatch::set_single_pass` 选择，切换时由调用方重置历史。首帧前和输出尺寸变化后调用 `FrameMode::prepare_extent`。双路径模式在绑定 10 上为每个输出像素预留 16 字节，切换 RR 质量时可复用。准备失败后不能按新尺寸提交。

从 `Params::new` 开始，填入相机、太阳、材质地址和本帧设置。启用 RR 时，先用 `Params::prepare_rr` 确定输入大小，再调用 `Params::prepare_fog`。宿主独占进程内的 [Streamline](../streamline/README.md) 会话并传入自己的应用标识。

首次提交或重置时令 `history_frames` 为零。只在成功提交后推进相机历史和帧号。跳帧时保留上一次有效相机。重建输出目标后重置历史。准备失败时放弃本帧。
