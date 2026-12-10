use crate::View;

type Vec3 = [f32; 3];
pub(super) type Triangle = [[f32; 4]; 3];

const UP: Vec3 = [0., 1., 0.];
const SIDE: f32 = 160.;
const SQRT_3_OVER_2: f32 = 0.8660254;
// SCHOTT N-SF11 d 线参数。着色器用同一个 IOR 对光滑界面应用 Cauchy 色散。
pub(super) const IOR_D: f32 = 1.78472;
pub(super) const ABBE: f32 = 25.68;
const RIGHT_FACE: Vec3 = [SQRT_3_OVER_2, 0., 0.5];
pub(super) const ENTRY: Vec3 = [-SIDE * 0.25, 0., SIDE * SQRT_3_OVER_2 * 0.5];

pub(super) static OBSERVER: [[f32; 4]; 471] = {
    let mut rows = [[0.; 4]; 471];
    let mut i = 0;
    while i < rows.len() {
        let [x, y, z] = color::CIE_1931_2_DEG[i];
        rows[i] = [x as f32, y as f32, z as f32, 0.];
        i += 1;
    }
    rows
};

/// 等能谱在同一组线性插值 CIE 观察者下的 XYZ 积分，按 Y 积分归一化。
pub(super) const NEUTRAL_XYZ: [f32; 4] = {
    let mut integral = [0.0_f64; 3];
    let mut i = 0;
    while i < color::CIE_1931_2_DEG.len() {
        let [x, y, z] = color::CIE_1931_2_DEG[i];
        let w = if i == 0 || i + 1 == color::CIE_1931_2_DEG.len() {
            0.5
        } else {
            1.
        };
        integral[0] += w * x;
        integral[1] += w * y;
        integral[2] += w * z;
        i += 1;
    }
    [
        (integral[0] / 106.856895) as f32,
        (integral[1] / 106.856895) as f32,
        (integral[2] / 106.856895) as f32,
        0.,
    ]
};

#[derive(Clone, Copy)]
pub(super) struct Camera {
    pub origin: Vec3,
    pub forward: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    pub fit_aspect: f32,
}

impl Camera {
    /// 窗口变窄时等比放宽视场，保留全景的水平取景；aspect 必须为正。
    pub fn axes(self, aspect: f32) -> (Vec3, Vec3) {
        let zoom = (self.fit_aspect / aspect).max(1.);
        (scale(self.right, zoom), scale(self.up, zoom))
    }
}

#[derive(Clone, Copy)]
pub(super) struct Lamp {
    pub corner: Vec3,
    pub u: Vec3,
    pub v: Vec3,
    pub emission: [f32; 4],
}

pub(super) struct Scene {
    pub triangles: Vec<Triangle>,
    pub camera: Camera,
    pub lamp: Lamp,
}

fn add(a: Vec3, b: Vec3) -> Vec3 {
    std::array::from_fn(|i| a[i] + b[i])
}

fn scale(v: Vec3, s: f32) -> Vec3 {
    v.map(|c| c * s)
}

fn cross([x, y, z]: Vec3, [a, b, c]: Vec3) -> Vec3 {
    [y * c - z * b, z * a - x * c, x * b - y * a]
}

fn normalize(v: Vec3) -> Vec3 {
    scale(v, 1. / v.into_iter().map(|c| c * c).sum::<f32>().sqrt())
}

fn triangle(vertices: &mut Vec<Triangle>, material: u32, [a, b, c]: [Vec3; 3]) {
    vertices.push([
        [a[0], a[1], a[2], material as f32],
        [b[0], b[1], b[2], 0.],
        [c[0], c[1], c[2], 0.],
    ]);
}

fn quad(vertices: &mut Vec<Triangle>, material: u32, [a, b, c, d]: [Vec3; 4]) {
    triangle(vertices, material, [a, b, c]);
    triangle(vertices, material, [a, c, d]);
}

fn rectangle(vertices: &mut Vec<Triangle>, material: u32, corner: Vec3, u: Vec3, v: Vec3) {
    let b = add(corner, u);
    quad(vertices, material, [corner, b, add(b, v), add(corner, v)]);
}

fn centered(center: Vec3, u: Vec3, v: Vec3) -> Vec3 {
    add(center, scale(add(u, v), -0.5))
}

impl Scene {
    /// 各视图共用闭合的 60° 棱镜与白光狭缝。长度单位为毫米。
    pub fn new(view: View) -> Self {
        let height = SIDE * SQRT_3_OVER_2;
        let exit = [-ENTRY[0], ENTRY[1], ENTRY[2]];
        // d 线在棱镜内平行于底边。两侧的外部方向由 30° 内角和 Snell 定律计算。
        let cos_exit = (1. - (0.5 * IOR_D).powi(2)).sqrt();
        let outgoing = normalize(add(
            [IOR_D * 0.25, 0., -IOR_D * SQRT_3_OVER_2 * 0.5],
            scale(RIGHT_FACE, cos_exit),
        ));
        let incident = [outgoing[0], 0., -outgoing[2]];
        let aperture = add(ENTRY, scale(incident, -240.));
        let spot = add(exit, scale(outgoing, 500.));
        let u = scale(UP, 82.);
        let v = scale([-incident[2], 0., incident[0]], 4.);
        let (cone_degrees, exposure, background) = match view {
            View::Overview => (0.65, 1000., 0.00010),
            View::Direct => (7.0_f32, 1., 0.015),
            View::Screen => (0.65, 1000., 0.00003),
        };
        let lamp = Lamp {
            corner: centered(aperture, u, v),
            u,
            v,
            emission: [
                6.,
                cone_degrees.to_radians().sin().powi(2),
                exposure,
                background,
            ],
        };

        let mut triangles = Vec::new();
        let footprint = [[-SIDE * 0.5, 0.], [SIDE * 0.5, 0.], [0., height]];
        let low = footprint.map(|[x, z]| [x, -59., z]);
        let high = footprint.map(|[x, z]| [x, 59., z]);
        triangle(&mut triangles, 4, low);
        triangle(&mut triangles, 4, [high[0], high[2], high[1]]);
        for i in 0..3 {
            let j = (i + 1) % 3;
            quad(&mut triangles, 4, [low[i], high[i], high[j], low[j]]);
        }
        rectangle(&mut triangles, 3, lamp.corner, lamp.u, lamp.v);
        rectangle(
            &mut triangles,
            0,
            [-700., -65., -630.],
            [0., 0., 1450.],
            [1600., 0., 0.],
        );
        let screen_u = scale(UP, 177.);
        let screen_v = scale([outgoing[2], 0., -outgoing[0]], 220.);
        rectangle(
            &mut triangles,
            1,
            centered(spot, screen_u, screen_v),
            screen_u,
            screen_v,
        );
        if matches!(view, View::Overview) {
            let housing_u = scale(UP, 118.);
            let housing_v = scale(v, 7.5);
            let housing = add(add(aperture, scale(incident, -4.)), [0., -6., 0.]);
            rectangle(
                &mut triangles,
                2,
                centered(housing, housing_u, housing_v),
                housing_u,
                housing_v,
            );

            let backing_u = scale(screen_u, 1.06);
            let backing_v = scale(screen_v, 1.04);
            let backing = add(spot, scale(outgoing, 2.));
            rectangle(
                &mut triangles,
                2,
                centered(backing, backing_u, backing_v),
                backing_u,
                backing_v,
            );
        }

        let (origin, target, half_fov) = match view {
            View::Overview => ([-320., 270., 560.], [48., -14., -81.], 0.315),
            View::Direct => (add(exit, scale(outgoing, 419.)), exit, 0.173),
            View::Screen => (
                add(add(spot, scale(outgoing, -285.)), [0., 113., 0.]),
                spot,
                0.32,
            ),
        };
        let forward = normalize(add(target, scale(origin, -1.)));
        let right = normalize(cross(UP, forward));
        let up = cross(forward, right);
        Self {
            triangles,
            lamp,
            camera: Camera {
                origin,
                forward,
                right: scale(right, half_fov),
                up: scale(up, half_fov),
                fit_aspect: if matches!(view, View::Overview) {
                    1.6
                } else {
                    0.
                },
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prism_is_closed_and_surface_normals_face_outward() {
        let scene = Scene::new(View::Screen);
        let center = [0., 0., SIDE * SQRT_3_OVER_2 / 3.];
        let mut edges = Vec::new();
        for [a, b, c] in scene
            .triangles
            .iter()
            .filter(|triangle| triangle[0][3] == 4.)
        {
            let [a, b, c] = [a, b, c].map(|p| [p[0], p[1], p[2]]);
            let n = cross(add(b, scale(a, -1.)), add(c, scale(a, -1.)));
            let toward_surface = add(a, scale(center, -1.));
            let dot: f32 = n.into_iter().zip(toward_surface).map(|(a, b)| a * b).sum();
            assert!(dot > 0.);
            edges.extend([(a, b), (b, c), (c, a)]);
        }
        assert_eq!(edges.len(), 24);
        for &(a, b) in &edges {
            assert_eq!(edges.iter().filter(|&&edge| edge == (b, a)).count(), 1);
        }
    }

    #[test]
    fn narrow_lamp_cone_fits_the_prism_entrance_face() {
        let dot = |a: Vec3, b: Vec3| -> f32 { a.into_iter().zip(b).map(|(a, b)| a * b).sum() };
        let normal = [-SQRT_3_OVER_2, 0., 0.5];
        let tangent = [0.5, 0., SQRT_3_OVER_2];
        for view in [View::Overview, View::Screen] {
            let lamp = Scene::new(view).lamp;
            let axis = normalize(cross(lamp.u, lamp.v));
            let sin_squared = lamp.emission[1];
            let cone_slope = (sin_squared / (1. - sin_squared)).sqrt();
            let incidence = -dot(normal, axis);
            assert!(incidence > cone_slope);
            for uv in [[0., 0.], [0., 1.], [1., 0.], [1., 1.]] {
                let source = add(lamp.corner, add(scale(lamp.u, uv[0]), scale(lamp.v, uv[1])));
                let plane_distance = dot(normal, add(source, scale(ENTRY, -1.)));
                let center_ray = add(source, scale(axis, plane_distance / incidence));
                // 将锥内方向表示为 axis + delta，使用整个入射面的最坏位移界。
                let spread = cone_slope * plane_distance / (incidence - cone_slope);
                let lateral = dot(tangent, add(center_ray, scale(ENTRY, -1.))).abs();
                assert!(center_ray[1].abs() + spread < 59.);
                assert!(
                    lateral + spread * (1. + dot(tangent, axis).abs() / incidence) < SIDE * 0.5
                );
            }
        }
    }

    #[test]
    fn overview_fits_apparatus_at_wide_and_square_aspect_ratios() {
        let scene = Scene::new(View::Overview);
        let camera = scene.camera;
        let dot = |a: Vec3, b: Vec3| -> f32 { a.into_iter().zip(b).map(|(a, b)| a * b).sum() };
        for aspect in [1.6, 1.] {
            let (right, up) = camera.axes(aspect);
            for triangle in scene.triangles.iter().filter(|t| t[0][3] != 0.) {
                for &[x, y, z, _] in triangle {
                    let delta = add([x, y, z], scale(camera.origin, -1.));
                    let depth = dot(delta, camera.forward);
                    assert!(depth > 0.);
                    assert!(dot(delta, right).abs() < depth * aspect * dot(right, right));
                    assert!(dot(delta, up).abs() < depth * dot(up, up));
                }
            }
        }
    }
}
