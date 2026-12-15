//! 场景与显示颜色。显示域用 BT.709 原色、D65 白点，1.0 为 SDR 参考白。透明度始终线性。

/// 未预乘的 sRGB 编码 RGB，供调色板、图片和外部输入使用。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Srgb8(pub [u8; 3]);

/// 未预乘的显示线性 RGB。允许高光和超出色域的分量。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplayLinearBt709(pub [f32; 3]);
/// 兼容现有 UI 调用，始终指显示参考色。
pub use DisplayLinearBt709 as LinearBt709;

/// 场景线性 BT.709。进入 UI 前须显式经过显示变换。
///
/// ```compile_fail
/// use color::{SceneLinearBt709, DisplayLinearBt709};
/// let ui:DisplayLinearBt709 = SceneLinearBt709([1.;3]).into();
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(transparent)]
pub struct SceneLinearBt709(pub [f32; 3]);

/// 场景线性 BT.2020，供重建输出使用。
#[derive(Clone, Copy, Debug, PartialEq)]
#[repr(transparent)]
pub struct SceneLinearBt2020(pub [f32; 3]);

impl From<SceneLinearBt2020> for SceneLinearBt709 {
    fn from(SceneLinearBt2020([r, g, b]): SceneLinearBt2020) -> Self {
        Self([
            1.660491002 * r - 0.587641139 * g - 0.072849863 * b,
            -0.124550475 * r + 1.132899897 * g - 0.008349422 * b,
            -0.018150763 * r - 0.100578898 * g + 1.118729661 * b,
        ])
    }
}

macro_rules! fraction {
    ($name:ident,$doc:literal) => {
        #[doc=$doc]
        #[derive(Clone, Copy, Debug, PartialEq)]
        #[repr(transparent)]
        pub struct $name(f32);
        impl $name {
            /// 接受有限的闭区间 [0, 1] 数值。
            pub fn new(value: f32) -> Option<Self> {
                (0.0..=1.0).contains(&value).then_some(Self(value))
            }
            /// 取出无量纲标量。
            pub const fn get(self) -> f32 {
                self.0
            }
        }
    };
}
fraction!(Coverage, "几何覆盖面积占滤波区域的比例。");
fraction!(Opacity, "图元在已覆盖区域内的不透明度。");
fraction!(Transmittance, "标量透射率，表示透过该层的背景比例。");

impl Opacity {
    /// 已覆盖区域内剩余的背景比例。
    pub const fn transmittance(self) -> Transmittance {
        Transmittance(1. - self.0)
    }
    /// 均匀背景下的面积平均不透明度。多层相交须先按可见区域分解。
    pub const fn covered(self, coverage: Coverage) -> Self {
        Self(self.0 * coverage.0)
    }
}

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
        self.with_opacity(Opacity(alpha))
    }
    /// 接受已校验的不透明度，几何覆盖由光栅器计算。
    ///
    /// ```compile_fail
    /// use color::{DisplayLinearBt709,Coverage};
    /// DisplayLinearBt709([1.;3]).with_opacity(Coverage::new(0.5).unwrap());
    /// ```
    pub const fn with_opacity(self, opacity: Opacity) -> PremulLinearBt709 {
        let alpha = opacity.get();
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
    /// 返回材质不透明度。旧式浮点构造入口的越界值在这里返回 None。
    pub fn material_opacity(self) -> Option<Opacity> {
        Opacity::new(self.0[3])
    }
    /// 供 GPU 上传，顺序为预乘线性 RGBA。
    pub const fn to_array(self) -> [f32; 4] {
        self.0
    }
    /// RGB 允许超出 SDR，但须能存入有限的半精度分量。
    pub fn valid(self) -> bool {
        self.material_opacity().is_some() && self.0[..3].iter().all(|v| v.abs() <= 65504.)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn units_and_domains() {
        let opacity = Opacity::new(0.75).unwrap();
        assert_eq!(
            opacity
                .covered(Coverage::new(0.5).unwrap())
                .transmittance()
                .get(),
            0.625
        );
        assert!(Coverage::new(f32::NAN).is_none());
        assert!(Opacity::new(-1.).is_none());
        assert!(Transmittance::new(1.1).is_none());
        assert!(SceneLinearBt709::from(SceneLinearBt2020([0., 2., 0.])).0[0] < 0.);
    }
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
