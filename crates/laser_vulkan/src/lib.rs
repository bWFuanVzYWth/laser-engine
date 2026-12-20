//! 封装 Vulkan 设备、光追提交、同步、交换链和图像回读。
//! [Vulkan 光追规范](https://docs.vulkan.org/spec/latest/chapters/raytracing.html) ·
//! [同步规范](https://docs.vulkan.org/spec/latest/chapters/synchronization.html)
#[cfg(feature = "circular-bloom")]
mod bloom;
mod borrowed;
mod compute;
mod lights;
mod metering;
pub use lights::LightQuad;
mod dispatch;
mod error;
mod evidence;
mod gpu;
mod instances;
mod micromap;
#[cfg(feature = "overlay")]
mod overlay;
#[cfg(all(feature = "display-tests", feature = "overlay"))]
pub use overlay::SquareTree;
mod shader_tables;
#[cfg(feature = "atmosphere")]
mod sky;
#[cfg(feature = "atmosphere")]
mod sky_solve;
mod spectrum_tables;
mod submission;
mod timing;
pub use instances::{AffineInstance, InstanceTransforms, SimilarityInstance, Translation};
pub use micromap::OpacityMap;
pub use timing::GpuStageTimes;
mod raytracing;
#[cfg(all(windows, feature = "streamline"))]
mod reconstruction;
#[cfg(feature = "standalone")]
mod reorder;

pub use borrowed::submit_empty_on_borrowed_queue;
pub use dispatch::{FrameStatus, QueryLimits, RayDispatch};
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
    /// 对每次成功绘制的 BT.709 HDR 帧自动测光，再以指定变换生成 sRGB RGBA8。
    AutoExposure(drt::DisplayTransform),
    /// RR 输入占用绑定 11 至 17。颜色、漫反射与镜面反照率均为线性 BT.2020。
    /// SDK 直接写入左上原点 RGBA16F，测光保留此色域，显示与 HDR 读回转回 BT.709。
    Reconstruction(drt::DisplayTransform),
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

/// 一个独立编译的 callable 入口。SPIR-V 与入口名由调用方保活至管线创建结束。
#[derive(Clone, Copy)]
pub struct CallableShader<'a> {
    pub spirv: &'a [u8],
    pub entry: &'a std::ffi::CStr,
}

/// 光线生成着色器的绑定依次为 TLAS (0)、输出图像 (1)、
/// float4 顶点 (3)、应用存储缓冲区 (4) 和 uniform 缓冲区 (5)。绑定 2 留给显示转换。
/// 三个 SPIR-V 入口为 `raygen_main`, `miss_main` 和
/// `closest_hit_main`。光线生成阶段的特化常量使用 u32 ID，
/// 从零开始连续编号。
pub struct RayProgram<'a> {
    /// 按 SBT 索引排列的共享 callable；不随 closest-hit 特化键复制。
    pub callables: &'a [CallableShader<'a>],
    pub raygen: &'a [u8],
    pub miss: &'a [u8],
    pub closest_hit: &'a [u8],
    pub specialization: &'a [u32],
    pub debug_info: bool,
}

/// 一条 RT 管线使用的程序和 closest-hit 特化键。键的下标即该管线的 SBT 命中记录号。
pub struct RayProgramVariants<'a> {
    pub(crate) program: RayProgram<'a>,
    pub(crate) indexed_passes: bool,
    pub(crate) main_extent: Option<[u32; 2]>,
    pub(crate) compute_before: Option<(usize, &'a [u8], [u32; 2])>,
    pub(crate) compute_dispatches: &'a [RayComputeDispatch],
    pub(crate) aabb_query: Option<(u64, u32)>,
    pub(crate) following: &'a [&'a [u8]],
    pub(crate) bands: Option<RayBands>,
    pub(crate) following_extents: Vec<[u32; 3]>,

    pub(crate) single: Option<&'a [u8]>,
    pub(crate) guides: Option<[&'a [u8]; 3]>,
    pub(crate) pre_trace: Option<([&'a [u8]; 3], bool)>,
    pub(crate) any_hit_constants: usize,
    pub(crate) hit_constants: std::slice::ChunksExact<'a, u32>,
}

#[derive(Clone)]
pub(crate) struct RayBands {
    max_pixels: u32,
    max_extent: [u32; 2],
    stride: u32,
    scales: Box<[[u32; 2]]>,
}

impl RayBands {
    // 在创建管线时把设备限制投影回主入口的像素域。逐帧只做整数除法。
    fn constrain(&mut self, storage: u32, invocations: u32, extent: [u32; 2]) -> Result<()> {
        self.max_pixels = self.max_pixels.min(storage / self.stride);
        self.max_extent = extent;
        for &[x, y] in &self.scales {
            if x == 0 || y == 0 {
                return Err(Error::InvalidInput("empty ray band scale"));
            }
            self.max_pixels = self.max_pixels.min(invocations / x / y);
            self.max_extent[0] = self.max_extent[0].min(extent[0] / x);
            self.max_extent[1] = self.max_extent[1].min(extent[1] / y);
        }
        Ok(())
    }

    fn plan(&self, width: u32, height: u32) -> Result<(u32, u64)> {
        if width == 0 || height == 0 || width > self.max_extent[0] {
            return Err(Error::InvalidInput("invalid ray band extent"));
        }
        let capacity = self.max_extent[1].min(self.max_pixels / width);
        if capacity == 0 {
            return Err(Error::InvalidInput("ray band cannot fit one row"));
        }
        // 用最少的行带均分，避免最后几行独占整个阶段。
        let rows = height.div_ceil(height.div_ceil(capacity));
        Ok((rows, u64::from(rows * width) * u64::from(self.stride)))
    }
}

/// 多阶段光追中一次固定尺寸的计算派发，参数以四个 u32 推送给 shader。
#[derive(Clone, Copy)]
pub struct RayComputeDispatch {
    pub groups: [u32; 3],
    pub constants: [u32; 4],
}

impl<'a> RayProgram<'a> {
    /// 每行保留一个 SBT 记录号，列号为模块内的 u32 SpecId。
    /// 相同行共享 closest-hit 阶段。空切片使用模块的默认常量，只创建记录 0。
    pub fn with_hit_constants<const N: usize>(
        self,
        rows: &'a [[u32; N]],
    ) -> RayProgramVariants<'a> {
        const { assert!(N > 0 && N - 1 <= u32::MAX as usize / 4) }
        RayProgramVariants {
            program: self,
            indexed_passes: false,
            following: &[],
            bands: None,
            following_extents: Vec::new(),
            single: None,
            main_extent: None,
            compute_before: None,
            compute_dispatches: &[],
            aabb_query: None,
            guides: None,
            pre_trace: None,
            any_hit_constants: 0,
            hit_constants: rows.as_flattened().chunks_exact(N),
        }
    }
}

impl<'a> RayProgramVariants<'a> {
    /// 固定主 raygen 的派发尺寸，适用于按路径数写工作区的通道。
    /// 主 raygen 自行裁剪多余线程，后续 raygen 仍按渲染分辨率派发。
    pub fn with_main_extent(mut self, width: u32, height: u32) -> Self {
        self.main_extent = Some([width, height]);
        self
    }

    /// 在首次后续 raygen 前，从工作区固定容量构建供绑定 36 查询的 AABB 加速结构。
    /// AABB 为连续六个 f32，记录步长 24 字节。主 raygen 或其后的 compute
    /// 必须逐帧初始化整张表，空记录的 min.x 写 NaN。
    pub fn with_aabb_query(mut self, workspace_offset: u64, capacity: u32) -> Self {
        self.aabb_query = Some((workspace_offset, capacity));
        self
    }

    /// 按序追加全屏 raygen pass，复用 miss、hit 和描述符。相邻 pass 之间同步 shader 读写。
    /// 多 pass 可通过绑定 10 读写 allocate_shader_history 分配的工作区。
    pub fn with_ray_passes(mut self, following: &'a [&'a [u8]]) -> Self {
        self.bands = None;
        self.following_extents.clear();
        self.following = following;
        self.indexed_passes = false;
        self
    }

    /// 按水平行带执行完整的纯射线序列。主入口每像素一次，后续入口各自按 xy 倍数派发。
    /// 每带最多 max_pixels 个像素，同时受设备派发和存储上限约束，放不下一行则拒绝提交。
    /// 绑定 10 由会话按单带像素数乘 stride 字节分配。raygen 在 push constant 偏移 96
    /// 读取 [全宽, 全高, 首行, 实际行数]。行带之间不能依赖临时区的内容。
    pub fn with_banded_ray_passes<const N: usize>(
        mut self,
        following: &'a [&'a [u8]; N],
        scales: [[u32; 2]; N],
        max_pixels: u32,
        stride: u32,
    ) -> Self {
        self = self.with_ray_passes(following);
        self.bands = Some(RayBands {
            max_pixels,
            max_extent: [u32::MAX; 2],
            stride,
            scales: Box::new(scales),
        });
        self
    }

    /// 指定后续各射线通道的固定三维派发尺寸。通道间仍同步读写。
    /// 尺寸不跟随窗口改变，所用工作区须覆盖整个派发范围。
    pub fn with_sized_ray_passes<const N: usize>(
        mut self,
        following: &'a [&'a [u8]; N],
        extents: [[u32; 3]; N],
    ) -> Self {
        self = self.with_ray_passes(following);
        self.following_extents = extents.into();
        self
    }

    /// 为多次派发共用的 raygen 追加从零开始的通道号，SpecId 紧接原有常量。
    /// 单次派发替代入口、导引与前置通道不接收通道号。
    pub fn with_indexed_ray_passes(mut self, following: &'a [&'a [u8]]) -> Self {
        self = self.with_ray_passes(following);
        self.indexed_passes = true;
        self
    }

    /// 为多次派发提供一次派发的替代入口。它必须沿用相同的命中布局、特化常量和输出，
    /// 不得读取绑定 10。导引和前置通道保持不变，切换时无需重新上传场景。
    pub fn with_single_pass(mut self, raygen: &'a [u8]) -> Self {
        self.single = Some(raygen);
        self
    }

    /// 在指定后续 ray pass 前插入二维 compute。入口为 compute_main，绑定 5 和 10
    /// 分别提供逐帧参数和工作区。工作组尺寸须与 shader 声明一致，边界组由 shader 裁剪。
    pub fn with_compute_before(mut self, index: usize, shader: &'a [u8], group: [u32; 2]) -> Self {
        self.compute_before = Some((index, shader, group));
        self.compute_dispatches = &[];
        self
    }

    /// 为具有独立载荷的 RR 管线指定 raygen、miss、closest-hit。覆盖判定沿用主管线。
    /// Guide 必须写绑定 12..=17 的几何／反照率／两路运动；绑定 11 由主 PT 写入颜色。
    pub fn with_guide_stages(mut self, guides: Option<[&'a [u8]; 3]>) -> Self {
        self.guides = guides;
        self
    }

    /// 附加独立 raygen/miss/closest-hit 通道，顺序固定为 Guide → 本通道 → 主 PT。
    /// 共享材质记录、any-hit 和绑定布局；阶段间发布写入，调用方约定私有工作缓冲的记录格式。
    pub fn with_pre_trace_pass(mut self, stages: Option<[&'a [u8]; 3]>) -> Self {
        self.pre_trace = stages.map(|s| (s, true));
        self
    }

    /// 前置通道的 closest-hit 不依赖特化常量，所有记录共用默认入口。
    /// 通道顺序、SBT 槽位和 any-hit 的前缀与 with_pre_trace_pass 相同。
    pub fn with_uniform_pre_trace_pass(mut self, stages: Option<[&'a [u8]; 3]>) -> Self {
        self.pre_trace = stages.map(|s| (s, false));
        self
    }

    /// any-hit 仅读取键的前 count 列。相同前缀的记录共享同一个阶段。
    pub fn specialize_any_hit_prefix(mut self, count: usize) -> Self {
        self.any_hit_constants = count;
        self
    }
}

impl<'a> From<RayProgram<'a>> for RayProgramVariants<'a> {
    fn from(program: RayProgram<'a>) -> Self {
        program.with_hit_constants::<1>(&[])
    }
}

/// 分组 BLAS 的连续 quad 段。第 i 段用实例的 SBT 基址 + i，空段占位。
#[derive(Clone, Copy, Default)]
pub struct QuadGroup<'a> {
    pub count: u32,
    pub opaque: bool,
    pub opacity_indices: &'a [u32],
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

/// 请求或已协商的可选 RT 特性。Auto 只启用设备支持且应用请求的能力。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RayFeatures {
    pub opacity_micromap: bool,
    /// Auto 还要求驱动对 VK_EXT_ray_tracing_invocation_reorder 报告 REORDER 提示。
    pub shader_reorder: bool,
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
    /// 宿主已启用 EXT 重排特性，且驱动报告 REORDER 提示、本会话选择 SER。
    pub shader_reorder: bool,
    /// 宿主已启用 VK_KHR_ray_query 及 rayQuery 特性，允许临时切换到内联查询管线。
    pub ray_query: bool,
}

pub use dispatch::{RayGeometry, TemplateBuilder};

#[cfg(test)]
mod band_tests {
    use super::RayBands;

    #[test]
    fn ray_bands_cover_every_row_and_bound_scaled_launches() {
        let mut bands = RayBands {
            max_pixels: 8 * 1024 * 1024,
            max_extent: [u32::MAX; 2],
            stride: 92,
            scales: Box::new([[2, 2], [1, 1]]),
        };
        bands.constrain(u32::MAX, u32::MAX, [65536; 2]).unwrap();
        assert_eq!(bands.plan(3840, 2160).unwrap(), (2160, 763_084_800));
        assert_eq!(bands.plan(7680, 4320).unwrap(), (1080, 763_084_800));
        assert!(bands.plan(32769, 1).is_err());
        bands.constrain(92 * 100, 4 * 91, [256, 26]).unwrap();
        assert!(bands.plan(92, 1).is_err());
        for width in 1..=91 {
            for height in 1..=64 {
                let (rows, bytes) = bands.plan(width, height).unwrap();
                assert!(bytes <= 9200 && rows <= 13 && width * rows <= 91);
                let count = height.div_ceil(rows);
                assert_eq!(count, height.div_ceil(13.min(91 / width)));
                assert!((count - 1) * rows < height && height <= count * rows);
            }
        }
    }
}
