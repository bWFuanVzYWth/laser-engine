// SPDX-License-Identifier: Apache-2.0
// Copyright Contributors to the ACES Project.
// 由 aces-core/lib/Lib.Academy.OutputTransform.ctl 的初始化过程移植。
// https://github.com/ampas/aces-core/blob/main/lib/Lib.Academy.OutputTransform.ctl
// 默认输出为 100 nit Rec.709，此时归一化峰值与峰值明度分别为 1 和 100。
use glam::{Mat3, Vec3, vec3};
use std::{fmt::Write, path::Path};

const AP1: [[f32; 2]; 4] = [
    [0.713, 0.293],
    [0.165, 0.830],
    [0.128, 0.044],
    [0.32168, 0.33767],
];
const REC709: [[f32; 2]; 4] = [[0.64, 0.33], [0.30, 0.60], [0.15, 0.06], [0.3127, 0.329]];
const CAM16: [[f32; 2]; 4] = [
    [0.8336, 0.1735],
    [2.3854, -1.4659],
    [0.087, -0.125],
    [0.333, 0.333],
];
const CORNERS: [Vec3; 6] = [
    Vec3::X,
    vec3(1., 1., 0.),
    Vec3::Y,
    vec3(0., 1., 1.),
    Vec3::Z,
    vec3(1., 0., 1.),
];

fn rgb_to_xyz(primaries: [[f32; 2]; 4]) -> Mat3 {
    let [r, g, b, w] = primaries.map(|[x, y]| vec3(x / y, 1., (1. - x - y) / y));
    let basis = Mat3::from_cols(r, g, b);
    basis * Mat3::from_diagonal(basis.inverse() * w)
}

struct Appearance {
    to_lms: Mat3,
    from_lms: Mat3,
    to_aab: Mat3,
    from_aab: Mat3,
}

fn response(x: f32) -> f32 {
    let v = x.abs().powf(0.42);
    x.signum() * v / (27.13 + v)
}

impl Appearance {
    fn new(primaries: [[f32; 2]; 4]) -> Self {
        let cones = rgb_to_xyz(CAM16).inverse() * rgb_to_xyz(primaries);
        let k4 = (1.0_f32 / 501.0).powi(4);
        let fl = 100. * k4 + 0.1 * (1. - k4).powi(2) * 500.0_f32.cbrt();
        let to_lms = Mat3::from_diagonal(Vec3::splat(fl) / (cones * Vec3::ONE)) * cones;
        let aw = 400. * (2. + 1. + 0.05) * response(fl);
        let scale = vec3(400. / aw, 400. * 43. * 0.9, 400. * 43. * 0.9);
        let to_aab = Mat3::from_cols(
            scale * vec3(2., 1., 1. / 9.),
            scale * vec3(1., -12. / 11., 1. / 9.),
            scale * vec3(0.05, 1. / 11., -2. / 9.),
        );
        Self {
            to_lms,
            from_lms: to_lms.inverse(),
            to_aab,
            from_aab: to_aab.inverse(),
        }
    }
    fn jmh(&self, rgb: Vec3) -> Vec3 {
        let aab = self.to_aab * (self.to_lms * rgb).map(response);
        vec3(
            100. * aab.x.max(0.).powf(1.13705599),
            aab.y.hypot(aab.z),
            aab.z.atan2(aab.y).to_degrees().rem_euclid(360.),
        )
    }
    fn rgb(&self, j: f32, m: f32, h: f32) -> Vec3 {
        let (s, c) = h.to_radians().sin_cos();
        let compressed = self.from_aab * vec3((j / 100.).powf(1. / 1.13705599), m * c, m * s);
        self.from_lms
            * compressed.map(|x| {
                let v = x.abs().min(0.99);
                x.signum() * (27.13 * v / (1. - v)).powf(1. / 0.42)
            })
    }
}

// 与 CTL 一致，返回夹住边界的区间；cusp 取中点，reach 和 gamma 取上界。
fn bisect(mut lo: f32, mut hi: f32, tol: f32, above: impl Fn(f32) -> bool) -> (f32, f32) {
    while hi - lo > tol {
        let mid = (lo + hi) * 0.5;
        if above(mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    (lo, hi)
}

fn search_boundary(step: f32, max: f32, tol: f32, above: impl Fn(f32) -> bool) -> f32 {
    let mut high = step;
    while high < max && !above(high) {
        high += step;
    }
    bisect(high - step, high, tol, above).1
}

// 在 AP1 和显示色域的角点色相之间分配 360 个样本，保留角点本身。
fn hue_samples(reach: &Appearance, display: &Appearance) -> Vec<f32> {
    let mut corners = Vec::new();
    for rgb in CORNERS {
        let (_, scale) = bisect(0., 1024., 1e-3, |scale| reach.jmh(scale * rgb).x >= 100.);
        corners.extend([reach.jmh(scale * rgb).z, display.jmh(rgb).z]);
    }
    corners.sort_by(f32::total_cmp);
    corners.dedup();
    let mut anchors = vec![(0usize, 0.0)];
    for hue in corners {
        if hue == 0. {
            continue;
        }
        let last = anchors.len() - 1;
        let mut index = (hue.round() as usize).clamp(1, 359).max(anchors[last].0);
        if index == anchors[last].0 {
            if last >= 2 && anchors[last - 1].0 + 1 < index {
                anchors[last].0 -= 1;
            } else {
                index += 1;
            }
        }
        anchors.push((index, hue));
    }
    anchors.push((360, 360.));
    let mut hues = Vec::with_capacity(360);
    for pair in anchors.windows(2) {
        let (start, h0) = pair[0];
        let (end, h1) = pair[1];
        let delta = (h1 - h0) / (end - start) as f32;
        hues.extend((0..end - start).map(|i| h0 + i as f32 * delta));
    }
    hues
}

fn cusp(display: &Appearance, h: f32, corners: &[(f32, Vec3)]) -> Vec3 {
    let upper = corners.partition_point(|&(hue, _)| hue <= h);
    let (h0, rgb0) = corners[upper - 1];
    let (h1, rgb1) = corners[upper];
    let t = if h == h0 {
        0.
    } else {
        let (lo, hi) = bisect(0., 1., 1e-7, |t| {
            let hue = display.jmh(rgb0.lerp(rgb1, t)).z;
            hue < h0 || (hue < h1 && hue > h)
        });
        (lo + hi) * 0.5
    };
    let jm = display.jmh(rgb0.lerp(rgb1, t));
    vec3(jm.x, jm.y * (1. + 0.27 * 0.12), h)
}

fn intersect(j: f32, m: f32, focus: f32, gain: f32) -> f32 {
    let scaled = m / gain;
    let a = scaled / focus;
    if j < focus {
        let b = 1. - scaled;
        2. * j / (b + (b * b + 4. * a * j).sqrt())
    } else {
        let b = -(1. + scaled + 100. * a);
        let c = 100. * scaled + j;
        -2. * c / (b - (b * b - 4. * a * c).sqrt())
    }
}

fn upper_hull_gamma(display: &Appearance, cusp: Vec3) -> f32 {
    let [j, m, h] = cusp.to_array();
    let focus = j + (34.096539 - j) * (1.3 - j / 100.).min(1.);
    let threshold = j + (100. - j) * 0.3;
    let tests = [0.01, 0.1, 0.5, 0.8, 0.99].map(|pos| {
        let test_j = j + (100. - j) * pos;
        let mut gain = 135.;
        if test_j > threshold {
            gain *= 1.
                + ((100. - threshold) / (100. - test_j).max(0.0001))
                    .log10()
                    .powi(2);
        }
        let axis = intersect(test_j, m, focus, gain);
        let cusp_axis = intersect(j, m, focus, gain);
        let scale = if axis < focus { axis } else { 100. - axis };
        let slope = scale * (axis - focus) / (focus * gain);
        (axis, cusp_axis, slope)
    });
    1. / search_boundary(0.4, 5., 1e-5, |gamma| {
        tests.iter().all(|&(axis, cusp_axis, slope)| {
            let lower = cusp_axis * (axis / cusp_axis).powf(1. / 1.14) * m / (j - slope * m);
            let upper =
                (100. - cusp_axis) * ((100. - axis) / (100. - cusp_axis)).powf(1. / gamma) * m
                    / (100. - j + slope * m);
            let smooth = 0.12 * m;
            let blend = (smooth - (lower - upper).abs()).max(0.) / smooth;
            let boundary = lower.min(upper) - blend.powi(3) * smooth / 6.;
            display
                .rgb(axis + slope * boundary, boundary, h)
                .max_element()
                > 1.
        })
    })
}

/// 按 ACES 2 初始化顺序生成 360 个色相样本和两端的周期延拓。
pub(super) fn generate(path: &Path) -> std::io::Result<()> {
    let reach = Appearance::new(AP1);
    let display = Appearance::new(REC709);
    let mut corners = CORNERS.map(|rgb| (display.jmh(rgb).z, rgb)).to_vec();
    corners.sort_by(|a, b| a.0.total_cmp(&b.0));
    let (first, rgb_first) = corners[0];
    let (last, rgb_last) = corners[5];
    corners.insert(0, (last - 360., rgb_last));
    corners.push((first + 360., rgb_first));
    let hues = hue_samples(&reach, &display);
    let mut reaches = String::new();
    let mut cusps = String::new();
    let mut angles = String::new();
    let samples: Vec<_> = hues
        .iter()
        .enumerate()
        .map(|(i, &h)| {
            let reach_m = search_boundary(50., 1300., 0.01, |m| {
                reach.rgb(100., m, i as f32).min_element() < 0.
            });
            let jm = cusp(&display, h, &corners);
            (reach_m, jm, upper_hull_gamma(&display, jm))
        })
        .collect();
    for index in -1_i32..=360 {
        let (reach_m, jm, gamma) = samples[index.rem_euclid(360) as usize];
        let hue = jm.z + 360. * index.div_euclid(360) as f32;
        assert!(reach_m.is_finite() && jm.is_finite() && gamma.is_finite());
        writeln!(reaches, "    {reach_m:?},").unwrap();
        writeln!(cusps, "    float3({:?}, {:?}, {gamma:?}),", jm.x, jm.y).unwrap();
        writeln!(angles, "    {hue:?},").unwrap();
    }
    std::fs::write(
        path,
        format!(
            "static const float reach_m[362] = {{\n{reaches}}};\nstatic const float3 gamut_cusp[362] = {{\n{cusps}}};\nstatic const float cusp_hues[362] = {{\n{angles}}};\n"
        ),
    )
}
