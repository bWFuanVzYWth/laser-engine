//! 重导出引擎的渲染库，为应用和构建脚本提供统一入口。

pub use {
    brdf, chunk_manager, color, drt, light_tree, openpbr, pt, rectangle_decomposition, sampling,
    shader_math,
};

#[cfg(feature = "window")]
pub use laser_window as window;

#[cfg(feature = "wgpu")]
pub use laser_wgpu as wgpu;

#[cfg(feature = "vulkan")]
pub use laser_vulkan as vulkan;
#[cfg(feature = "vcm")]
pub use vcm;

#[cfg(feature = "capture")]
pub use laser_capture as capture;

#[cfg(feature = "shader-build")]
pub use shader_build;

#[cfg(feature = "atmosphere")]
pub use atmosphere;
#[cfg(any(feature = "bloom", feature = "circular-bloom"))]
pub use circular_bloom;
#[cfg(feature = "bloom")]
pub use fft_bloom;
#[cfg(any(feature = "bloom", feature = "circular-bloom", feature = "atmosphere"))]
pub use laser_compute as compute;

#[cfg(feature = "streamline")]
pub use streamline;

#[cfg(feature = "restir-pt")]
pub use restir_pt;
