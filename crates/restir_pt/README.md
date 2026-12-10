# ReSTIR PT

本 crate 直接移植 Falcor `759aad033ff610fb0d82c74f7e0a508d0096d5f2` 的 point reservoir、混合路径位移和 pairwise MIS。当前场景适配器处理静态三角形、Lambert 材质和一个均匀矩形面积灯。相机为针孔相机，初采含直接光采样、BSDF 命中灯和俄罗斯轮盘赌。初采和路径重放都对直接光和 BSDF 使用平方幂启发式（β = 2）。[Falcor ReSTIRPathTracing](https://github.com/NVIDIAGameWorks/Falcor/tree/759aad033ff610fb0d82c74f7e0a508d0096d5f2/Source/Modules/ReSTIRPathTracing)

`program()` 返回八个依序执行的 Vulkan KHR raygen pass，共用 miss、closest-hit 与 TLAS。依次为 V-buffer、初采、时域重追踪、时域重采样、空间邻居准入、空间重追踪、空间位移预计算、空间重采样与输出。重追踪采用逐像素调度。三邻居共享原版 `neighborCount3-stdev16.0` 配对，反向位移通过配对像素的同一 slot 读取。每个原始 16 位 PNG 像素按小端序存储，每张表补齐至 65536 项。上游派生代码和数据的许可见 [LICENSE.txt](LICENSE.txt)。

工作区按 16×16 tile 排列，tile 内走 Morton 顺序。每个补齐槽占 392 字节，其中两个主命中各 16 字节，两个 reservoir 各 80 字节，三个预计算位移各 20 字节，邻居 mask 与总质量共 8 字节，三个重连记录各 44 字节。时域和空间阶段复用重连记录。工作区须满足设备的 `maxStorageBufferRange`。

场景上传沿用 `TriangleScene`。每个三角形首顶点的 w 是材质编号，`scene_storage()` 编排材质和配对表。矩形灯按对角线拆成连续的两个三角形。宿主先调用 `workspace()` 和 `allocate_shader_history()`，再提交 `Params`。相机正常移动时保留前帧 reservoir，重新开始颜色累积。调整尺寸或切换场景时清除历史有效位；当前、前帧相机与帧号只在成功提交后推进。

```powershell
cargo run --release -p cornell_box_restir
cargo test --release -p restir_pt
cargo test --release -p cornell_box_restir -- --ignored
```

窗口使用 WASD 移动，按住鼠标右键转向，空格与左 Shift 升降，R 清除历史。用 `--camera-walk --frames 24 --validate` 可在窗口复现移动与停止；加 `--headless` 使用同一相机进行离屏验证。
