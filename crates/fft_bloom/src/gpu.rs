//! 原生 Slang SPIR-V 泛光录制器。管线在设备准备时建立，视图按 FFT 尺寸复用频谱与工作区。

use super::{APERTURE_SIDE, Aperture, CORE_RADIUS, Kernel, Settings};
use crate::rect::{RectFilter, upload_kernel};
use laser_compute::{
    Binding, Bindings, CommandEncoder, ComputePipeline, Dispatch, ImageFormat, Shader, wgpu::Buffer,
};
pub use laser_compute::{Context, Image, ImagePasses};

type AxisShaders<'a, const N: usize> = (u32, u32, [Shader<'a>; N]);

/// 匹配的矩形 FFT 轴程序。由构建表产生，保证长度、工作组、频率排列与三个颜色的存储协议一致。
#[derive(Clone, Copy)]
pub struct RectPrograms<'a> {
    pub(crate) rows: &'a [AxisShaders<'a, 3>],
    pub(crate) columns: &'a [AxisShaders<'a, 2>],
}

impl<'a> RectPrograms<'a> {
    /// 按轴和长度的构建顺序枚举着色器，供核对实际执行的 SPIR-V 指纹。
    pub fn shaders(self) -> impl Iterator<Item = Shader<'a>> {
        self.rows
            .iter()
            .flat_map(|(_, _, shaders)| *shaders)
            .chain(self.columns.iter().flat_map(|(_, _, shaders)| *shaders))
    }
}

include!(concat!(env!("OUT_DIR"), "/rect_programs.rs"));

/// 同一版本的 Slang 程序。普通块和宽块使用相同的线性卷积、颜色与补零约定。
#[derive(Clone, Copy)]
pub struct Programs<'a> {
    /// 256、512、1024 点变换。
    compact: FftPrograms<'a>,
    /// 4096 点变换，256 线程共用 16 KiB 组内存。
    wide: FftPrograms<'a>,
    /// 大光学核的矩形变换。传入 `None` 时用方形变换作为独立对照。
    pub rectangular: Option<RectPrograms<'a>>,
}

impl Programs<'_> {
    /// 枚举实际编译的方形 FFT 程序，供运行记录校验指纹。
    pub fn square_shaders(&self) -> impl Iterator<Item = Shader<'_>> {
        [self.compact, self.wide].into_iter().flat_map(|p| {
            [
                p.kernel_rows,
                p.kernel_columns,
                p.forward_rows,
                p.filter_columns,
                p.composite_rows,
            ]
        })
    }
}

/// 一种 FFT 块尺寸的频谱准备与逐帧计算入口，须与对应资源布局配套。
#[derive(Clone, Copy)]
struct FftPrograms<'a> {
    /// `kernel_rows_main`，核的行正变换。
    pub kernel_rows: Shader<'a>,
    /// `kernel_columns_main`，核的列正变换。
    pub kernel_columns: Shader<'a>,
    /// `forward_rows_main`，提取高光并对行做正变换。
    pub forward_rows: Shader<'a>,
    /// `filter_columns_main`，列正变换、复数频谱相乘与列逆变换。
    pub filter_columns: Shader<'a>,
    /// `composite_rows_main`，行逆变换、裁去重叠边缘并叠加原图。
    pub composite_rows: Shader<'a>,
}

/// GPU 回归与 4K benchmark 共用的生产泛光入口。
pub const PROGRAMS: Programs<'static> = Programs {
    rectangular: Some(RECT_PROGRAMS),
    compact: FftPrograms {
        kernel_rows: Shader {
            spirv: include_bytes!(concat!(env!("OUT_DIR"), "/kernel_rows.spv")),
            entry: c"kernel_rows_main",
        },
        kernel_columns: Shader {
            spirv: include_bytes!(concat!(env!("OUT_DIR"), "/kernel_columns.spv")),
            entry: c"kernel_columns_main",
        },
        forward_rows: Shader {
            spirv: include_bytes!(concat!(env!("OUT_DIR"), "/forward_rows.spv")),
            entry: c"forward_rows_main",
        },
        filter_columns: Shader {
            spirv: include_bytes!(concat!(env!("OUT_DIR"), "/filter_columns.spv")),
            entry: c"filter_columns_main",
        },
        composite_rows: Shader {
            spirv: include_bytes!(concat!(env!("OUT_DIR"), "/composite_rows.spv")),
            entry: c"composite_rows_main",
        },
    },
    wide: FftPrograms {
        kernel_rows: Shader {
            spirv: include_bytes!(concat!(env!("OUT_DIR"), "/wide_kernel_rows.spv")),
            entry: c"wide_kernel_rows_main",
        },
        kernel_columns: Shader {
            spirv: include_bytes!(concat!(env!("OUT_DIR"), "/wide_kernel_columns.spv")),
            entry: c"wide_kernel_columns_main",
        },
        forward_rows: Shader {
            spirv: include_bytes!(concat!(env!("OUT_DIR"), "/wide_forward_rows.spv")),
            entry: c"wide_forward_rows_main",
        },
        filter_columns: Shader {
            spirv: include_bytes!(concat!(env!("OUT_DIR"), "/wide_filter_columns.spv")),
            entry: c"wide_filter_columns_main",
        },
        composite_rows: Shader {
            spirv: include_bytes!(concat!(env!("OUT_DIR"), "/wide_composite_rows.spv")),
            entry: c"wide_composite_rows_main",
        },
    },
};

struct Parameters {
    radius: [u32; 2],
    size: u32,
    settings: Settings,
    center: [f32; 3],
}

impl Parameters {
    // 小视图和窄条带可能只用一个小块。估算整幅图的 N² log₂N 工作量，
    // 计入最后一个不足整块的边缘。各候选均可从已有频谱取整数步长的样本。
    fn view_size(&self, width: u32, height: u32) -> u32 {
        if self.size == 4096 {
            return self.size;
        }
        let [rx, ry] = self.radius;
        [256u32, 512, 1024]
            .into_iter()
            .filter(|&n| n <= self.size && n > 2 * rx.max(ry))
            .min_by_key(|&n| {
                let columns = width.div_ceil(n - 2 * rx);
                let rows = height.div_ceil(n - 2 * ry);
                u64::from(columns) * u64::from(rows) * u64::from(n * n * n.ilog2())
            })
            .expect("prepared compact spectrum always fits its kernel")
    }

    fn upload(
        &self,
        context: &Context,
        tile_size: u32,
        origin: [u32; 2],
        accumulate: bool,
    ) -> Result<Buffer, laser_compute::Error> {
        let [rx, ry] = self.radius;
        let [threshold, intensity] = self.settings.to_array().map(f32::to_bits);
        let [r, g, b] = self.center.map(f32::to_bits);
        let words = [
            rx,
            ry,
            tile_size,
            u32::from(self.settings.optical),
            threshold,
            intensity,
            r,
            g,
            b,
            origin[1],
            origin[0],
            u32::from(accumulate),
            self.size / tile_size,
            0, // Parameters 中 uint2 的对齐填充
        ];
        context.upload(words.map(u32::to_le_bytes).as_flattened())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Support {
    Full,
    Wings,
    Core,
}

struct Pass {
    spectrum: Image,
    parameters: Parameters,
    pipelines: [ComputePipeline; 3],
}

/// 设备级核频谱和管线。大光学核按位移拆成互不重叠的中心与远翼，分别以原始权重卷积。
/// 两个结果在场景线性空间相加，避免单精度 FFT 把太阳核心的舍入误差带入微弱远翼。
pub struct Filter {
    main: MainPass,
    core: Option<Pass>,
}

enum MainPass {
    Complex {
        pass: Pass,
        wide_work: Option<Image>,
    },
    Rectangular {
        filter: RectFilter,
        weights: Buffer,
    },
}

impl Filter {
    /// 放弃上次绑定的矩形频谱和工作图。已发布视图和在途命令按各自生命周期保活它们。
    /// 设备管线与标定权重可在重新启用时复用，下一次绑定按当时的视图尺寸准备。
    pub fn release_rectangle(&mut self) {
        if let MainPass::Rectangular { filter: rect, .. } = &mut self.main {
            rect.release_workspace();
        }
    }

    /// 同步准备管线与固定核。大光学核保留完整空间权重，所选矩形的频谱在绑定视图时准备。
    /// 函数返回后可以释放 CPU 光斑。
    /// # Errors
    /// 设备资源、SPIR-V、提交与等待错误逐层返回。临时资源由本次调用持有。
    pub fn new(
        context: &Context,
        programs: Programs<'_>,
        kernel: &Kernel,
        settings: Settings,
    ) -> Result<Self, laser_compute::Error> {
        let [width, height] = kernel.extent();
        let wide = width.max(height) > 513;
        let split = wide && settings.optical;
        let placeholder = Image::new(context, [1; 3], ImageFormat::Rgba32Float)?;
        let rectangular = programs.rectangular.filter(|_| split);
        let main = if let Some(rectangular) = rectangular {
            let weights = upload_kernel(context, kernel)?;
            MainPass::Rectangular {
                weights,
                filter: RectFilter::new(
                    context,
                    rectangular,
                    [width / 2, height / 2],
                    &placeholder,
                )?,
            }
        } else {
            let wide_work = if wide {
                if context.max_compute_group_width() < 256 {
                    return Err(laser_compute::Error::Unsupported(
                        "宽复数 FFT 需要每组至少 256 个线程",
                    ));
                }
                Some(Image::new(
                    context,
                    [4098, 4096, 1],
                    ImageFormat::Rgba32Float,
                )?)
            } else {
                None
            };
            let pass = Pass::new(
                context,
                programs,
                kernel,
                settings,
                if split { Support::Wings } else { Support::Full },
                &placeholder,
            )?;
            MainPass::Complex { pass, wide_work }
        };
        let core = if split {
            Some(Pass::new(
                context,
                programs,
                kernel,
                settings,
                Support::Core,
                &placeholder,
            )?)
        } else {
            None
        };
        Ok(Self { main, core })
    }

    /// 绑定二维线性 HDR 输入与同尺寸输出。普通核按 128 MiB 预算分条带。
    /// 大光学核选择容纳有效像素的矩形，较大视图按重叠块执行。同一计划的视图在同一队列串行复用工作图。
    /// 跨计划只缓存最近一个矩形，旧视图的绑定与已提交命令分别保活其资源直到释放或完成。
    /// 每个视图独占输出。画外补黑，落在视图之外的光量自然丢失。
    /// # Errors
    /// 设备归属、尺寸溢出、分配及描述符绑定失败时返回错误。
    pub fn bind(
        &mut self,
        context: &Context,
        input: &Image,
    ) -> Result<Bloom, laser_compute::Error> {
        bind_passes(
            context,
            input,
            self.core.as_ref(),
            |context, output, passes| match &mut self.main {
                MainPass::Complex { pass, wide_work } => {
                    pass.bind(context, input, output, wide_work.as_ref(), false, passes)?;
                    Ok((wide_work.clone(), None))
                }
                MainPass::Rectangular { filter, weights } => {
                    let (work, extent) = filter.bind(context, input, output, passes, |_| {
                        Ok::<_, laser_compute::Error>(weights.clone())
                    })?;
                    Ok((Some(work), Some(extent)))
                }
            },
        )
    }
}

/// 可切换的标定镜头。同一设备共享矩形 FFT 管线，仅当前光瞳持有视图尺寸的频谱与工作图。
pub struct Lens {
    rect: RectFilter,
    cores: [Pass; 2],
    aperture: Aperture,
}

impl Lens {
    /// 预备各光瞳的中心频谱与管线，默认使用相机光圈。绑定视图时上传所选镜头的完整核。
    /// # Errors
    /// 缺少矩形程序、设备不支持所需 FFT 尺寸或资源准备失败时返回底层错误。
    pub fn new(context: &Context, programs: Programs<'_>) -> Result<Self, crate::Error> {
        let rectangular = programs
            .rectangular
            .ok_or(laser_compute::Error::Unsupported(
                "标定镜头需要矩形 FFT 程序",
            ))?;
        let placeholder = Image::new(context, [1; 3], ImageFormat::Rgba32Float)?;
        let extent = [APERTURE_SIDE as u32; 2];
        let aperture = Aperture::default();
        let rect = RectFilter::new(context, rectangular, extent.map(|n| n / 2), &placeholder)?;
        let core = |shape: Aperture| {
            let pixels = shape.core_rgb32le().as_chunks::<12>().0;
            Pass::from_weights(
                context,
                programs,
                [crate::aperture_layout::CORE_SIDE as u32; 2],
                |at| std::array::from_fn(|c| f32::from_le_bytes(pixels[at].as_chunks::<4>().0[c])),
                Settings::OPTICAL,
                Support::Core,
                &placeholder,
            )
        };
        Ok(Self {
            rect,
            cores: [core(Aperture::Camera)?, core(Aperture::Pupil)?],
            aperture,
        })
    }

    /// 选择既有光瞳；形状变化时撤下矩形缓存并返回 true。已录制视图保有原频谱，须重新绑定才能使用新光瞳。
    pub fn select(&mut self, aperture: Aperture) -> bool {
        if self.aperture == aperture {
            return false;
        }
        self.rect.release_workspace();
        self.aperture = aperture;
        true
    }

    /// 撤下矩形工作区，保留光瞳选择和设备管线。旧视图与在途命令按各自的完成边界回收。
    pub fn release_rectangle(&mut self) {
        self.rect.release_workspace();
    }

    /// 绑定场景线性 HDR 输入，完整分辨率、黑色画外与输出所有权同 [`Filter::bind`]。
    /// # Errors
    /// 设备、图像、临时上传、矩形频谱准备或描述符绑定错误逐层返回。
    pub fn bind(&mut self, context: &Context, input: &Image) -> Result<Bloom, crate::Error> {
        let core = match self.aperture {
            Aperture::Camera => &self.cores[0],
            Aperture::Pupil => &self.cores[1],
        };
        bind_passes(context, input, Some(core), |ctx, output, passes| {
            let (work, extent) = self.rect.bind(
                ctx,
                input,
                output,
                passes,
                |ctx| -> Result<_, crate::Error> { Ok(ctx.upload(&self.aperture.rgb32le()?)?) },
            )?;
            Ok((Some(work), Some(extent)))
        })
    }
}

fn bind_passes<E: From<laser_compute::Error>>(
    context: &Context,
    input: &Image,
    core: Option<&Pass>,
    main: impl FnOnce(
        &Context,
        &Image,
        &mut Vec<Dispatch>,
    ) -> Result<(Option<Image>, Option<[u32; 2]>), E>,
) -> Result<Bloom, E> {
    let [width, height, depth] = input.extent();
    if depth != 1 {
        return Err(laser_compute::Error::InvalidArgument("泛光输入须为二维图像").into());
    }
    let output = Image::new(context, input.extent(), ImageFormat::Rgba32Float)?;
    let mut passes = Vec::new();
    // 任意两个可见像素的位移都落在中心区内时，远翼的贡献严格为零。
    let has_main = core.is_none() || width.max(height) > CORE_RADIUS + 1;
    let (work, fft_rectangle) = if has_main {
        main(context, &output, &mut passes)?
    } else {
        (None, None)
    };
    if let Some(core) = core {
        core.bind(
            context,
            input,
            &output,
            work.as_ref(),
            has_main,
            &mut passes,
        )?;
    }
    Ok(Bloom {
        image: ImagePasses::new(output, passes),
        fft_rectangle,
    })
}

impl Pass {
    fn new(
        context: &Context,
        programs: Programs<'_>,
        kernel: &Kernel,
        settings: Settings,
        support: Support,
        placeholder: &Image,
    ) -> Result<Self, laser_compute::Error> {
        let channels = kernel.channels();
        Self::from_weights(
            context,
            programs,
            kernel.extent(),
            |at| channels.map(|ch| ch[at]),
            settings,
            support,
            placeholder,
        )
    }

    fn from_weights(
        context: &Context,
        programs: Programs<'_>,
        full: [u32; 2],
        weight: impl Fn(usize) -> [f32; 3],
        settings: Settings,
        support: Support,
        placeholder: &Image,
    ) -> Result<Self, laser_compute::Error> {
        let middle = full.map(|v| v / 2);
        let radius = if support == Support::Core {
            middle.map(|v| v.min(CORE_RADIUS))
        } else {
            middle
        };
        let [width, height] = radius.map(|v| 2 * v + 1);
        let (size, programs) = if width.max(height) <= 513 {
            // overlap-save 只保留去掉两侧半径后的区域。若有效面积不足一半，
            // 将两轴同时加倍，减少相邻块反复变换同一片输入的开销。
            let size = (2 * (width.max(height) - 1)).next_power_of_two().max(256);
            let [valid_x, valid_y] = radius.map(|r| size - 2 * r);
            let size = if size < 1024 && 2 * valid_x * valid_y < size * size {
                2 * size
            } else {
                size
            };
            (size, programs.compact)
        } else {
            (4096, programs.wide)
        };
        let center = if support == Support::Wings {
            [0.; 3]
        } else {
            weight((middle[1] * full[0] + middle[0]) as usize)
        };
        let params = Parameters {
            radius,
            size,
            settings,
            center,
        };
        let parameters = params.upload(context, size, [0; 2], false)?;
        let mut spatial = Vec::new();
        spatial.try_reserve_exact((width * height) as usize)?;
        for y in 0..height {
            for x in 0..width {
                let empty = support == Support::Wings
                    && x.abs_diff(radius[0]).max(y.abs_diff(radius[1])) <= CORE_RADIUS;
                let index = (y + middle[1] - radius[1]) * full[0] + x + middle[0] - radius[0];
                spatial.push(if empty {
                    [[0; 4]; 3]
                } else {
                    weight(index as usize).map(f32::to_le_bytes)
                });
            }
        }
        let weights = context.upload(spatial.as_flattened().as_flattened())?;
        let spectrum = Image::new(context, [size + 2, size, 1], ImageFormat::Rgba32Float)?;
        let bindings = Bindings::new(
            context,
            &[
                Binding::StorageImage(&spectrum),
                Binding::StorageBuffer(&parameters),
                Binding::StorageBuffer(&weights),
            ],
        )?;
        // SAFETY: 程序表只包含本 crate 的 Slang 入口，频谱、参数和权重布局与其声明对应。
        let rows = unsafe { ComputePipeline::new(context, &bindings, programs.kernel_rows) }?;
        let columns = unsafe { ComputePipeline::new(context, &bindings, programs.kernel_columns) }?;
        let mut commands = context.encoder();
        {
            let mut pass = commands.begin_compute_pass(&Default::default());
            rows.bind(&bindings, [size, 1, 1]).record(&mut pass);
            columns.bind(&bindings, [size + 2, 1, 1]).record(&mut pass);
        }
        context.submit_and_wait(commands)?;
        let bindings = frame_bindings(
            context,
            &spectrum,
            &parameters,
            placeholder,
            placeholder,
            placeholder,
        )?;
        Ok(Self {
            spectrum,
            parameters: params,
            // SAFETY: 三个帧入口共用 frame_bindings 的布局，派发范围由 bind 决定。
            pipelines: [
                unsafe { ComputePipeline::new(context, &bindings, programs.forward_rows) }?,
                unsafe { ComputePipeline::new(context, &bindings, programs.filter_columns) }?,
                unsafe { ComputePipeline::new(context, &bindings, programs.composite_rows) }?,
            ],
        })
    }

    fn bind(
        &self,
        context: &Context,
        input: &Image,
        output: &Image,
        shared: Option<&Image>,
        accumulate: bool,
        passes: &mut Vec<Dispatch>,
    ) -> Result<(), laser_compute::Error> {
        let [width, height, _] = input.extent();
        let size = self.parameters.view_size(width, height);
        let [sx, sy] = self.parameters.radius.map(|r| size - 2 * r);
        let nx = width.div_ceil(sx);
        let ny = height.div_ceil(sy);
        let local_work;
        let work = if let Some(work) = shared {
            work
        } else {
            let limit = context.max_image_dimension_2d();
            let tile_width = size + 2;
            let budget = 128u64 << 20;
            let tile_bytes = u64::from(tile_width * size) * 16;
            let columns = nx
                .min(limit / tile_width)
                .min((budget / tile_bytes).max(1) as u32);
            let work_width = columns * tile_width;
            let row_bytes = u64::from(work_width) * u64::from(size) * 16;
            let rows = (budget / row_bytes).clamp(1, u64::from(ny.min(limit / size))) as u32;
            local_work = Image::new(
                context,
                [work_width, size * rows, 1],
                ImageFormat::Rgba32Float,
            )?;
            &local_work
        };
        let [w, h, _] = work.extent();
        let batch_x = w / (size + 2);
        let batch_y = h / size;
        passes
            .try_reserve_exact(3 * nx.div_ceil(batch_x) as usize * ny.div_ceil(batch_y) as usize)?;
        let [rows, columns, composite] = &self.pipelines;
        for top in (0..ny).step_by(batch_y as usize) {
            for left in (0..nx).step_by(batch_x as usize) {
                let tile_rows = batch_y.min(ny - top);
                let parameters =
                    self.parameters
                        .upload(context, size, [left * sx, top * sy], accumulate)?;
                let bindings =
                    frame_bindings(context, &self.spectrum, &parameters, input, work, output)?;
                let columns_in_strip = batch_x.min(nx - left);
                passes.extend([
                    rows.bind(&bindings, [columns_in_strip, tile_rows * size, 1]),
                    columns.bind(&bindings, [columns_in_strip * (size + 2), tile_rows, 1]),
                    composite.bind(
                        &bindings,
                        [columns_in_strip, (height - top * sy).min(tile_rows * sy), 1],
                    ),
                ]);
            }
        }
        Ok(())
    }
}

fn frame_bindings(
    context: &Context,
    spectrum: &Image,
    parameters: &Buffer,
    input: &Image,
    work: &Image,
    output: &Image,
) -> Result<Bindings, laser_compute::Error> {
    Bindings::new(
        context,
        &[
            Binding::StorageImage(spectrum),
            Binding::StorageBuffer(parameters),
            Binding::SampledImage(input),
            Binding::StorageImage(work),
            Binding::StorageImage(output),
        ],
    )
}

/// 单一输入视图的帧资源，绑定时固定各级管线、工作组与输出。
/// 绑定组保活输入、中间图和管线，在同一队列按生产、泛光、消费顺序提交。
pub struct Bloom {
    image: ImagePasses,
    fft_rectangle: Option<[u32; 2]>,
}

impl Bloom {
    /// 为独立视图同步准备光斑与工作区。视图改变尺寸时可通过 [`Filter`] 复用准备结果。
    /// # Errors
    /// 核或视图的设备资源准备失败时返回底层错误。
    pub fn new(
        context: &Context,
        programs: Programs<'_>,
        input: &Image,
        kernel: &Kernel,
        settings: Settings,
    ) -> Result<Self, laser_compute::Error> {
        Filter::new(context, programs, kernel, settings)?.bind(context, input)
    }

    /// 合成结果的设备图像，首次帧命令执行完毕后有效，每次运行覆盖全部像素。
    pub fn output(&self) -> &Image {
        self.image.output()
    }

    /// 本视图远翼 FFT 的宽和高。紧凑核或通用复数路径返回 `None`。
    pub const fn fft_rectangle(&self) -> Option<[u32; 2]> {
        self.fft_rectangle
    }

    /// 按滤波器的生产顺序追加各计算阶段及其依赖屏障。提交、完成与回收由宿主负责。
    /// 编码器须属于创建视图的设备。
    pub fn record_into(&self, commands: &mut CommandEncoder) {
        self.image.record_into(commands)
    }
}

impl From<Bloom> for ImagePasses {
    fn from(view: Bloom) -> Self {
        view.image
    }
}
