//! 离线表面 VCM 的迭代参数、固定光路缓存、MIS、边界核和 RTNN 索引。
//! 场景提供材质、可见性和发光端点，两个 raygen 共享同一组迭代参数。
//! 场景的构建脚本从 [`SHADER_SOURCE_DIR`] 引入 `vcm_pass.inc.slang`，分别定义
//! `VCM_EMIT` 与 `VCM_GATHER` 实例化发射和相机 pass。`vcm` 模块提供二者共用的布局和 MIS。

mod boundary;
#[cfg(feature = "vulkan")]
mod cache;

pub use boundary::append_merge_boundaries;
#[cfg(feature = "vulkan")]
pub use cache::{Cache, Iteration};

/// 预编译 VCM Slang 模块与索引 compute 的目录。
pub const SHADER_DIR: &str = env!("OUT_DIR");
/// 包含场景适配器要实例化的 `vcm_pass.inc.slang` 的目录。
pub const SHADER_SOURCE_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/shaders");

/// 默认每轮发射的光路数。
pub const DEFAULT_LIGHT_PATHS: u32 = 524_288;
/// 默认每条光路的对齐槽数。
pub const DEFAULT_PATH_VERTICES: u32 = 4;
/// 默认初始合并半径，使用场景的世界单位。
pub const DEFAULT_RADIUS: f32 = 0.004;
/// 限制单条 GPU 路径的工作量，与 Slang 的安全上限保持一致。
pub const MAX_BOUNCES: u32 = 256;
