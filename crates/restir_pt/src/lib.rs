//! Falcor 759aad03 的 point ReSTIR PT，使用 KHR 光追管线和独立的时空重追踪 pass。
use laser_vulkan::{RayProgram, RayProgramVariants};
macro_rules! shader {
    ($name:literal) => {
        include_bytes!(concat!(env!("OUT_DIR"), "/", $name, ".spv"))
    };
}
const PASSES: &[&[u8]] = &[
    shader!("initial"),
    shader!("temporal_retrace"),
    shader!("temporal_resample"),
    shader!("spatial_workload"),
    shader!("spatial_retrace"),
    shader!("spatial_shift"),
    shader!("spatial_resample"),
];

/// 三角形场景程序，按 V-buffer、初采、时域和空域复用顺序录制。
pub fn program() -> RayProgramVariants<'static> {
    RayProgram {
        callables: &[],
        raygen: shader!("vbuffer"),
        miss: shader!("miss"),
        closest_hit: shader!("hit"),
        specialization: &[],
        debug_info: cfg!(shader_debug_info),
    }
    .with_hit_constants::<1>(&[])
    .with_ray_passes(PASSES)
}

/// 按材质索引排列反射率与发射值，然后附加 Falcor 配对表。
pub fn scene_storage(materials: &[[[f32; 4]; 2]]) -> Vec<u8> {
    let mut data = bytemuck::cast_slice(materials).to_vec();
    data.extend_from_slice(include_bytes!("../data/paired.bin"));
    data
}

/// 以 16×16 Morton tile 向上补齐。返回槽数和两套 reservoir、可见性与临时工作区总字节。
pub fn workspace(width: u32, height: u32) -> Option<(u32, u64)> {
    let pixels = width
        .div_ceil(16)
        .checked_mul(height.div_ceil(16))?
        .checked_mul(256)?;
    let bytes = pixels.checked_mul(392)?;
    (bytes > 0).then_some((pixels, u64::from(bytes)))
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Camera {
    pub origin: [f32; 4],
    pub forward: [f32; 4],
    pub right: [f32; 4],
    pub up: [f32; 4],
}
/// 仅在成功提交后推进历史。右、上向量长度分别为水平和垂直半视角的正切。
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Params {
    pub camera: Camera,
    pub previous: Camera,
    /// 帧号、有效历史、散射深度、种子。
    pub frame: [u32; 4],
    /// 补齐槽数、材质数、矩形灯首三角形索引、同视角已累积帧数。
    pub layout: [u32; 4],
    pub corner: [f32; 4],
    pub edge_u: [f32; 4],
    pub edge_v: [f32; 4],
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiled_workspace_and_paired_neighbors() {
        assert_eq!(workspace(17, 31), Some((1024, 392 * 1024)));
        assert_eq!(workspace(0, 1), None);
        assert_eq!(workspace(u32::MAX, u32::MAX), None);
        let lut = include_bytes!("../data/paired.bin");
        for (k, n) in [254i32, 232, 196].into_iter().enumerate() {
            let delta = |x: i32, y: i32| {
                let i = (65536 * k + (x + y * n) as usize) * 2;
                (i32::from(lut[i]) - 128, i32::from(lut[i + 1]) - 128)
            };
            for y in 0..n {
                for x in 0..n {
                    let (dx, dy) = delta(x, y);
                    assert_eq!(
                        delta((x + dx).rem_euclid(n), (y + dy).rem_euclid(n)),
                        (-dx, -dy)
                    );
                }
            }
        }
        assert_eq!(size_of::<Camera>(), 64);
        assert_eq!(size_of::<Params>(), 208);
    }
}
