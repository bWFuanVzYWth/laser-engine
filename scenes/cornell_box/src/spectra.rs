//! Cornell 材质反射率依次为白墙、红墙、绿墙和灯面。
//! https://bowers.cornell.edu/computer-graphics/data

// 已逐项核对 Cornell §2 的 76 组反射率。原列序白、绿、红，GPU 材质索引重排为白、红、绿；灯面 0.78 是 §3 的常量近似。
const REFLECTANCE: [[f32; 4]; 76] = [
    [0.343, 0.04, 0.092, 0.78],  // 400 nm
    [0.445, 0.046, 0.096, 0.78], // 404 nm
    [0.551, 0.048, 0.098, 0.78], // 408 nm
    [0.624, 0.053, 0.097, 0.78], // 412 nm
    [0.665, 0.049, 0.098, 0.78], // 416 nm
    [0.687, 0.05, 0.095, 0.78],  // 420 nm
    [0.708, 0.053, 0.095, 0.78], // 424 nm
    [0.723, 0.055, 0.097, 0.78], // 428 nm
    [0.715, 0.057, 0.095, 0.78], // 432 nm
    [0.71, 0.056, 0.094, 0.78],  // 436 nm
    [0.745, 0.059, 0.097, 0.78], // 440 nm
    [0.758, 0.057, 0.098, 0.78], // 444 nm
    [0.739, 0.061, 0.096, 0.78], // 448 nm
    [0.767, 0.061, 0.101, 0.78], // 452 nm
    [0.777, 0.06, 0.103, 0.78],  // 456 nm
    [0.765, 0.062, 0.104, 0.78], // 460 nm
    [0.751, 0.062, 0.107, 0.78], // 464 nm
    [0.745, 0.062, 0.109, 0.78], // 468 nm
    [0.748, 0.061, 0.112, 0.78], // 472 nm
    [0.729, 0.062, 0.115, 0.78], // 476 nm
    [0.745, 0.06, 0.125, 0.78],  // 480 nm
    [0.757, 0.059, 0.14, 0.78],  // 484 nm
    [0.753, 0.057, 0.16, 0.78],  // 488 nm
    [0.75, 0.058, 0.187, 0.78],  // 492 nm
    [0.746, 0.058, 0.229, 0.78], // 496 nm
    [0.747, 0.058, 0.285, 0.78], // 500 nm
    [0.735, 0.056, 0.343, 0.78], // 504 nm
    [0.732, 0.055, 0.39, 0.78],  // 508 nm
    [0.739, 0.056, 0.435, 0.78], // 512 nm
    [0.734, 0.059, 0.464, 0.78], // 516 nm
    [0.725, 0.057, 0.472, 0.78], // 520 nm
    [0.721, 0.055, 0.476, 0.78], // 524 nm
    [0.733, 0.059, 0.481, 0.78], // 528 nm
    [0.725, 0.059, 0.462, 0.78], // 532 nm
    [0.732, 0.058, 0.447, 0.78], // 536 nm
    [0.743, 0.059, 0.441, 0.78], // 540 nm
    [0.744, 0.061, 0.426, 0.78], // 544 nm
    [0.748, 0.061, 0.406, 0.78], // 548 nm
    [0.728, 0.063, 0.373, 0.78], // 552 nm
    [0.716, 0.063, 0.347, 0.78], // 556 nm
    [0.733, 0.067, 0.337, 0.78], // 560 nm
    [0.726, 0.068, 0.314, 0.78], // 564 nm
    [0.713, 0.072, 0.285, 0.78], // 568 nm
    [0.74, 0.08, 0.277, 0.78],   // 572 nm
    [0.754, 0.09, 0.266, 0.78],  // 576 nm
    [0.764, 0.099, 0.25, 0.78],  // 580 nm
    [0.752, 0.124, 0.23, 0.78],  // 584 nm
    [0.736, 0.154, 0.207, 0.78], // 588 nm
    [0.734, 0.192, 0.186, 0.78], // 592 nm
    [0.741, 0.255, 0.171, 0.78], // 596 nm
    [0.74, 0.287, 0.16, 0.78],   // 600 nm
    [0.732, 0.349, 0.148, 0.78], // 604 nm
    [0.745, 0.402, 0.141, 0.78], // 608 nm
    [0.755, 0.443, 0.136, 0.78], // 612 nm
    [0.751, 0.487, 0.13, 0.78],  // 616 nm
    [0.744, 0.513, 0.126, 0.78], // 620 nm
    [0.731, 0.558, 0.123, 0.78], // 624 nm
    [0.733, 0.584, 0.121, 0.78], // 628 nm
    [0.744, 0.62, 0.122, 0.78],  // 632 nm
    [0.731, 0.606, 0.119, 0.78], // 636 nm
    [0.712, 0.609, 0.114, 0.78], // 640 nm
    [0.708, 0.651, 0.115, 0.78], // 644 nm
    [0.729, 0.612, 0.117, 0.78], // 648 nm
    [0.73, 0.61, 0.117, 0.78],   // 652 nm
    [0.727, 0.65, 0.118, 0.78],  // 656 nm
    [0.707, 0.638, 0.12, 0.78],  // 660 nm
    [0.703, 0.627, 0.122, 0.78], // 664 nm
    [0.729, 0.62, 0.128, 0.78],  // 668 nm
    [0.75, 0.63, 0.132, 0.78],   // 672 nm
    [0.76, 0.628, 0.139, 0.78],  // 676 nm
    [0.751, 0.642, 0.144, 0.78], // 680 nm
    [0.739, 0.639, 0.146, 0.78], // 684 nm
    [0.724, 0.657, 0.15, 0.78],  // 688 nm
    [0.73, 0.639, 0.152, 0.78],  // 692 nm
    [0.74, 0.635, 0.157, 0.78],  // 696 nm
    [0.737, 0.642, 0.159, 0.78], // 700 nm
];

/// 每行打包该波长的材质反射率和 CIE 配色函数，供 GPU 连续插值。
pub static SAMPLES: [[[f32; 4]; 2]; 301] = {
    let mut samples = [[[0.0; 4]; 2]; 301];
    let mut i: usize = 0;
    while i < samples.len() {
        let lo = i / 4;
        let hi = i.div_ceil(4);
        let t = (i % 4) as f32 * 0.25;
        let mut c = 0;
        while c < 4 {
            let a = REFLECTANCE[lo][c];
            samples[i][0][c] = a + t * (REFLECTANCE[hi][c] - a);
            c += 1;
        }
        let [x, y, z] = color::CIE_1931_2_DEG[400 - 360 + i];
        samples[i][1] = [x as f32, y as f32, z as f32, 0.0];
        i += 1;
    }
    samples
};

/// 灯具在 400、500、600、700 nm 的相对发射值。
pub const EMISSION: [f32; 4] = [0.0, 8.0, 15.6, 18.4];

/// 在当前 Cornell 灯谱下匹配灯面与一次漫反射的线性 BT.709 三刺激值。
pub fn rgb_materials() -> [[[f32; 4]; 2]; 4] {
    project_materials(EMISSION)
}

/// 用固定等能白光标定反射率，Cornell 灯只用于计算发射 RGB。
pub fn independent_rgb_materials() -> [[[f32; 4]; 2]; 4] {
    project_materials([1.0; 4])
}

// P 为 CIE 积分到线性 BT.709 的投影。以参考光 E 计算 P(Eρ)/P(E)，逐通道匹配一次反射。
// 多次有色反射涉及反射谱连乘，投影到 RGB 后一般无法保持该乘积。
// Y 使用 PBRT 的全可见域积分，截取 Cornell 波段后单位等能谱的 Y 略小于 1。
// https://github.com/mmp/pbrt-v4/blob/5f7a606/src/pbrt/util/spectrum.h
fn project_materials(illuminant: [f32; 4]) -> [[[f32; 4]; 2]; 4] {
    // 前四项积累参考光谱乘材质反射率，第 5 项为参考白板，第 6 项为独立的场景灯。
    let mut xyz = [[0.0_f64; 3]; 6];
    for (nm, rows) in SAMPLES.windows(2).enumerate() {
        let band = nm / 100;
        // 每个 1 nm 区间内三个因子均为线性函数，Simpson 对三次乘积精确。
        for (t, weight) in [(0.0, 1.0), (0.5, 4.0), (1.0, 1.0)] {
            let lerp = |a: f32, b: f32, u: f64| f64::from(a) + u * (f64::from(b) - f64::from(a));
            let u = ((nm % 100) as f64 + t) / 100.0;
            let reference = lerp(illuminant[band], illuminant[band + 1], u);
            for (material, sum) in xyz.iter_mut().enumerate() {
                let power = match material {
                    4 => reference,
                    5 => lerp(EMISSION[band], EMISSION[band + 1], u),
                    m => reference * lerp(rows[0][0][m], rows[1][0][m], t),
                };
                for (channel, value) in sum.iter_mut().enumerate() {
                    *value += weight * power * lerp(rows[0][1][channel], rows[1][1][channel], t)
                        / (6.0 * 106.856895);
                }
            }
        }
    }
    let rgb = xyz.map(|[x, y, z]| {
        [
            3.24097 * x - 1.53738 * y - 0.49861 * z,
            -0.96924 * x + 1.87597 * y + 0.04156 * z,
            0.05563 * x - 0.20398 * y + 1.05697 * z,
        ]
    });
    let mut materials = [[[0.0; 4]; 2]; 4];
    for (m, row) in materials.iter_mut().enumerate() {
        for c in 0..3 {
            row[0][c] = (rgb[m][c] / rgb[4][c]) as f32;
        }
    }
    for c in 0..3 {
        materials[super::LIGHT as usize][1][c] = rgb[5][c] as f32;
    }
    materials
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calibrated_rgb_matches_single_reflection_under_cornell_lamp() {
        // 对发布的灯谱、反射率和 CMF 独立积分后的线性 BT.709 参考值。
        // 三种有色通道可捕获红绿列互换、遗漏灯谱或 XYZ 矩阵转置。
        let materials = rgb_materials();
        let light = materials[super::super::LIGHT as usize][1];
        let expected_light = [20.717385, 10.854667, 2.770070];
        let expected_albedo = [
            [0.738619, 0.735410, 0.750589],
            [0.450648, 0.036037, 0.011588],
            [0.118556, 0.382910, 0.023728],
            [0.78, 0.78, 0.78],
        ];
        for (material, expected) in materials.iter().zip(expected_albedo) {
            for c in 0..3 {
                let exitance = light[c] * material[0][c];
                assert!((exitance - expected_light[c] * expected[c]).abs() < 0.00002);
            }
        }
        let independent = independent_rgb_materials();
        assert_eq!(independent[super::super::LIGHT as usize][1], light);
        for c in 0..3 {
            assert!((light[c] - expected_light[c]).abs() < 0.00001);
            assert!((independent[super::super::LIGHT as usize][0][c] - 0.78).abs() < 1e-6);
        }
    }
}
