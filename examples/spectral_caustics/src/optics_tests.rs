//! 两个无外部资产的光学回归场景。每个介质面均从玻璃指向空气。
//! 贴灯端和漫反射底面没有内部空气层，因此不生成那两张玻璃面。
use crate::renderer::{Camera, Lamp};

type Triangles = Vec<[[f32; 4]; 3]>;
const WHITE: f32 = 0.;
const BLACK: f32 = 1.;
const LIGHT: f32 = 3.;
const GLASS: f32 = 4.;

fn camera(z: f32, half_height: f32) -> Camera {
    let scale = half_height / z;
    Camera {
        origin: [0., 0., z],
        forward: [0., 0., -1.],
        right: [scale, 0., 0.],
        up: [0., scale, 0.],
    }
}

fn quad(out: &mut Triangles, material: f32, a: [f32; 3], u: [f32; 3], v: [f32; 3]) {
    let point = |i: f32, j: f32| {
        let [x, y, z] = std::array::from_fn(|k| a[k] + i * u[k] + j * v[k]);
        [x, y, z, material]
    };
    let (a, b, c, d) = (point(0., 0.), point(1., 0.), point(1., 1.), point(0., 1.));
    out.extend([[a, b, c], [a, c, d]]);
}

/// 长宽比 10:1 的方形光导。灯面法线指向玻璃内部，底面直接接触白色接收板。
pub(super) fn light_guide() -> (Triangles, Camera, Lamp) {
    let mut mesh = Vec::new();
    let lamp = Lamp {
        corner: [-1.25, -0.125, 0.],
        u: [0., 0.25, 0.],
        v: [0., 0., 0.25],
    };
    quad(&mut mesh, LIGHT, lamp.corner, lamp.u, lamp.v);
    quad(
        &mut mesh,
        WHITE,
        [-1.5, -1.5, 0.],
        [3., 0., 0.],
        [0., 3., 0.],
    );
    let length = [2.5, 0., 0.];
    quad(&mut mesh, GLASS, [-1.25, -0.125, 0.25], length, lamp.u);
    quad(&mut mesh, GLASS, lamp.corner, length, lamp.v);
    quad(&mut mesh, GLASS, [-1.25, 0.125, 0.], lamp.v, length);
    quad(&mut mesh, GLASS, [1.25, -0.125, 0.], lamp.u, lamp.v);
    (mesh, camera(3., 1.5), lamp)
}

/// 灯和接收板分别距孔 1。接收点为两倍过孔点减去发光点，成像中心应为 (0.375,-0.25)。
pub(super) fn pinhole() -> (Triangles, Camera, Lamp) {
    let mut mesh = Vec::new();
    let lamp = Lamp {
        corner: [-0.625, 0.375, 2.],
        u: [0.5, 0., 0.],
        v: [0., -0.25, 0.],
    };
    quad(&mut mesh, LIGHT, lamp.corner, lamp.u, lamp.v);
    quad(&mut mesh, WHITE, [-1., -1., 0.], [2., 0., 0.], [0., 2., 0.]);
    let h = 0.0625;
    for (x, y, w, d) in [
        (-1., -1., 1. - h, 2.),
        (h, -1., 1. - h, 2.),
        (-h, -1., 2. * h, 1. - h),
        (-h, h, 2. * h, 1. - h),
    ] {
        quad(&mut mesh, BLACK, [x, y, 1.], [w, 0., 0.], [0., d, 0.]);
    }
    (mesh, camera(0.75, 1.), lamp)
}

#[cfg(test)]
mod tests {
    use crate::{Options, Result, renderer::Renderer};
    use clap::Parser;

    // 对比线性亮度，避开显示变换。固定两端的折射率、深度和相机样本数。
    fn render(scene: &str, technique: &str) -> Result<Vec<f64>> {
        let mut options = Options::parse_from([
            "optics",
            "--scene",
            scene,
            "--technique",
            technique,
            "--headless",
            "--dispersion",
            "0",
            "--width",
            "128",
            "--height",
            "128",
            "--frames",
            "128",
            "--bounces",
            "64",
        ]);
        if technique == "vcm" {
            options.vcm_photons = Some(65536);
        }
        let mut renderer = Renderer::new(&options, None, options.extent())?;
        for _ in 0..options.frames {
            renderer.render()?;
        }
        let hdr = laser_capture::Image::from_rgba32f(128, 128, &renderer.backend.read_hdr()?)?;
        renderer.backend.close()?;
        Ok(hdr
            .pixels
            .into_iter()
            .map(|[r, g, b]| {
                assert!(r.is_finite() && g.is_finite() && b.is_finite());
                0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b)
            })
            .collect())
    }

    fn pixels(image: &[f64], scale: f64) -> impl Iterator<Item = (f64, f64, f64)> + '_ {
        image.iter().enumerate().map(move |(i, &y)| {
            let axis = |x: usize| scale * ((x as f64 + 0.5) / 64. - 1.);
            (axis(i % 128), -axis(i / 128), y)
        })
    }

    fn mean(image: &[f64]) -> f64 {
        image.iter().sum::<f64>() / image.len() as f64
    }

    #[test]
    #[ignore = "requires Vulkan ray tracing and ray query"]
    fn light_guide_transports_energy_to_far_end() -> Result<()> {
        let pt = render("light-guide", "pt")?;
        let vcm = render("light-guide", "vcm")?;
        for image in [&pt, &vcm] {
            let strip = |center: f64| {
                pixels(image, 1.5)
                    .filter(|&(x, y, _)| y.abs() < 0.1 && (x - center).abs() < 0.2)
                    .map(|(_, _, l)| l)
                    .sum::<f64>()
            };
            let (near, middle, far) = (strip(-1.), strip(0.), strip(1.));
            assert!(
                near > middle && middle > far && far > 0.06 * near,
                "strip sums {near}, {middle}, {far}"
            );
        }
        // 发光端有漫反射。提前终止再命中灯面的路径会损失约 12% 的能量。
        let ratio = mean(&vcm) / mean(&pt);
        assert!((ratio - 1.).abs() < 0.08, "guide VCM/PT {ratio}");
        Ok(())
    }

    #[test]
    #[ignore = "requires Vulkan ray tracing and ray query"]
    fn pinhole_inverts_source_without_light_leaks() -> Result<()> {
        let pt = render("pinhole", "pt")?;
        let vcm = render("pinhole", "vcm")?;
        for image in [&pt, &vcm] {
            let (mut mx, mut my) = (0., 0.);
            for (x, y, l) in pixels(image, 1.) {
                // 支持域半宽 3/8、半高 1/4。外扩三个像素覆盖像素足迹和光子核。
                let margin = 3. / 64.;
                if (x - 0.375).abs() > 0.375 + margin || (y + 0.25).abs() > 0.25 + margin {
                    assert_eq!(l, 0., "leak at {x}, {y}");
                }
                mx += x * l;
                my += y * l;
            }
            let total = image.iter().sum::<f64>();
            // 余弦与距离衰减使质心略向光轴移动。
            assert!((mx / total - 0.375).abs() < 0.05 && (my / total + 0.25).abs() < 0.05);
        }
        let ratio = mean(&vcm) / mean(&pt);
        assert!((ratio - 1.).abs() < 0.05, "pinhole VCM/PT {ratio}");
        Ok(())
    }
}
