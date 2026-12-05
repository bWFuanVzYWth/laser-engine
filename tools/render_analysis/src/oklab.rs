//! 固定曝光下的原始浮点图像感知误差；不截负值，不执行色调映射。
use crate::{Image, Result};

/// 线性 BT.709/sRGB、D65、参考白 Y=1；有符号立方根保留蒙特卡洛负通道。
/// 公式来源：https://bottosson.github.io/posts/oklab/ （2021-01-25 矩阵）。
pub fn from_linear_srgb([r, g, b]: [f64; 3]) -> [f64; 3] {
    let l = (0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b).cbrt();
    let m = (0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b).cbrt();
    let s = (0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b).cbrt();
    [
        0.2104542553 * l + 0.7936177850 * m - 0.0040720468 * s,
        1.9779984951 * l - 2.4285922050 * m + 0.4505937099 * s,
        0.0259040371 * l + 0.7827717662 * m - 0.8086757660 * s,
    ]
}

/// 色度误差使用 a/b 向量，包含色相与彩度；不把它解释为无参考的纯随机噪声。
pub struct Report {
    pub rgb_rmse: f64,
    pub lightness_rmse: f64,
    pub chroma_rmse: f64,
    pub chroma_bias: [f64; 2],
    pub chroma_p95: f64,
    pub chroma_p99: f64,
    pub dark_pixels: usize,
    pub dark_rgb_rmse: Option<f64>,
    pub dark_chroma_rmse: Option<f64>,
}

/// 独立重复实验之间的逐像素标准差，去除共同图案但保留随机空间噪声。
pub struct NoiseReport {
    pub frames: usize,
    pub rgb_sigma: f64,
    pub lightness_sigma: f64,
    pub chroma_sigma: f64,
    pub dark_chroma_sigma: Option<f64>,
}

/// 同一场景和spp的至少两次独立重复，分母用K-1；不是连续时序去噪帧的有效样本数估计。
pub fn noise(
    reference: &Image,
    frames: &[Image],
    exposure: f64,
    dark: [f64; 2],
) -> Result<NoiseReport> {
    if frames.len() < 2 {
        return Err("Oklab noise requires at least two independent images".into());
    }
    compare(reference, reference, exposure, dark)?;
    let n = reference.pixels.len();
    let mut mean = vec![[0.; 6]; n];
    let mut m2 = vec![[0.; 6]; n];
    for (k, image) in frames.iter().enumerate() {
        crate::validate(image)?;
        if (image.width, image.height) != (reference.width, reference.height) {
            return Err("noise extent mismatch".into());
        }
        for (i, pixel) in image.pixels.iter().enumerate() {
            let rgb = pixel.map(f64::from);
            let lab = from_linear_srgb(rgb.map(|v| v * exposure));
            for (j, value) in rgb.into_iter().chain(lab).enumerate() {
                let delta = value - mean[i][j];
                mean[i][j] += delta / (k + 1) as f64;
                m2[i][j] += delta * (value - mean[i][j]);
            }
        }
    }
    let mut total = [0.; 3];
    let mut dark_sum = 0.;
    let mut dark_count = 0;
    for (i, value) in m2.iter().enumerate() {
        total[0] += (value[0] + value[1] + value[2]) / 3.;
        total[1] += value[3];
        total[2] += value[4] + value[5];
        let [r, g, b] = reference.pixels[i].map(f64::from);
        if (dark[0]..dark[1]).contains(&(exposure * (0.2126 * r + 0.7152 * g + 0.0722 * b))) {
            dark_sum += value[4] + value[5];
            dark_count += 1;
        }
    }
    let denominator = (frames.len() - 1) as f64;
    Ok(NoiseReport {
        frames: frames.len(),
        rgb_sigma: (total[0] / (n as f64 * denominator)).sqrt(),
        lightness_sigma: (total[1] / (n as f64 * denominator)).sqrt(),
        chroma_sigma: (total[2] / (n as f64 * denominator)).sqrt(),
        dark_chroma_sigma: (dark_count > 0)
            .then(|| (dark_sum / (dark_count as f64 * denominator)).sqrt()),
    })
}

/// 同尺寸线性 BT.709 图像；两图共用正曝光，暗部由参考图曝光后 Y 的半开区间确定。
pub fn compare(
    reference: &Image,
    candidate: &Image,
    exposure: f64,
    dark: [f64; 2],
) -> Result<Report> {
    crate::validate(reference)?;
    crate::validate(candidate)?;
    if (reference.width, reference.height) != (candidate.width, candidate.height)
        || !exposure.is_finite()
        || exposure <= 0.
        || dark.iter().any(|v| !v.is_finite())
        || dark[0] < 0.
        || dark[1] <= dark[0]
    {
        return Err("invalid Oklab extent, exposure or dark range".into());
    }
    let mut squared = [0.; 3];
    let mut bias = [0.; 2];
    let mut dark_squared = [0.; 2];
    let mut dark_pixels = 0;
    let mut errors = Vec::with_capacity(reference.pixels.len());
    for (r, c) in reference.pixels.iter().zip(&candidate.pixels) {
        let rgb = (0..3)
            .map(|i| (f64::from(c[i]) - f64::from(r[i])).powi(2))
            .sum::<f64>()
            / 3.;
        let a = from_linear_srgb(r.map(|v| f64::from(v) * exposure));
        let b = from_linear_srgb(c.map(|v| f64::from(v) * exposure));
        let d: [f64; 3] = std::array::from_fn(|i| b[i] - a[i]);
        let chroma = d[1].powi(2) + d[2].powi(2);
        squared[0] += rgb;
        squared[1] += d[0].powi(2);
        squared[2] += chroma;
        bias[0] += d[1];
        bias[1] += d[2];
        errors.push(chroma.sqrt());
        let y = exposure
            * (0.2126 * f64::from(r[0]) + 0.7152 * f64::from(r[1]) + 0.0722 * f64::from(r[2]));
        if (dark[0]..dark[1]).contains(&y) {
            dark_pixels += 1;
            dark_squared[0] += rgb;
            dark_squared[1] += chroma;
        }
    }
    let n = reference.pixels.len() as f64;
    errors.sort_by(f64::total_cmp);
    Ok(Report {
        rgb_rmse: (squared[0] / n).sqrt(),
        lightness_rmse: (squared[1] / n).sqrt(),
        chroma_rmse: (squared[2] / n).sqrt(),
        chroma_bias: bias.map(|v| v / n),
        chroma_p95: errors[(errors.len() * 95).div_ceil(100) - 1],
        chroma_p99: errors[(errors.len() * 99).div_ceil(100) - 1],
        dark_pixels,
        dark_rgb_rmse: (dark_pixels > 0).then(|| (dark_squared[0] / dark_pixels as f64).sqrt()),
        dark_chroma_rmse: (dark_pixels > 0).then(|| (dark_squared[1] / dark_pixels as f64).sqrt()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn repeat_noise_uses_sample_variance_and_ignores_fixed_texture() {
        let a = Image {
            width: 1,
            height: 1,
            pixels: vec![[0.02; 3]],
        };
        let b = Image {
            width: 1,
            height: 1,
            pixels: vec![[0.04; 3]],
        };
        let r = noise(
            &a,
            &[
                Image {
                    width: 1,
                    height: 1,
                    pixels: vec![[0.02; 3]],
                },
                b,
            ],
            1.,
            [0., 0.1],
        )
        .unwrap();
        let expected = (0.04_f64.cbrt() - 0.02_f64.cbrt()) / 2_f64.sqrt();
        assert!((r.lightness_sigma - expected).abs() < 1e-7 && r.chroma_sigma < 1e-7);
        let single = Image {
            width: 1,
            height: 1,
            pixels: vec![[0.02; 3]],
        };
        assert!(noise(&a, &[single], 1., [0., 0.1]).is_err());
        let texture = || Image {
            width: 2,
            height: 1,
            pixels: vec![[0.1, 0.6, 0.3], [0.3, 0.2, 0.1]],
        };
        let fixed = noise(&texture(), &[texture(), texture()], 1., [0., 1.]).unwrap();
        assert_eq!(fixed.chroma_sigma, 0.);
    }
    #[test]
    fn canonical_colours_and_signed_cube_root() {
        for (rgb, expected) in [
            ([0.; 3], [0.; 3]),
            ([1.; 3], [1., 0., 0.]),
            ([1., 0., 0.], [0.62795536, 0.22486306, 0.12584630]),
            ([0., 1., 0.], [0.86643961, -0.23388757, 0.17949848]),
            ([0., 0., 1.], [0.45201372, -0.03245698, -0.31152815]),
        ] {
            let actual = from_linear_srgb(rgb);
            for i in 0..3 {
                assert!((actual[i] - expected[i]).abs() < 1e-7);
            }
        }
        let positive = from_linear_srgb([0.2, 0.4, 0.8]);
        let negative = from_linear_srgb([-0.2, -0.4, -0.8]);
        for i in 0..3 {
            assert!((positive[i] + negative[i]).abs() < 1e-14);
        }
    }
    #[test]
    fn neutral_noise_is_lightness_and_wrong_exposure_is_rejected() {
        let r = Image {
            width: 2,
            height: 1,
            pixels: vec![[0.02; 3], [0.5; 3]],
        };
        let c = Image {
            width: 2,
            height: 1,
            pixels: vec![[0.04; 3], [0.7; 3]],
        };
        let s = compare(&r, &c, 1., [0.001, 0.1]).unwrap();
        assert!(s.lightness_rmse > 0.02 && s.chroma_rmse < 1e-7 && s.dark_pixels == 1);
        assert!(compare(&r, &c, 0., [0., 0.1]).is_err());
        assert!(compare(&r, &r, 1., [0.001, 0.1]).unwrap().chroma_rmse == 0.);
    }
}
