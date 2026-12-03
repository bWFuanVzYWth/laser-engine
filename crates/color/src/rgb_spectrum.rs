// SPDX-License-Identifier: GPL-3.0-only AND Apache-2.0 AND BSD-3-Clause
//! Jakob/Hanika sigmoid 多项式重建，查询方式移植自 RoboCute。
//! 输入是线性 Rec.2020/D65，不是 sRGB 编码值。数据来源和再生成步骤见 data/README.md。
//! RGB 不能唯一确定真实光谱；本模型选择平滑的有界反射率 metamer。
use super::spectrum::cie_sample;

/// 每个最大通道分区的三个轴均为 64。
pub const RESOLUTION: usize = 64;
/// GPU 图集：三个最大通道分区沿 x 排列，分区内 x 连续。
pub const TEXTURE_EXTENT: [u32; 3] = [192, 64, 64];
/// 原作者重新生成的 little-endian RGB 多项式系数；不含 SPEC header。
pub const COEFFICIENT_SHA256: &str =
    "89070e5a1bf684778329900c137c330647cac5071502effca8c940eae5e3e0ea";
const COEFFICIENTS: &[u8; 3 * 64 * 64 * 64 * 3 * 4] = include_bytes!("../data/rec2020.f32le");
const D65: &[u8; 48 * 4] = include_bytes!("../data/d65_normalized.f32le");

/// 重建输入错误；不静默裁剪 RGB 或修复无效波长。
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// 反射率的 RGB 不在有限单位区间。
    #[error("reflectance RGB must be finite and within [0,1]")]
    Reflectance,
    /// 辐射／系数 RGB 不是有限非负值，或重建强度超出 f32 支持范围。
    #[error("unbounded RGB must be finite, nonnegative and representable after scaling")]
    Intensity,
    /// 三个波长必须在可见域内。
    #[error("wavelengths must be finite and within [360,830] nm")]
    Wavelength,
}

/// 一条路径使用的三个固定波长，均为 360..=830 nm；通道表示波长而非 RGB 原色。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wavelengths([f32; 3]);
impl Wavelengths {
    /// 校验波长包；重建和 OpenPBR 的所有路径状态须使用同一包。
    pub fn new(nm: [f32; 3]) -> Result<Self, Error> {
        if nm.iter().all(|x| (360.0..=830.0).contains(x)) {
            Ok(Self(nm))
        } else {
            Err(Error::Wavelength)
        }
    }
    /// 保持采样顺序返回 nm。
    pub const fn to_array(self) -> [f32; 3] {
        self.0
    }
}
/// 三系数 sigmoid 二次多项式，定义域为 360..=830 nm，反射率属于 [0,1]。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reflectance {
    coefficients: [f32; 3],
}
impl Reflectance {
    /// 返回 a,b,c，求值变量是 nm：sigmoid(a*lambda²+b*lambda+c)。
    pub const fn coefficients(self) -> [f32; 3] {
        self.coefficients
    }
    /// 单波长反射率；可见域外或非有限波长返回零。
    pub fn sample(self, nm: f32) -> f32 {
        if !(360.0..=830.0).contains(&nm) {
            return 0.;
        }
        let [a, b, c] = self.coefficients;
        let x = a.mul_add(nm, b).mul_add(nm, c);
        0.5f32.mul_add(x / (x * x + 1.).sqrt(), 0.5)
    }
    /// 对同一路径的三波长求值。
    pub fn sample_packet(self, wavelengths: Wavelengths) -> [f32; 3] {
        wavelengths.0.map(|nm| self.sample(nm))
    }
}
/// 非负无界系数的平滑光谱，不乘照明体；可用于吸收系数等材质量。
#[derive(Clone, Copy, Debug)]
pub struct Coefficient {
    shape: Reflectance,
    scale: f32,
}
impl Coefficient {
    /// 在可见域求值；域外为零，单位继承输入 RGB。
    pub fn sample(self, nm: f32) -> f32 {
        self.shape.sample(nm) * self.scale
    }
    /// 对同一路径的三波长求值。
    pub fn sample_packet(self, wavelengths: Wavelengths) -> [f32; 3] {
        wavelengths.0.map(|nm| self.sample(nm))
    }
}
/// Rec.2020 发光 RGB 的谱功率，按原实现乘归一化 D65；与无界材质系数不同。
#[derive(Clone, Copy, Debug)]
pub struct Emission(Coefficient);
impl Emission {
    /// 在可见域求值归一化谱功率；域外为零。
    pub fn sample(self, nm: f32) -> f32 {
        self.0.sample(nm) * d65_normalized(nm)
    }
    /// 对同一路径的三波长求值。
    pub fn sample_packet(self, wavelengths: Wavelengths) -> [f32; 3] {
        wavelengths.0.map(|nm| self.sample(nm))
    }
}
fn inverse_smoothstep(y: f32) -> f32 {
    0.5 - ((1. - 2. * y).clamp(-1., 1.).asin() / 3.).sin()
}
fn texel(group: usize, x: usize, y: usize, z: usize) -> [f32; 3] {
    let at = (((group * RESOLUTION + z) * RESOLUTION + y) * RESOLUTION + x) * 12;
    std::array::from_fn(|c| {
        f32::from_le_bytes(
            COEFFICIENTS[at + c * 4..at + c * 4 + 4]
                .try_into()
                .expect("fixed coefficient stride"),
        )
    })
}
/// 从线性 Rec.2020 单位区间 RGB 重建反射率，不乘 D65。
/// 与 RoboCute 相同：最大通道分区、双 inverse-smoothstep z、三线性系数插值。
/// 对无色输入使用解析常量谱，避免黑白奇点和 LUT 的端点色偏。
pub fn reflectance(rgb: [f32; 3]) -> Result<Reflectance, Error> {
    if !rgb.iter().all(|x| (0.0..=1.0).contains(x)) {
        return Err(Error::Reflectance);
    }
    if rgb[0] == rgb[1] && rgb[1] == rgb[2] {
        let v = rgb[0];
        let c = if v == 0. {
            -8192.
        } else if v == 1. {
            8192.
        } else {
            (v - 0.5) / (v * (1. - v)).sqrt()
        };
        return Ok(Reflectance {
            coefficients: [0., 0., c.clamp(-8192., 8192.)],
        });
    }
    let [r, g, b] = rgb;
    let group = if r > g {
        if r > b { 0 } else { 2 }
    } else if g > b {
        1
    } else {
        2
    };
    let z = rgb[group].max(1e-6);
    let p = [
        rgb[(group + 1) % 3] / z,
        rgb[(group + 2) % 3] / z,
        inverse_smoothstep(inverse_smoothstep(z)),
    ]
    .map(|v| v * (RESOLUTION - 1) as f32);
    let left = p.map(|x| (x as usize).min(RESOLUTION - 2));
    let weight = std::array::from_fn::<_, 3, _>(|i| p[i] - left[i] as f32);
    let mut coefficients = [0.; 3];
    for dz in 0..2 {
        for dy in 0..2 {
            for dx in 0..2 {
                let k = [dx, dy, dz]
                    .iter()
                    .enumerate()
                    .map(|(i, &d)| if d == 0 { 1. - weight[i] } else { weight[i] })
                    .product::<f32>();
                let value = texel(group, left[0] + dx, left[1] + dy, left[2] + dz);
                for i in 0..3 {
                    coefficients[i] += k * value[i];
                }
            }
        }
    }
    Ok(Reflectance { coefficients })
}
/// 重建无界非负材质系数；不乘 D65，不能当作辐射功率积分回 RGB。
pub fn coefficient(rgb: [f32; 3]) -> Result<Coefficient, Error> {
    if !rgb.iter().all(|x| x.is_finite() && *x >= 0.) {
        return Err(Error::Intensity);
    }
    let scale = 2. * rgb.into_iter().fold(1e-4, f32::max);
    if !scale.is_finite() || scale > f32::MAX * 0.5 {
        return Err(Error::Intensity);
    }
    Ok(Coefficient {
        shape: reflectance(rgb.map(|v| v / scale)).map_err(|_| Error::Intensity)?,
        scale,
    })
}
/// 重建发光谱：最大 RGB 的两倍归一化后查表，再乘回强度与归一化 D65。
pub fn emission(rgb: [f32; 3]) -> Result<Emission, Error> {
    coefficient(rgb).map(Emission)
}
/// 与 RoboCute 相同的 48 点、10 nm D65 硬件线性插值；域外为零。
pub fn d65_normalized(nm: f32) -> f32 {
    if !(360.0..=830.0).contains(&nm) {
        return 0.;
    }
    let p = (nm - 360.) / 10.;
    let a = (p as usize).min(46);
    let t = p - a as f32;
    let read =
        |i: usize| f32::from_le_bytes(D65[i * 4..i * 4 + 4].try_into().expect("fixed D65 stride"));
    read(a) + (read(a + 1) - read(a)) * t
}
/// 构造图集上传数据，RGBA32F 保留系数精度；只在资源创建时分配。
/// 分区内 x 连续，三个分区不能改成简单拼接的深度 slabs。
pub fn texture_texels() -> Vec<[f32; 4]> {
    let mut output = Vec::with_capacity(192 * 64 * 64);
    for z in 0..64 {
        for y in 0..64 {
            for group in 0..3 {
                for x in 0..64 {
                    let [a, b, c] = texel(group, x, y, z);
                    output.push([a, b, c, 0.]);
                }
            }
        }
    }
    output
}
/// 归一化 D65 纹理的 48 个 little-endian f32 样本；宽 48、高 1。
pub const fn d65_texture_bytes() -> &'static [u8] {
    D65
}

/// 将谱功率按 CIE 1931 2°、1 nm 梯形积分归一化为 XYZ，供离线比较与验证。
pub fn integrate_emission_xyz(spectrum: impl Fn(f32) -> f32) -> [f64; 3] {
    let mut xyz = [0.; 3];
    let mut normalization = 0.;
    for i in 0..=470 {
        let nm = 360. + i as f64;
        let cie = cie_sample(nm);
        let w = if i == 0 || i == 470 { 0.5 } else { 1. };
        let power = f64::from(spectrum(nm as f32));
        for c in 0..3 {
            xyz[c] += w * power * cie[c];
        }
        normalization += w * cie[1];
    }
    xyz.map(|x| x / normalization)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn table_hash_layout_and_partition_edges_match_packed_source() {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(COEFFICIENTS)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        assert_eq!(digest, COEFFICIENT_SHA256);
        let texture = texture_texels();
        assert_eq!(texture.len(), 192 * 64 * 64);
        for group in 0..3 {
            for [x, y, z] in [[0, 0, 0], [63, 63, 63], [7, 23, 41]] {
                assert_eq!(
                    texture[(z * 64 + y) * 192 + group * 64 + x][..3],
                    texel(group, x, y, z)
                );
            }
        }
    }
    #[test]
    fn neutral_reflectance_is_constant_and_black_emission_is_exactly_zero() {
        for v in [0., 0.001, 0.18, 0.5, 0.999, 1.] {
            let r = reflectance([v; 3]).unwrap();
            for nm in [360., 450., 550., 650., 830.] {
                assert!((r.sample(nm) - v).abs() < 1e-7);
            }
        }
        for nm in [360., 550., 830.] {
            assert_eq!(emission([0.; 3]).unwrap().sample(nm), 0.);
        }
        assert!(reflectance([f32::NAN, 0., 0.]).is_err());
        assert!(coefficient([f32::MAX; 3]).is_err());
        assert!(Wavelengths::new([359., 550., 650.]).is_err());
    }
    #[test]
    fn rec709_gamut_reflectance_roundtrips_through_rec2020_d65() {
        let colors = [
            [0.18; 3],
            [0.7, 0.1, 0.02],
            [0.02, 0.65, 0.1],
            [0.01, 0.05, 0.8],
            [0.2, 0.4, 0.7],
            [0.7, 0.6, 0.1],
        ];
        for rgb in colors {
            let [r, g, b] = rgb;
            let rec2020 = [
                0.6274039 * r + 0.32928303 * g + 0.043313067 * b,
                0.06909729 * r + 0.9195404 * g + 0.011362316 * b,
                0.01639144 * r + 0.08801331 * g + 0.89559525 * b,
            ];
            let shape = reflectance(rec2020).unwrap();
            let xyz = integrate_emission_xyz(|nm| shape.sample(nm) * d65_normalized(nm));
            let reconstructed = crate::spectrum::xyz_to_linear_srgb(xyz);
            for c in 0..3 {
                assert!(
                    (reconstructed[c] - f64::from(rgb[c])).abs() < 0.012,
                    "{rgb:?} -> {reconstructed:?}"
                );
            }
            for nm in 360..=830 {
                assert!((0.0..=1.0).contains(&shape.sample(nm as f32)));
            }
        }
    }
    #[test]
    fn emission_scales_linearly_and_differs_from_absorption_coefficients() {
        let a = emission([0.4, 1., 0.2]).unwrap();
        let b = emission([4., 10., 2.]).unwrap();
        let c = coefficient([0.4, 1., 0.2]).unwrap();
        for nm in [400., 510., 650., 800.] {
            assert!((b.sample(nm) - 10. * a.sample(nm)).abs() < 2e-5);
            assert!((a.sample(nm) - c.sample(nm) * d65_normalized(nm)).abs() < 1e-6);
        }
    }
}
