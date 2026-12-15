//! 显示参考颜色。BT.709 原色、D65 白点，1.0 为 SDR 参考白。透明度始终线性。

/// 未预乘的 sRGB 编码 RGB，供调色板、图片和外部输入使用。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Srgb8(pub [u8; 3]);

/// 未预乘的显示线性 RGB。允许高光和超出色域的分量。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LinearBt709(pub [f32; 3]);

impl From<Srgb8> for LinearBt709 {
    fn from(value: Srgb8) -> Self {
        Self(value.0.map(crate::srgb8::decode))
    }
}

impl LinearBt709 {
    /// 在线性光下调节亮度，保留超白值。
    pub fn scaled(self, factor: f32) -> Self {
        Self(self.0.map(|v| v * factor))
    }
    /// 只在进入合成域时预乘一次。
    pub const fn with_alpha(self, alpha: f32) -> PremulLinearBt709 {
        let [r, g, b] = self.0;
        PremulLinearBt709([r * alpha, g * alpha, b * alpha, alpha])
    }
}

/// 预乘透明度的显示线性 BT.709。场景提交时检查有限性及透明度范围。
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PremulLinearBt709([f32; 4]);

impl PremulLinearBt709 {
    /// 不透明参考白。
    pub const WHITE: Self = Self([1.; 4]);
    /// 全透明黑。
    pub const TRANSPARENT: Self = Self([0.; 4]);
    /// 从直通线性 BT.709 和线性透明度构造。
    pub const fn linear(r: f32, g: f32, b: f32, a: f32) -> Self {
        LinearBt709([r, g, b]).with_alpha(a)
    }
    /// 从直通 sRGB 字节和线性透明度字节构造。
    pub fn srgb8(r: u8, g: u8, b: u8, a: u8) -> Self {
        LinearBt709::from(Srgb8([r, g, b])).with_alpha(a as f32 / 255.)
    }
    /// 缩放预乘颜色和透明度。
    pub fn opacity(self, factor: f32) -> Self {
        Self(self.0.map(|v| v * factor))
    }
    /// 供 GPU 上传，顺序为预乘线性 RGBA。
    pub const fn to_array(self) -> [f32; 4] {
        self.0
    }
    /// RGB 允许超出 SDR，但须能存入有限的半精度分量。
    pub fn valid(self) -> bool {
        (0.0..=1.0).contains(&self.0[3]) && self.0[..3].iter().all(|v| v.abs() <= 65504.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn decode_before_shading_and_premultiplication() {
        let rgb = LinearBt709::from(Srgb8([128, 255, 0])).scaled(2.);
        let c = rgb.with_alpha(0.5);
        assert!((c.to_array()[0] - 0.2158605).abs() < 1e-6);
        assert_eq!(c.to_array()[1..], [1., 0., 0.5]);
        assert!(rgb.with_alpha(1.).valid());
        assert!(!rgb.with_alpha(f32::NAN).valid());
        assert_eq!(c.opacity(0.), PremulLinearBt709::TRANSPARENT);
    }
}
