//! 线性图像误差、帧间协方差和参考图正残差统计。
pub mod analysis;
pub mod covariance;
pub mod noise;
pub mod oklab;
pub use laser_capture::{Image, Result};

/// 验证来自应用程序的图像尺寸、存储长度和有限像素值。
pub(crate) fn validate(image: &Image) -> Result<()> {
    if image.width == 0
        || image.height == 0
        || image.width.checked_mul(image.height) != Some(image.pixels.len())
        || image.pixels.iter().flatten().any(|v| !v.is_finite())
    {
        return Err("invalid image extent or pixels".into());
    }
    Ok(())
}
