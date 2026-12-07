//! Falcor 759aad03 的 point ReSTIR PT，使用 KHR 光追管线和独立的时空重追踪 pass。
/// 条件前缀与对称分层后缀的 shader 模式编号。
pub const CONDITIONAL_PAIRED: u32 = 14;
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
    shader!("gather"),
];

const HISTOGRAM_PASSES: &[&[u8]] = &[
    PASSES[0],
    PASSES[1],
    PASSES[2],
    shader!("histogram_sort"),
    PASSES[3],
    PASSES[4],
    PASSES[5],
    PASSES[6],
];
/// 三角形场景程序，按 V-buffer、初采、时域和空域复用顺序录制。
pub fn program(gather: bool, histogram: bool, parallel: bool) -> RayProgramVariants<'static> {
    let program = RayProgram {
        callables: &[],
        raygen: shader!("vbuffer"),
        miss: shader!("miss"),
        closest_hit: shader!("hit"),
        specialization: &[],
        debug_info: cfg!(shader_debug_info),
    }
    .with_hit_constants::<1>(&[])
    .with_ray_passes(if histogram {
        HISTOGRAM_PASSES
    } else if gather {
        PASSES
    } else {
        &PASSES[..7]
    });
    if parallel {
        program.with_compute_before(3, shader!("parallel_sort"), [8, 8])
    } else {
        program
    }
}

/// 独立的首命中分裂估计器，提交一次 raygen，无跨帧路径工作区。
pub fn split_program() -> RayProgramVariants<'static> {
    RayProgram {
        callables: &[],
        raygen: shader!("conditional_split"),
        miss: shader!("miss"),
        closest_hit: shader!("hit"),
        specialization: &[],
        debug_info: cfg!(shader_debug_info),
    }
    .with_hit_constants::<1>(&[])
}

/// 按材质索引排列反射率与发射值，然后附加 Falcor 配对表。
pub fn scene_storage(materials: &[[[f32; 4]; 2]]) -> Vec<u8> {
    let mut data = bytemuck::cast_slice(materials).to_vec();
    data.extend_from_slice(include_bytes!("../../crates/restir_pt/data/paired.bin"));
    // Roberts R² 序列通过 Shirley–Chiu 同心映射进入单位圆盘。
    for i in 0..8192 {
        let xy = [0.7548776662466927, 0.5698402909980532]
            .map(|v| 2.0 * ((0.5 + (i + 1) as f64 * v).fract()) - 1.0);
        let [x, y] = xy;
        let (r, theta) = if x.abs() > y.abs() {
            (x, std::f64::consts::FRAC_PI_4 * y / x)
        } else {
            (
                y,
                std::f64::consts::FRAC_PI_2 - std::f64::consts::FRAC_PI_4 * x / y,
            )
        };
        data.extend_from_slice(bytemuck::bytes_of(&[
            (r * theta.cos()) as f32,
            (r * theta.sin()) as f32,
        ]));
    }
    data.extend_from_slice(include_bytes!("../data/blue-ranks.bin"));
    data
}

/// 以 16×16 Morton tile 向上补齐。返回槽数和两套 reservoir、可见性与临时工作区总字节。
pub fn workspace(width: u32, height: u32) -> Option<(u32, u64)> {
    let pixels = width
        .div_ceil(16)
        .checked_mul(height.div_ceil(16))?
        .checked_mul(256)?;
    let bytes = pixels.checked_mul(448)?;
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
    pub mode: [u32; 4],
    pub tuning: [u32; 4],
}
