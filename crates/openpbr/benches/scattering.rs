//! 预热后记录 41 次真实 Vulkan dispatch 的时间戳，运行 sample 并在所得方向 evaluate。
#[path = "../tests/fixture.rs"]
mod fixture;
use fixture::{Case, Kernel, Result};
use openpbr::{Material, Medium};
fn main() -> Result {
    let glass = Medium::new(1.5, [0.16, 0.32, 0.48])?;
    for (name, material) in [
        (
            "rough opaque",
            Material::opaque([0.3, 0.6, 0.8], 0.35, 1.5, 0., 0.)?,
        ),
        (
            "conductor",
            Material::opaque([0.3, 0.6, 0.8], 0.35, 1.5, 1., 0.)?,
        ),
        (
            "fractional metal",
            Material::opaque([0.3, 0.6, 0.8], 0.35, 1.5, 0.5, 0.)?,
        ),
        (
            "thin SSS",
            Material::opaque([0.3, 0.6, 0.8], 0.35, 1.5, 0., 0.5)?,
        ),
        ("solid glass", Material::dielectric(0.35, None)?),
        ("thin glass", Material::dielectric(0.35, Some(0.0625))?),
        ("delta glass", Material::dielectric(0., None)?),
    ] {
        let cases: Vec<_> = (0..65536u32)
            .map(|i| {
                let u = |j: u32| ((j & 65535) as f32 + 0.5) / 65536.;
                let z = u(i.wrapping_mul(31469));
                Case {
                    material,
                    view: [(1. - z * z).sqrt(), 0., z, 0.],
                    u: [u(i), u(i.wrapping_mul(40503)), u(i.wrapping_mul(57347)), 0.],
                    incident: Medium::VACUUM,
                    transmitted: glass,
                }
            })
            .collect();
        let kernel = Kernel::new(&cases, true)?;
        let rows = kernel.run()?;
        assert!(rows.iter().any(|r| r[1][3] > 0.));
        kernel.timings(5)?;
        let mut ns = kernel.timings(41)?;
        ns.sort_by(f64::total_cmp);
        println!(
            "{name}: median {:.3} ms / 65536, {:.2} ns/sample+eval (p10 {:.3}, p90 {:.3} ms)",
            ns[20] * 1e-6,
            ns[20] / 65536.,
            ns[4] * 1e-6,
            ns[36] * 1e-6
        );
    }
    Ok(())
}
