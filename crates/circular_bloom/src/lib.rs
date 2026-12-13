//! 宽带圆孔的空间域近似。近场为原分辨率 5×5 像素面积积分的残差，远翼为九层五阶二项式金字塔。
//! 上采样使用下采样的四倍转置。无限平面上每个输入像素的 RGB 通量逐通道守恒，每层两侧各留两格，接住画外的滤波足迹，最终只裁去落在视图外的光。

#![cfg(not(target_arch = "wasm32"))]
/// 远翼标定的尺度数量，原生后端应保持相同的金字塔调度。
pub const LEVEL_COUNT: usize = LEVELS;
/// RR 的 RGBA16F 输出入口；工作金字塔仍使用 RGBA32F，核与 RGBA32F 入口相同。
pub const COMPOSITE_FP16: (&'static [u8], &'static std::ffi::CStr) = (
    include_bytes!(concat!(env!("OUT_DIR"), "/circular_composite16.spv")),
    c"circular_composite",
);

/// 缩小、重建与全分辨率合成的生产 Slang 程序，按录制阶段排列。
pub const SHADERS: [(&'static [u8], &'static std::ffi::CStr); 5] = [
    (
        include_bytes!(concat!(env!("OUT_DIR"), "/circular_quarter.spv")),
        c"circular_quarter",
    ),
    (
        include_bytes!(concat!(env!("OUT_DIR"), "/circular_down.spv")),
        c"circular_down",
    ),
    (
        include_bytes!(concat!(env!("OUT_DIR"), "/circular_up.spv")),
        c"circular_up",
    ),
    (
        include_bytes!(concat!(env!("OUT_DIR"), "/circular_up_pair.spv")),
        c"circular_up_pair",
    ),
    (
        include_bytes!(concat!(env!("OUT_DIR"), "/circular_composite.spv")),
        c"circular_composite",
    ),
];

#[cfg(feature = "wgpu")]
mod filter;
#[cfg(feature = "wgpu")]
pub use filter::Filter;
#[cfg(feature = "wgpu")]
pub use laser_compute::{Context, Image, ImagePasses};

include!(concat!(env!("OUT_DIR"), "/levels.rs"));
