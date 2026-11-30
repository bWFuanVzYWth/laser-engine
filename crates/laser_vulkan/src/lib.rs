//! 封装 Vulkan 设备、光追提交、同步、交换链和图像回读。
//! [Vulkan 光追规范](https://docs.vulkan.org/spec/latest/chapters/raytracing.html) ·
//! [同步规范](https://docs.vulkan.org/spec/latest/chapters/synchronization.html)
mod borrowed;
mod dispatch;
mod error;
mod gpu;
mod instances;
mod micromap;
pub use instances::{AffineInstance, InstanceTransforms, SimilarityInstance, Translation};
pub use micromap::OpacityMap;
mod raytracing;

pub use borrowed::submit_empty_on_borrowed_queue;
pub use dispatch::{FrameStatus, RayDispatch};
pub use error::{Error, Result};

/// 在 HDR 图像与 RGBA8 图像间执行的二维计算着色器（绑定 1 和 2）。
#[derive(Clone, Copy)]
pub struct DisplayProgram<'a> {
    pub spirv: &'a [u8],
    pub entry: &'a std::ffi::CStr,
    pub workgroup: [std::num::NonZeroU32; 2],
    pub debug_info: bool,
}

/// 绑定 1 的写入格式必须与 raygen 的 storage image 声明一致。
#[derive(Clone, Copy)]
pub enum RayOutput<'a> {
    /// 直接写入最终颜色，可复制到宿主或读回。
    Rgba8,
    /// 浮点 film，可附带显示转换。
    Hdr(Option<DisplayProgram<'a>>),
}
impl<'a> From<Option<DisplayProgram<'a>>> for RayOutput<'a> {
    fn from(program: Option<DisplayProgram<'a>>) -> Self {
        Self::Hdr(program)
    }
}
impl<'a> From<DisplayProgram<'a>> for RayOutput<'a> {
    fn from(program: DisplayProgram<'a>) -> Self {
        Self::Hdr(Some(program))
    }
}

/// 光线生成着色器的绑定依次为 TLAS (0)、输出图像 (1)、
/// float4 顶点 (3)、应用存储缓冲区 (4) 和 uniform 缓冲区 (5)。绑定 2 留给显示转换。
/// 三个 SPIR-V 入口为 `raygen_main`, `miss_main` 和
/// `closest_hit_main`。光线生成阶段的特化常量使用 u32 ID，
/// 从零开始连续编号。
pub struct RayProgram<'a> {
    pub raygen: &'a [u8],
    pub miss: &'a [u8],
    pub closest_hit: &'a [u8],
    pub specialization: &'a [u32],
    pub debug_info: bool,
}

/// 一条 RT 管线使用的程序和 closest-hit 特化键。键的下标即该管线的 SBT 命中记录号。
pub struct RayProgramVariants<'a> {
    pub(crate) program: RayProgram<'a>,
    pub(crate) hit_constants: std::slice::ChunksExact<'a, u32>,
}

impl<'a> RayProgram<'a> {
    /// 每行创建一个 closest-hit 变体。行号为 SBT 记录号，列号为模块内的 u32 SpecId。
    /// 调用方负责按需收集和去重。空切片使用模块的默认常量，只创建记录 0。
    pub fn with_hit_constants<const N: usize>(
        self,
        rows: &'a [[u32; N]],
    ) -> RayProgramVariants<'a> {
        const { assert!(N > 0 && N - 1 <= u32::MAX as usize / 4) }
        RayProgramVariants {
            program: self,
            hit_constants: rows.as_flattened().chunks_exact(N),
        }
    }
}

impl<'a> From<RayProgram<'a>> for RayProgramVariants<'a> {
    fn from(program: RayProgram<'a>) -> Self {
        program.with_hit_constants::<1>(&[])
    }
}

pub struct TriangleScene<'a> {
    pub triangles: &'a [[[f32; 4]; 3]],
    pub storage: &'a [u8],
}

/// 连续三角形组成的实例，transform 为行优先的局部到世界仿射变换。
pub struct TriangleInstance {
    pub triangles: std::ops::Range<u32>,
    pub transform: [f32; 12],
}

/// 同一 Vulkan 宿主借出的实例、物理设备、逻辑设备和图形队列。
#[derive(Clone, Copy)]
#[repr(C)]
pub struct BorrowedDevice {
    pub instance: u64,
    pub physical: u64,
    pub device: u64,
    pub queue: u64,
    pub family: u32,
    /// 宿主已启用 VK_EXT_opacity_micromap 和 micromap 特性，且本会话选用 OMM 管线。
    pub opacity_micromap: bool,
}

pub use dispatch::{RayGeometry, TemplateBuilder};
