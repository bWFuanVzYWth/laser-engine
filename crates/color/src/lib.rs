//! 定义颜色空间、传递函数及其转换。显示端的色调映射由 drt 提供。

/// 包含预编译模块 color.slang-module 的目录。
pub const SHADER_DIR: &str = env!("OUT_DIR");

mod cie1931;
pub mod srgb8;
pub use cie1931::CIE_1931_2_DEG;

#[cfg(feature = "spectrum")]
pub mod spectrum;

/// 线性 Rec.2020 RGB 的反射率／发射／系数光谱重建。
#[cfg(feature = "spectrum")]
pub mod rgb_spectrum;

#[cfg(feature = "gpu")]
mod spectrum_gpu;
#[cfg(feature = "gpu")]
pub use spectrum_gpu::GpuRgbSpectrum;

mod display;
pub use display::{LinearBt709, PremulLinearBt709, Srgb8};
