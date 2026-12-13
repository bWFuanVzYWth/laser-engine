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
#[cfg(feature = "egui")]
mod overlay;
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
mod reorder;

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
    pub(crate) miss_constants: &'a [u32],
    pub(crate) main_extent: Option<[u32; 2]>,
    pub(crate) pre_trace_extent: Option<[u32; 2]>,
    pub(crate) compute_before: Option<(usize, &'a [u8], [u32; 2])>,
    pub(crate) compute_dispatches: &'a [RayComputeDispatch],
    pub(crate) aabb_query: Option<(u64, u32)>,
    pub(crate) following: &'a [&'a [u8]],
    pub(crate) single: Option<&'a [u8]>,
    pub(crate) guides: Option<[&'a [u8]; 3]>,
    pub(crate) pre_trace: Option<[&'a [u8]; 3]>,
    pub(crate) any_hit_constants: usize,
    pub(crate) hit_constants: std::slice::ChunksExact<'a, u32>,
}

/// 多阶段光追中一次固定尺寸的计算派发，参数以四个 u32 推送给 shader。
#[derive(Clone, Copy)]
pub struct RayComputeDispatch {
    pub groups: [u32; 3],
    pub constants: [u32; 4],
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
            miss_constants: &[],
            following: &[],
            single: None,
            main_extent: None,
            pre_trace_extent: None,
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

    /// 单独指定前置射线 pass 的启动尺寸，供稀疏探测使用。默认跟随主视图分辨率。
    pub fn with_pre_trace_extent(mut self, width: u32, height: u32) -> Self {
        self.pre_trace_extent = Some([width, height]);
        self
    }

    /// 在首次后续 raygen 前，从工作区固定容量构建供绑定 36 查询的 AABB 加速结构。
    /// AABB 为连续六个 f32，记录步长 32 字节。主 raygen 或其后的 compute
    /// 必须逐帧初始化整张表，空记录的 min.x 写 NaN。
    pub fn with_aabb_query(mut self, workspace_offset: u64, capacity: u32) -> Self {
        self.aabb_query = Some((workspace_offset, capacity));
        self
    }

    /// 从 SpecId 0 起连续设置主通道及同一 miss 模块的后续通道常量。
    /// 独立的 Guide 和 pre-trace miss 模块保留其默认常量。
    pub fn with_miss_constants(mut self, values: &'a [u32]) -> Self {
        self.miss_constants = values;
        self
    }

    /// 按序追加全屏 raygen pass，复用 miss、hit 和描述符。相邻 pass 之间同步 shader 读写。
    /// 多 pass 可通过绑定 10 读写 allocate_shader_history 分配的工作区。
    pub fn with_ray_passes(mut self, following: &'a [&'a [u8]]) -> Self {
        self.following = following;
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

    /// 在后续 ray pass 前插入使用同一 compute_main 的固定派发序列。shader 使用绑定 5、
    /// 10 和 16 字节推送常量。序列不能为空，派发间同步工作区的读写。
    pub fn with_compute_sequence_before(
        mut self,
        index: usize,
        shader: &'a [u8],
        dispatches: &'a [RayComputeDispatch],
    ) -> Self {
        self.compute_before = Some((index, shader, [0; 2]));
        self.compute_dispatches = dispatches;
        self
    }

    /// 可选的 RR 光追管线。两阶段入口名与主管线相同，共用材质键、miss 和覆盖判定。
    /// 图像和身份缓冲的写入契约见 [`Self::with_guide_stages`]。
    pub fn with_reconstruction_guides(mut self, guides: Option<(&'a [u8], &'a [u8])>) -> Self {
        self.guides = guides.map(|(raygen, closest)| [raygen, self.program.miss, closest]);
        self
    }

    /// 为具有独立载荷的 RR 管线指定 raygen、miss、closest-hit。覆盖判定沿用主管线。
    /// Guide 必须写绑定 12..=17 的几何／反照率／两路运动；绑定 11 由主 PT 写入颜色。
    /// 仅在调用 [`RayDispatch::prepare_reconstruction_with_auxiliary`] 后，还须写绑定 32 的
    /// RGBA32F 反射终点反照率和绑定 33 的 R8_UNORM 历史失效掩码。此时绑定 34/35 为只读／
    /// 可写 uint4 身份记录；首项存 jitter.xy 浮点位模式和有效位 z，随后每像素两项由应用
    /// 解释 T/R 身份。提交成功后交换，应用不得跨帧保留裸引用。
    pub fn with_guide_stages(mut self, guides: Option<[&'a [u8]; 3]>) -> Self {
        self.guides = guides;
        self
    }

    /// 附加独立 raygen/miss/closest-hit 通道，顺序固定为 Guide → 本通道 → 主 PT。
    /// 共享材质记录、any-hit 和绑定布局；阶段间发布写入，调用方约定私有工作缓冲的记录格式。
    pub fn with_pre_trace_pass(mut self, stages: Option<[&'a [u8]; 3]>) -> Self {
        self.pre_trace = stages;
        self
    }

    /// 将各 SBT 记录的同一组 SpecId 同时传给 any-hit。默认仅特化 closest-hit。
    pub fn specialize_any_hit(self) -> Self {
        self.specialize_any_hit_prefix(usize::MAX)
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
}

pub use dispatch::{RayGeometry, TemplateBuilder};

#[cfg(feature = "streamline")]
impl BorrowedDevice {
    /// 描述借入设备的 RR 图形/计算队列。index 是 queue 在本 family 内的编号。
    /// 宿主创建逻辑设备时须启用 Streamline 所需扩展与特性。
    pub fn streamline_init(&self, queue_index: u32) -> streamline::Init {
        streamline::Init {
            instance: self.instance,
            physical_device: self.physical,
            device: self.device,
            queue_family: self.family,
            queue_index,
        }
    }
}
