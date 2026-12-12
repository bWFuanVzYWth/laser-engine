# 体素路径追踪

共享渲染代码位于引擎工作区。应用直接按需依赖下列 crate，负责窗口或宿主设备、场景生命周期、相机历史、UI 与资源来源。引擎构建无需任何应用目录、图集或游戏预设。

| crate | 输入和职责 |
| --- | --- |
| `voxel_material` | 将 `Sheet` 中的矩形、介质和可选静态材质平面编成 `Atlas`，提供发光采样表。没有预设时传入 `&[]`，未使用的图集传入 `Sheet::EMPTY`。 |
| `voxel_surface` | 共享 `Camera`、UV 规则和 `DecodeKey`。构建脚本使用 `build`，需要准备与上传几何时启用 `geometry`。 |
| `voxel_pt` | 选择光追和导引阶段，绑定光谱表、材质、雾与逐帧参数。`streamline` 启用 Windows RR，`vcm` 提供离线 VCM 变体。 |

## 管线与几何

1. 在设备返回实际支持的 OMM 与 SER 能力后调用 `Stages::path_trace`。选择 `Single`、`PrimarySplit` 或 `Accumulate`。双路径的两次派发在同一帧内求均值。
2. 将同代解码键升序去重，用 `DecodeKey::constants` 生成 `Stages::specialize` 的输入。建网必须使用相同顺序和值。路径追踪对应 `Layout::PathTraced`。
3. 管线创建后初始化 `initialize_tables` 与场景使用的大气和图集。用 `upload_materials` 一次替换材质和发光采样表。新地址只用于本代场景，旧提交的资源由设备在栅栏完成后回收。
4. 可在线程池中调用 `SectionMaterials::prepare`。输入来自同代只读目录，返回值独占上传数据，空区块返回 `None`。设备所有者执行 `PreparedSection::upload`。只有场景发布成功后才能退役旧几何。

## 帧与历史

首次提交和每次输出尺寸变化后调用 `FrameMode::prepare_extent`。双路径模式为绑定 10 准备每个输出像素 16 字节的工作区，切换 RR 质量可复用。

从 `Params::new` 开始，每帧更新相机、太阳与材质。使用 RR 时先调用 `Params::prepare_rr` 确定输入大小，再调用 `Params::prepare_fog`。宿主独占进程内的 Streamline 会话并传入自己的应用标识。按成功提交推进相机历史，首次提交或重置时令 `history_frames` 为零。跳过、重建或准备失败时不能把该帧当作有效历史。

着色阶段的具体状态交接见 [STAGES.md](STAGES.md)。
