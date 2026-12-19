# 二维执行计划与设备实现

以 [render2d 的有序场景](../render2d/AGENTS.md)为输入，遵循[二维渲染契约](../../docs/render2d/contracts.md)。修改设备布局或调度时同步核对 [Vulkan](../laser_vulkan/src/overlay.rs) 和 [wgpu](../laser_wgpu/src/overlay.rs) 消费端。

- 通用二维算法不依赖硬件光追。选择着色器能力、索引宽度和调度方式时考虑 WebGPU 的限制。
- 先按绘制顺序完成局部合成，再重建。默认 Mitchell，保留 Box。分桶和裁剪覆盖完整滤波支撑域，切换滤波器时重新分块。
- 精度敏感的颜色中间存储优先 FP16。累积、过冲或取值范围需要时使用更高精度。其余字段在不损失信息的前提下保持紧凑。
- 单个存储缓冲沿用 `u32` 逻辑寻址，按设备限制与 [STORAGE-06](../../docs/render2d/contracts.md#表示预算与失败) 取有效上限。必需缓冲超限则明确报错并拒绝整帧，不截断、不自动改成流式处理，也不为此扩展逻辑地址宽度。
- 增量缓存可关闭或随时丢弃。移动、删除和重排须覆盖新旧影响域。对照同一快照的有序全量执行验证复用结果。
- 复测使用[覆盖层基准](../laser_vulkan/benches/overlay.md)。例如在 Nsight Graphics 的 Environment 填写 `LASER_SCENE=text;LASER_CACHE=0`。
