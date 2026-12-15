//! 有序二维图元，颜色采用预乘线性 sRGB。
#![forbid(unsafe_code)]
mod scene;
pub use geometry2d::*;
pub use scene::*;
pub mod plot;
#[cfg(feature = "text")]
pub use text;
