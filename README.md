# Laser Engine

## 选择 GPU 接口

| 使用场景 | Cargo 功能 | 设备和程序的边界 |
| --- | --- | --- |
| 原生和 Web 的通用渲染 | `laser_engine/wgpu`，按需启用 `window` | 应用通过 wgpu 使用 WebGPU 和 WGSL。`hello_triangle` 把 Slang 的两个入口编译到同一个 WGSL 模块 |
| 独立程序的硬件光追 | `laser_engine/vulkan-standalone` | wgpu 管理 Vulkan 实例和可选呈现表面，ash 创建支持光追的逻辑设备并负责提交 |
| 借用宿主设备的光追 | `laser_engine/vulkan` | 宿主提供 Vulkan 句柄并保留所有权。直接依赖 `laser_vulkan` 时关闭其默认功能 |

光追阶段只维护 Vulkan SPIR-V。`circular-bloom` 提供圆孔泛光的着色器和 Vulkan 调度，启用 `wgpu` 时也可用独立的滤波器。`bloom` 还包含 FFT 泛光。Web 端可构建的通用接口不代表所有依赖 Vulkan 的计算管线都能在浏览器执行。

Cargo 在同一构建中合并功能。检查宿主是否引入 wgpu 时，应单独选择宿主包并排除测试依赖。

## 构建和验证

Rust 和 Slang 都使用 O3。开发构建保留完整调试信息，发布构建启用 Rust fat LTO、单个代码生成单元并剥离符号。MSVC 上最终程序和动态库关闭 PDB 输出。Slang 编译器可通过 `SLANGC` 指定，发布时还需 Vulkan SDK 的 `spirv-opt`，可通过 `SPIRV_OPT` 指定。

```powershell
cargo check --locked --target wasm32-unknown-unknown -p laser_engine --features wgpu,window -p hello_triangle
cargo test --locked --release -p hello_triangle -- --ignored
cargo check --locked --no-default-features -p laser_vulkan -p circular_bloom --all-targets
```

DLSS RR 需要单独配置 [Streamline SDK](crates/streamline/README.md)。体素光追的数据布局和采样契约见 [voxel_pt](crates/voxel_pt/STAGES.md)。
