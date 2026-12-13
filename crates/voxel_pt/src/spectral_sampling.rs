//! 上传一行 RGBA32F 光谱查找表。着色器按 1024 个纹素归一化坐标。
pub(crate) const WIDTH: usize = 1024;
// 纯水吸收系数 a(λ)，单位 m⁻¹，360..=830 nm，步长 5 nm。来源与取样见 STAGES.md。
// 与 hwss.slang 共用第 0 行，保留 0..=470 的 CIE/D65 数据。
const WATER_START: usize = 512;
#[rustfmt::skip]
const WATER_ABSORPTION: [f32; 95] = [
    0.00106, 0.001205, 0.00124, 0.00131, 0.00143, 0.00153, 0.0017, 0.001905, 0.00222, 0.002525,
    0.00266, 0.00284, 0.00312, 0.003375, 0.00376, 0.004295, 0.00522, 0.006585, 0.00808, 0.0087,
    0.00909, 0.00967, 0.0103, 0.01119, 0.01214, 0.01315, 0.0146, 0.01711, 0.02073, 0.02546,
    0.033, 0.037795, 0.03917, 0.040525, 0.04242, 0.044885, 0.04754, 0.05132, 0.05629, 0.0596,
    0.0619, 0.0642, 0.0695, 0.0772, 0.0896, 0.11, 0.1351, 0.1672, 0.2224, 0.2577,
    0.2644, 0.2678, 0.2755, 0.2834, 0.2916, 0.3012, 0.3108, 0.325, 0.34, 0.371,
    0.41, 0.429, 0.439, 0.448, 0.465, 0.486, 0.516, 0.559, 0.624, 0.704,
    0.827, 1.007, 1.231, 1.489, 1.97, 2.51, 2.78, 2.83, 2.85, 2.88,
    2.86, 2.86, 2.82, 2.76, 2.69, 2.59, 2.47, 2.36, 2.25, 2.2,
    2.19, 2.23, 2.34, 2.61, 3.22,
];

pub(crate) fn lookup(observer: &[[f32; 4]]) -> Vec<[f32; 4]> {
    let mut texels = vec![[0.; 4]; WIDTH];
    texels[..471].copy_from_slice(&observer[..471]);
    for (texel, sigma) in texels[WATER_START..].iter_mut().zip(WATER_ABSORPTION) {
        texel[0] = sigma;
    }
    texels
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn measured_water_shares_the_observer_row_without_overwriting_it() {
        let sensor = crate::sensor::observer_table();
        let t = lookup(&sensor);
        assert_eq!(&t[..471], &sensor[..471]);
        assert!(
            WATER_ABSORPTION
                .iter()
                .all(|&sigma| sigma.is_finite() && sigma > 0.)
        );
        for (nm, sigma) in [
            (360, 0.00106),
            (470, 0.0103),
            (550, 0.05629),
            (630, 0.2916),
            (725, 1.489),
            (730, 1.97),
            (830, 3.22),
        ] {
            assert_eq!(t[512 + (nm - 360) / 5][0], sigma);
        }
    }
}
