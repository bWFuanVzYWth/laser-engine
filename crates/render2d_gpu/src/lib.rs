//! 有序二维批次。字形曲线与实例一同交接，帧可重试，不依赖前一帧是否提交。
use render2d::{
    Color, DrawList, DrawOp, OutlineSegment, Rect,
    text::{OutlineKey, TextSystem},
};
use std::ops::Range;
/// 与 wgpu-hal 存储绑定范围一致，向下对齐到完整的 32 位字。
pub const MAX_BUFFER_BYTES: usize = i32::MAX as usize & !3;
const MAX_WORDS: usize = MAX_BUFFER_BYTES / 4;

fn check_len<T>(count: usize) -> Result<(), Error> {
    let bytes = count.saturating_mul(size_of::<T>());
    if bytes > MAX_BUFFER_BYTES {
        return Err(Error::BufferTooLarge {
            bytes,
            limit: MAX_BUFFER_BYTES,
        });
    }
    Ok(())
}

mod axis;
mod layout;
/// 设备分桶的局部计数、全局归并、槽序生成、子行索引、密集子区积分、矩形排列与跳变重建。
pub const DEVICE_BINS: [&[u8]; 7] = {
    let mut codes: [&[u8]; 7] = [&[]; 7];
    let mut i = 0;
    while i < BinKernel::ALL.len() {
        codes[i] = BinKernel::ALL[i].shader();
        i += 1;
    }
    codes
};
impl BinKernel {
    /// 对应设备阶段的 SPIR-V，入口名由 entry 给出。
    pub const fn shader(self) -> &'static [u8] {
        match self {
            Self::Count => include_bytes!(concat!(env!("OUT_DIR"), "/bin_count.spv")),
            Self::Scan => include_bytes!(concat!(env!("OUT_DIR"), "/bin_scan.spv")),
            Self::Scatter => include_bytes!(concat!(env!("OUT_DIR"), "/bin_scatter.spv")),
            Self::Rows => include_bytes!(concat!(env!("OUT_DIR"), "/bin_rows.spv")),
            Self::Split => include_bytes!(concat!(env!("OUT_DIR"), "/bin_split.spv")),
            Self::Rect => include_bytes!(concat!(env!("OUT_DIR"), "/bin_rect.spv")),
            Self::Jump => include_bytes!(concat!(env!("OUT_DIR"), "/bin_jump.spv")),
        }
    }
}
/// 解析颜色跳变片段的 Mitchell 重建。
pub const JUMP: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/jump.spv"));
/// 解析颜色跳变片段的 Box 积分。
pub const JUMP_BOX: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/jump_box.spv"));
mod jump;
mod jump_bins;
mod jump_curve;
mod jump_order;
mod jump_polynomial;
mod jump_rect;
mod jump_sweep;
mod roots;
pub use axis::{AxisMode, AxisStats};
pub use jump_sweep::JumpStats;
/// 可选的主机分阶段采样，单位微秒。并行区间记录墙钟，各带单列，不叠加到墙钟。
#[derive(Default, Debug, Clone)]
pub struct JumpProfile {
    pub geometry: u64,
    pub input: u64,
    pub rects: u64,
    pub partition: u64,
    pub parallel: u64,
    pub merge: u64,
    pub serial_scan: u64,
    pub serial_pack: u64,
    pub bands: Vec<BandProfile>,
}
/// 单带的扫描与打包开销，包含其独占工作区分配。
#[derive(Default, Debug, Clone, Copy)]
pub struct BandProfile {
    pub edges: usize,
    pub swaps: usize,
    pub updates: usize,
    pub refs: usize,
    pub scan: u64,
    pub pack: u64,
}
impl Frame2d {
    /// 开启逐帧主机分析。默认不读时钟，缓存整帧命中时各项为零。
    pub fn set_jump_profiling(&mut self, enabled: bool) {
        self.profile = enabled.then(JumpProfile::default);
    }
    /// 仅成功的准备结果可读取。
    pub fn jump_profile(&self) -> Option<&JumpProfile> {
        if self.extent.contains(&0) {
            None
        } else {
            self.profile.as_ref()
        }
    }
}
fn elapsed(start: Option<std::time::Instant>) -> u64 {
    start.map_or(0, |t| t.elapsed().as_micros() as u64)
}
/// 单轴实验管线 axis_grid。
pub const AXIS_GRID: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/axis_grid.spv"));
/// 单轴实验管线 axis_project。
pub const AXIS_PROJECT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/axis_project.spv"));
/// 单轴实验管线 axis_rows。
pub const AXIS_ROWS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/axis_rows.spv"));
/// 单轴行任务 pack。
pub const AXIS_PACK: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/axis_pack.spv"));
/// 单轴行任务 narrow。
pub const AXIS_NARROW: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/axis_narrow.spv"));
/// 四行交织的垂直重建。
pub const AXIS_STRIPE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/axis_stripe.spv"));
/// 单轴实验管线 axis_vertical。
pub const AXIS_VERTICAL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/axis_vertical.spv"));
/// 单轴实验管线 axis_cell。
pub const AXIS_CELL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/axis_cell.spv"));
mod plan;
pub use plan::{
    BinKernel, BinPlan, BinStreams, Dispatch, FramePlan, Kernel, Launch, Options, Planner, Publish,
    Work,
};
mod cache;
pub use cache::{TileCache, TilePlan};
mod glyph;
mod grid;
mod raster;
pub use raster::{AreaPlan, StampPlan, StampScratch};
mod slots;
mod spatial;
mod tiles;
mod topology;
/// 二维实例展开入口。
pub const VERTEX: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/vertex.spv"));
/// 只读取已重建的有符号 FP16 前景，不引入解析求值的寄存器需求。
pub const FILTERED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/filtered.spv"));

/// 线性预乘颜色重建。Mitchell 在所有二维遮挡完成后、与背景合成之前执行。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReconstructionFilter {
    /// 单像素方框积分。
    Box,
    /// B=C=1/3，半径 2 物理像素，每轴 4 个解析子区域。
    #[default]
    Mitchell,
}
/// 已验证互不遮挡且无局部裁剪的路径块。
pub const PATH_MITCHELL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/path.spv"));

/// 实验性独立路径入口，沿扫描行累加有向边贡献。
pub const EDGE_MITCHELL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/edge.spv"));

/// 查询字形空间分类的逐格入口。
pub const SPATIAL_MITCHELL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/spatial.spv"));
/// 查询字形空间分类的逐边入口。
pub const SPATIAL_EDGE_MITCHELL: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/spatial_edge.spv"));

/// 带有同帧面积复用的独立路径、空间分类管线。
pub const REUSE_MITCHELL: [&[u8]; 2] = [
    include_bytes!(concat!(env!("OUT_DIR"), "/reuse_path.spv")),
    include_bytes!(concat!(env!("OUT_DIR"), "/reuse_spatial.spv")),
];
/// 将重复路径的子格面积预计算到交点缓冲末尾。
pub const AREA: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/area.spv"));

/// 每工作组独立计算一个小路径的解析覆盖与重建。
pub const GLYPH: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/glyph.spv"));
/// 读取按路径紧凑存储的单通道重建值。
pub const GLYPH_GATHER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/glyph_gather.spv"));
/// 从面积表重建带负瓣的单通道字形。
pub const STAMP: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/stamp.spv"));
/// 将已重建的字形按实例着色并写回独立块。
pub const GATHER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/gather.spv"));

/// 单字形工作组专用，按网格线保存一个 FP32 参数。
pub const GLYPH_GRID: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/glyph_grid.spv"));
/// Mitchell 子区域与单调曲线的交点预计算。
pub const GRID: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/grid.spv"));

/// 由本帧规划器生成的只读实例记录。内部字段与当前帧的目录一同解释。
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Instance {
    // 平行四边形用 rect.zw 与 params.yz 存两条边。设备区间用 rect.z 存宽，rect.w 位存子行槽号。
    rect: [f32; 4],
    color: [f32; 4],
    // 普通路径的 w 为本帧交点表槽位，0 表示直接求根。
    // 路径表、分区首尾、跳变表和求交表偏移按 u32 原位存储，不参与浮点运算。
    params: [f32; 4],
}
const _: () = assert!(size_of::<Instance>() == 48);

/// 共用物理裁剪的连续实例。
#[derive(Clone, Debug)]
pub struct Batch {
    /// 左上角与尺寸。
    pub clip: [u32; 4],
    /// 精确物理边界，依次为左、上、右、下。整数裁剪仅用于粗剔除。
    pub bounds: [f32; 4],
    /// 保留原透明绘制顺序。
    pub range: Range<u32>,
}
/// 不可绘制的输入。
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Scene(#[from] render2d::SceneError),
    #[error(transparent)]
    Text(#[from] render2d::text::TextError),
    #[error("invalid scale, extent or glyph owner")]
    Invalid,
    #[error("could not allocate outline identity")]
    Identity,
    /// 单个缓冲所需字节数超过可绑定范围。
    #[error("2D buffer requires {bytes} bytes, limit is {limit} bytes")]
    BufferTooLarge { bytes: usize, limit: usize },
    #[error("2D frame exceeds capacity")]
    Capacity,
    #[error("external images are not registered")]
    Image,
    #[error("edge order could not be certified within the event budget")]
    JumpPredicate,
}
/// 独占临时数组，重新准备时复用容量。跨帧只追加新字形，达到保留上限后整代回收。
#[derive(Default)]
pub struct Frame2d {
    runs: layout::RunLayout,
    jump_stats: jump_sweep::Counters,
    profile: Option<JumpProfile>,
    device_bins: bool,
    rect_bins: bool,
    device_words: u32,
    axis_mode: AxisMode,
    axes: axis::Axes,
    axis_tail: Vec<u32>,
    axis_plan: Option<(Work, u64)>,
    cache_enabled: bool,
    compiled: Option<DrawList>,
    direct: bool,
    filter: ReconstructionFilter,
    instances: Vec<Instance>,
    batches: Vec<Batch>,
    tiles: tiles::Tiles,
    grid: grid::Grid,
    rasters: raster::Rasters,
    next_grid_budget: Option<u64>,
    grid_budget: Option<u64>,
    words: Vec<u32>,
    transient: Option<usize>,
    paths: Vec<(usize, Range<usize>, render2d::PathStyle)>,
    partitions: Vec<(usize, Range<usize>)>,
    outline_id: u64,
    font: Option<render2d::text::TextSystemId>,
    spatial: Option<spatial::Index>,
    keys: Vec<(OutlineKey, Option<glyph::Glyph>)>,
    scratch: Vec<OutlineSegment>,
    pieces: Vec<glyph::Piece>,
    order: Vec<usize>,
    extent: [u32; 2],
    scale: f32,
}
fn glyph_instance(g: render2d::GlyphRequest, t: glyph::Glyph) -> Result<Instance, Error> {
    let em = f32::from_bits(g.cache_key.font_size_bits) / g.scale;
    if !em.is_finite() || em <= 0. {
        return Err(Error::Invalid);
    }
    Ok(Instance {
        rect: [
            g.origin.x + t.origin[0] * em,
            g.origin.y + t.origin[1] * em,
            t.size[0] * em,
            t.size[1] * em,
        ],
        color: g.color.to_array(),
        params: [1., f32::from_bits(t.table), t.bands as f32, 0.],
    })
}
fn scissor(clip: Rect, scale: f32, extent: [u32; 2]) -> Option<[u32; 4]> {
    let x = (clip.x * scale).floor() as u32;
    let y = (clip.y * scale).floor() as u32;
    let r = ((clip.right() * scale).ceil() as u32).min(extent[0]);
    let b = ((clip.bottom() * scale).ceil() as u32).min(extent[1]);
    (!clip.is_empty() && r > x && b > y).then(|| [x, y, r - x, b - y])
}
impl Frame2d {
    /// 允许支持设备分桶的后端使用紧凑横向区间。影响下次准备，不能混用两种布局。
    pub fn set_device_bins(&mut self, enabled: bool) {
        if self.device_bins != enabled {
            self.compiled = None;
        }
        self.device_bins = enabled;
    }
    /// 下次准备允许设备直接排列矩形。需要同时启用设备分桶。
    pub fn set_rect_bins(&mut self, enabled: bool) {
        if self.rect_bins != enabled {
            self.compiled = None;
        }
        self.rect_bins = enabled;
    }
    /// 当前帧设备分桶所需的临时字节数。零表示常规块表。
    pub fn device_bin_bytes(&self) -> u64 {
        if self.extent.contains(&0) {
            0
        } else {
            u64::from(self.device_words) * 4
        }
    }
    /// 下次准备时尝试单轴求交。启用设备图块缓存或不满足独立性时使用常规计划。
    pub fn set_axis_mode(&mut self, mode: AxisMode) {
        if self.axis_mode != mode {
            self.compiled = None;
            self.axis_mode = mode;
        }
    }
    /// 实验性两级字形分类。仅在单位缩放的独立路径调度中使用。
    pub fn with_spatial_index() -> Self {
        Self {
            spatial: Some(Default::default()),
            ..Self::default()
        }
    }
    /// 已登记的字形数和分类表的有效字节数，不含 CPU 容器预留空间。
    pub fn spatial_stats(&self) -> (usize, usize) {
        self.spatial.as_ref().map_or((0, 0), spatial::Index::stats)
    }
    /// 允许完整 CPU 和 Mitchell 前景快照复用。仅直接积分允许跨帧局部更新。
    pub fn set_cache_enabled(&mut self, enabled: bool) {
        self.cache_enabled = enabled;
        if !enabled {
            self.compiled = None;
        }
    }
    /// 后端可选择在缓存预算内保存上一帧。
    pub fn cache_enabled(&self) -> bool {
        self.cache_enabled
    }

    /// 限制求交表可使用的字节数，默认采用单缓冲上限。零预算逐子区域直接积分。
    /// 仅影响下次 prepare，已准备帧仍使用原表。
    pub fn set_grid_budget(&mut self, bytes: u64) {
        if self.next_grid_budget != Some(bytes) {
            self.compiled = None;
        }
        self.next_grid_budget = Some(bytes);
    }
    /// 设置重建核。更换时分块边界发生变化，须重新 prepare，保留轮廓缓存。
    pub fn set_filter(&mut self, filter: ReconstructionFilter) {
        if self.filter != filter {
            self.filter = filter;
            self.extent = [0; 2];
        }
    }
    /// 当前帧采用的重建核。
    pub fn filter(&self) -> ReconstructionFilter {
        self.filter
    }

    /// 失败后帧无效，调用方可以修正输入后重试。
    pub fn prepare(
        &mut self,
        list: &DrawList,
        text: &mut TextSystem,
        extent: [u32; 2],
        scale: f32,
    ) -> Result<(), Error> {
        let timer = self.profile.as_mut().map(|p| {
            *p = JumpProfile::default();
            std::time::Instant::now()
        });
        self.grid_budget = self.next_grid_budget;
        if self.extent == extent
            && !extent.contains(&0)
            && self.scale == scale
            && self.font == Some(text.id())
            && let Some(old) = &self.compiled
            && old == list
        {
            return Ok(());
        }
        self.extent = [0; 2];
        self.axis_plan = None;
        self.device_words = 0;
        self.grid = grid::Grid::default();
        self.rasters.clear();
        self.tiles.count = 0;
        self.instances.clear();
        self.batches.clear();
        self.paths.clear();
        self.partitions.clear();
        if let Some(start) = self.transient.take() {
            self.words.truncate(start);
        }
        if self.font != Some(text.id())
            || self.words.len() > 4 * 1024 * 1024
            || self.keys.len() > 4096
        {
            self.outline_id = getrandom::u64().map_err(|_| Error::Identity)?;
            self.font = Some(text.id());
            self.words.clear();
            self.keys.clear();
            if let Some(index) = &mut self.spatial {
                *index = Default::default();
            }
        }
        if extent.contains(&0) || !scale.is_finite() || scale <= 0. {
            return Err(Error::Invalid);
        }
        list.validate()?;
        self.expand(list.ops(), list, text, extent, scale)?;
        self.compile_geometry(list, scale, false)?;
        self.jump_stats = Default::default();
        self.runs = Default::default();
        self.direct = self.direct_jumps(extent, scale)?;
        if let Some(p) = &mut self.profile {
            p.geometry = elapsed(timer);
        }
        if !self.direct {
            self.jumps(list, extent, scale)?;
        }
        self.finish(list, extent, scale)?;
        Ok(())
    }

    fn schedule_geometry(&mut self, extent: [u32; 2], scale: f32) -> Result<(), Error> {
        if self.filter == ReconstructionFilter::Mitchell && self.tiles.count > 0 {
            if self.axis_mode != AxisMode::Off && scale == 1. {
                self.extent = extent;
                self.scale = scale;
                let mut axes = std::mem::take(&mut self.axes);
                let mut tail = std::mem::take(&mut self.axis_tail);
                tail.clear();
                self.axis_plan = axes.build(self, self.axis_mode, &mut tail);
                self.axes = axes;
                self.axis_tail = tail;
                self.extent = [0; 2];
                if self.axis_plan.is_some() {
                    return Ok(());
                }
            }
            self.grid = grid::schedule(
                &mut self.rasters,
                &mut self.instances,
                &self.batches,
                &self.words,
                scale,
                extent,
                &mut self.tiles.data,
                self.grid_budget.unwrap_or(u64::MAX),
            )?;
        }
        Ok(())
    }

    fn expand(
        &mut self,
        ops: &[DrawOp],
        list: &DrawList,
        text: &mut TextSystem,
        extent: [u32; 2],
        scale: f32,
    ) -> Result<(), Error> {
        for op in ops {
            let clip = match op {
                DrawOp::Partition { clip, .. }
                | DrawOp::Path { clip, .. }
                | DrawOp::Shapes { clip, .. }
                | DrawOp::Glyphs { clip, .. } => *clip,
                DrawOp::Images { .. } => return Err(Error::Image),
            };
            let Some(physical) = scissor(clip, scale, extent) else {
                continue;
            };
            let start = self.instances.len() as u32;
            match op {
                DrawOp::Partition { range, .. } => {
                    self.partitions.push((self.instances.len(), range.clone()));
                    self.push(Rect::new(0., 0., 0., 0.), Color::WHITE, [0.; 4]);
                }
                DrawOp::Path {
                    range,
                    style,
                    color,
                    ..
                } => {
                    // 预留原始绘制顺序，等所有字形缓存写完后再追加逐帧路径。
                    self.paths
                        .push((self.instances.len(), range.clone(), *style));
                    self.push(Rect::new(0., 0., 0., 0.), *color, [0.; 4]);
                }
                DrawOp::Shapes { range, .. } => {
                    for i in range.clone() {
                        let s = list.shapes()[i as usize];
                        if let Some([origin, u, v]) = s.basis {
                            self.instances.push(Instance {
                                rect: [origin.x, origin.y, u.x, u.y],
                                color: s.color.to_array(),
                                params: [2., v.x, v.y, 0.],
                            });
                        } else {
                            self.push(s.rect, s.color, [0., s.radius, s.border, 0.]);
                        }
                    }
                }
                DrawOp::Glyphs { range, .. } => {
                    for i in range.clone() {
                        let g = list.glyphs()[i as usize];
                        if g.font_set != text.id() {
                            return Err(Error::Invalid);
                        }
                        let Some(t) = self.glyph(text, g.cache_key.into())? else {
                            continue;
                        };
                        self.instances.push(glyph_instance(g, t)?);
                    }
                }
                DrawOp::Images { .. } => unreachable!(),
            }
            check_len::<Instance>(self.instances.len())?;
            let end = self.instances.len() as u32;
            if end == start {
                continue;
            }
            let bounds = [
                clip.x * scale,
                clip.y * scale,
                clip.right() * scale,
                clip.bottom() * scale,
            ];
            let clip = physical;
            if let Some(last) = self
                .batches
                .last_mut()
                .filter(|v| v.clip == clip && v.bounds == bounds)
            {
                last.range.end = end
            } else {
                self.batches.push(Batch {
                    clip,
                    bounds,
                    range: start..end,
                });
            }
        }
        Ok(())
    }
    /// 单位缩放的测试参考输入。仅展开原始轮廓，跳过事件扫描和 GPU 分块。
    /// 返回值为实例和轮廓的原始字，不能作为已准备帧提交。
    #[cfg(feature = "reference")]
    pub fn reference_geometry(
        list: &DrawList,
        text: &mut TextSystem,
        extent: [u32; 2],
    ) -> Result<(Vec<[f32; 12]>, Vec<u32>), Error> {
        let mut frame = Self::default();
        list.validate()?;
        frame.expand(list.ops(), list, text, extent, 1.)?;
        frame.compile_geometry(list, 1., true)?;
        Ok((
            bytemuck::cast_slice(frame.instances()).to_vec(),
            frame.words,
        ))
    }
    fn compile_geometry(
        &mut self,
        list: &DrawList,
        scale: f32,
        reference: bool,
    ) -> Result<(), Error> {
        self.transient = Some(self.words.len());
        for (id, (index, range, style)) in self.paths.iter().enumerate() {
            // 填充直接保留原始控制点和填充规则。旧的规范化流只供离线对照和描边使用。
            if !reference && matches!(style, render2d::PathStyle::Fill(_)) {
                // 混合帧只用控制点凸包筛选块，扫描仍从原输入读取曲线。
                let mut lo = [f32::INFINITY; 2];
                let mut hi = [f32::NEG_INFINITY; 2];
                for seg in &list.segments()[range.clone()] {
                    for q in seg.points() {
                        for axis in 0..2 {
                            lo[axis] = lo[axis].min(q[axis]);
                            hi[axis] = hi[axis].max(q[axis]);
                        }
                    }
                }
                self.instances[*index].rect = [
                    lo[0],
                    lo[1],
                    (hi[0] - lo[0]).next_up(),
                    (hi[1] - lo[1]).next_up(),
                ];
                self.instances[*index].params = [
                    6.,
                    f32::from_bits(u32::try_from(id).map_err(|_| Error::Capacity)?),
                    0.,
                    0.,
                ];
                continue;
            }
            topology::prepare(
                &list.segments()[range.clone()],
                *style,
                scale,
                &mut self.pieces,
            )?;
            if let Some(t) = glyph::pack(&mut self.words, &mut self.pieces, &mut self.order)? {
                let instance = &mut self.instances[*index];
                instance.rect = [t.origin[0], t.origin[1], t.size[0], t.size[1]];
                instance.params = [1., f32::from_bits(t.table), t.bands as f32, 0.];
            }
        }
        for (index, range) in &self.partitions {
            let mut lo = [f32::INFINITY; 2];
            let mut hi = [f32::NEG_INFINITY; 2];
            // 每个面存储表偏移、带数、包围盒和预乘 RGBA。
            let start = self.words.len();
            check_len::<u32>(start + range.len() * 10)?;
            self.words.resize(start + 10 * range.len(), 0);
            let mut cursor = start;
            for (edges, color) in &list.faces()[range.clone()] {
                self.pieces.clear();
                for &edge in &list.segments()[edges.clone()] {
                    glyph::Piece::new(edge).monotone(&mut self.pieces);
                }
                if let Some(t) = glyph::pack(&mut self.words, &mut self.pieces, &mut self.order)? {
                    for axis in 0..2 {
                        lo[axis] = lo[axis].min(t.origin[axis]);
                        hi[axis] = hi[axis].max(t.origin[axis] + t.size[axis]);
                    }
                    let record = &mut self.words[cursor..cursor + 10];
                    record[..2].copy_from_slice(&[t.table, t.bands]);
                    record[2..4].copy_from_slice(&t.origin.map(f32::to_bits));
                    record[4..6].copy_from_slice(&t.size.map(f32::to_bits));
                    record[6..].copy_from_slice(&color.to_array().map(f32::to_bits));
                    cursor += 10;
                }
            }
            if cursor != start {
                let instance = &mut self.instances[*index];
                instance.rect = [lo[0], lo[1], hi[0] - lo[0], hi[1] - lo[1]];
                instance.params = [
                    3.,
                    f32::from_bits(start as u32),
                    f32::from_bits(cursor as u32),
                    0.,
                ];
            }
        }
        Ok(())
    }
    fn finish(&mut self, list: &DrawList, extent: [u32; 2], scale: f32) -> Result<(), Error> {
        if self.filter == ReconstructionFilter::Mitchell {
            check_len::<[u16; 4 * 16 * 16]>(self.tiles.count as usize)?;
        }
        if self.cache_enabled
            && !self
                .compiled
                .get_or_insert_with(DrawList::new)
                .try_snapshot(list, 16 * 1024 * 1024)
        {
            self.compiled = None;
        }
        self.extent = extent;
        self.scale = scale;
        Ok(())
    }
    fn push(&mut self, rect: Rect, color: Color, params: [f32; 4]) {
        self.instances.push(Instance {
            rect: [rect.x, rect.y, rect.width, rect.height],
            color: color.to_array(),
            params,
        })
    }
    /// 物理输出尺寸，无效帧为零。
    pub fn extent(&self) -> [u32; 2] {
        self.extent
    }
    /// 每逻辑像素的物理像素数。
    pub fn scale(&self) -> f32 {
        self.scale
    }
    /// 连续实例字节，按 48 字节步长读取。
    pub fn instances(&self) -> &[u8] {
        bytemuck::cast_slice(&self.instances)
    }
    /// 本帧的只读设备实例记录。字段由当前着色器布局解释，不能跨帧保存内部索引。
    pub fn instance_records(&self) -> &[Instance] {
        &self.instances
    }

    /// 后端只可跨帧复用此长度的字形前缀。后续路径字节每帧重写。
    pub fn persistent_bytes(&self) -> usize {
        self.transient.unwrap_or(self.words.len()) * size_of::<u32>()
    }
    /// 同一代中持久轮廓数据前缀永不改写，后端按已复制长度增量更新。
    pub fn outline_id(&self) -> u64 {
        self.outline_id
    }
    /// 曲线、分带表及曲线索引。
    pub fn outlines(&self) -> &[u8] {
        bytemuck::cast_slice(&self.words)
    }
    /// 每个块占据的物理像素边长。
    pub const TILE_SIDE: u32 = tiles::SIDE;
    /// 前景槽数。设备分桶时按横向区间计，实际绘制数量由间接命令决定。
    pub fn tile_count(&self) -> u32 {
        if self.extent.contains(&0) {
            0
        } else {
            self.tiles.count
        }
    }
    /// 每条块引用的 u32 数量。单字为低 20 位实例与高 12 位批次，双字为实例与裁剪地址。
    pub fn reference_stride(&self) -> u32 {
        self.tiles.stride
    }
    /// 每帧重建的块头、裁剪框、实例索引和可选求交任务。设备分桶时仅供诊断，上传范围以 FramePlan 为准。
    pub fn tile_data(&self) -> &[u8] {
        bytemuck::cast_slice(&self.tiles.data)
    }
    /// 返回块表内求交任务起点（u32 索引）、工作组数和设备临时缓冲字节数。
    pub fn grid_dispatch(&self) -> (u32, u32, u64) {
        if self.extent.contains(&0) {
            return (0, 0, 0);
        }
        (
            self.grid.start,
            self.grid.count,
            u64::from(self.grid.slots) * 8,
        )
    }
    /// 普通模式保留原始绘制顺序与裁剪。事件模式返回预合成后的块批次。
    pub fn batches(&self) -> &[Batch] {
        &self.batches
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use render2d::{Point, text::TextStyle};
    pub(super) fn fonts() -> TextSystem {
        TextSystem::new(
            [include_bytes!("../../../assets/fonts/NotoSansSC-Regular.otf").to_vec()],
            Default::default(),
        )
        .unwrap()
    }
    #[test]
    fn invalid_frame_and_prepared_empty_scene_are_distinct() {
        let mut planner = Planner::default();
        let mut frame = Frame2d::default();
        let mut text = fonts();
        assert!(matches!(
            planner.plan(&frame, Options::default()),
            Err(Error::Invalid)
        ));
        frame
            .prepare(&DrawList::new(), &mut text, [32; 2], 1.)
            .unwrap();
        assert_eq!(frame.extent(), [32; 2]);
        let plan = planner.plan(&frame, Options::default()).unwrap();
        assert_eq!(plan.tiles.dirty_count, 0);
        assert_eq!(plan.bytes, 0);
        assert!(
            plan.work
                .stages
                .iter()
                .chain(&plan.work.batches)
                .all(|task| task.count == 0)
        );
    }
    #[test]
    fn single_buffer_boundary_and_retry() {
        assert_eq!(MAX_BUFFER_BYTES, 2_147_483_644);
        check_len::<u32>(MAX_WORDS).unwrap();
        assert!(matches!(
            check_len::<u32>(MAX_WORDS + 1),
            Err(Error::BufferTooLarge { .. })
        ));
        let mut text = fonts();
        let mut frame = Frame2d::default();
        let mut list = DrawList::new();
        let rect = Rect::new(0., 0., 16384., 16384.);
        list.canvas(rect).fill_rect(rect, Color::WHITE);
        // 一百万个活动块的 Mitchell 目标恰好达到 2 GiB，不能截断或分批发布。
        assert!(matches!(
            frame.prepare(&list, &mut text, [16384; 2], 1.),
            Err(Error::BufferTooLarge {
                bytes: 2_147_483_648,
                limit: MAX_BUFFER_BYTES
            })
        ));
        assert_eq!(frame.tile_count(), 0);
        assert!(frame.jump_stats().is_none());
        assert!(matches!(
            Planner::default().plan(&frame, Options::default()),
            Err(Error::Invalid)
        ));
        frame.prepare(&list, &mut text, [32; 2], 1.).unwrap();
        assert_eq!(frame.tile_count(), 4);
    }
    #[test]
    fn jump_cache_switch_and_failure_do_not_reuse_partial_tables() {
        let mut text = fonts();
        let mut f = Frame2d::default();
        f.set_cache_enabled(true);
        let mut list = DrawList::new();
        list.canvas(Rect::new(0., 0., 32., 32.)).rounded_rect(
            Rect::new(1., 1., 30., 30.),
            4.,
            Color::WHITE,
        );
        let mut planner = Planner::default();
        for filter in [
            ReconstructionFilter::Mitchell,
            ReconstructionFilter::Box,
            ReconstructionFilter::Mitchell,
        ] {
            f.set_filter(filter);
            for _ in 0..2 {
                f.prepare(&list, &mut text, [32; 2], 1.).unwrap();
                assert!(f.jump_stats().is_some());
                let plan = planner.plan(&f, Options::default()).unwrap();
                assert_eq!(plan.work.batches[2].kernel, Kernel::Jump);
            }
        }
        f.prepare(&list, &mut text, [65536; 2], 1.).unwrap();
        assert!(f.tile_count() < 100);
        assert!(matches!(
            f.prepare(&list, &mut text, [0, 2], 1.),
            Err(Error::Invalid)
        ));
        assert_eq!(f.tile_count(), 0);
        assert!(f.jump_stats().is_none());
        f.prepare(&list, &mut text, [32; 2], 1.).unwrap();
        assert!(f.jump_stats().is_some());
    }
    #[test]
    fn axis_plan_shares_independent_phases_and_respects_budget() {
        let mut text = fonts();
        let mut f = Frame2d::default();
        let mut list = DrawList::new();
        let layout = text
            .layout(
                "O",
                80.,
                TextStyle {
                    font_size: 18.,
                    line_height: 22.,
                    wrap: false,
                    ..Default::default()
                },
            )
            .unwrap();
        let line = text.resolve(&layout).unwrap();
        let mut c = list.canvas(Rect::new(0., 0., 1024., 512.));
        // 保持同一浮点指数，避免不同位置的排版舍入产生额外相位。
        for i in 0..128 {
            c.text(
                &line,
                Point::new(
                    516. + (i % 16) as f32 * 32. + (i % 4) as f32 / 32.,
                    260. + (i / 16) as f32 * 32. + ((i / 4) % 4) as f32 / 32.,
                ),
                Color::WHITE,
            );
        }
        let mut planner = Planner::default();
        f.set_axis_mode(AxisMode::Packed);
        let extent = [1024, 512];
        f.prepare(&list, &mut text, extent, 1.).unwrap();
        let plan = planner.plan(&f, Options::default()).unwrap();
        let bytes = plan.bytes;
        let stats = plan.work.axis;
        assert_eq!(stats.tasks, [4, 4]);
        assert_eq!(stats.images, 16);
        let prefix = plan.tiles.data.len() / 4;
        let images = plan.work.stamp.start as usize - prefix;
        let mut written = [[false; 96]; 16];
        for stage in &plan.work.stages[1..3] {
            let begin = stage.start as usize - prefix;
            for &key in &plan.tail[begin..begin + stage.count as usize] {
                let first = (key & 65535) as usize;
                let group = 1 << (key >> 24);
                assert_eq!(group, 4);
                for lane in 0..32 {
                    let image = first + lane / (32 / group);
                    let y = ((key >> 16) & 255) as usize + lane % (32 / group);
                    let offset = images + 4 * image;
                    assert_eq!(plan.tail[offset + 2], plan.tail[images + 4 * first + 2]);
                    let rect = f.instances[plan.tail[offset] as usize].rect;
                    if stage.kernel == Kernel::AxisNarrow {
                        assert!(rect[2] * 4. <= 47.);
                    }
                    if y <= (rect[3] * 4.).ceil() as usize {
                        assert!(!std::mem::replace(&mut written[image][y], true));
                    }
                }
            }
        }
        assert_eq!(
            written.iter().flatten().filter(|&&v| v).count(),
            stats.rows as usize
        );
        assert_eq!(
            bytes,
            stats.grid_bytes + stats.horizontal_bytes + plan.work.stamp.bytes
        );
        assert!(
            plan.tail[..128]
                .iter()
                .all(|&x| u64::from(x) * 4 < plan.work.stamp.bytes)
        );
        for budget in [bytes - 1, bytes] {
            f.set_grid_budget(budget);
            f.prepare(&list, &mut text, extent, 1.).unwrap();
            let p = planner.plan(&f, Options::default()).unwrap();
            assert_eq!(p.work.axis.images > 0, budget == bytes);
            assert!(p.bytes <= budget);
        }
        f.set_cache_enabled(true);
        for _ in 0..2 {
            f.prepare(&list, &mut text, extent, 1.).unwrap();
            assert!(f.jump_stats().unwrap().paths);
            let plan = planner.plan(&f, Options::default()).unwrap();
            assert_eq!(plan.work.axis.images, 16);
            assert_eq!(plan.bytes, bytes);
            assert!(!plan.cached);
        }
        f.set_axis_mode(AxisMode::Off);
        f.prepare(&list, &mut text, extent, 1.).unwrap();
        assert_eq!(
            planner
                .plan(&f, Options::default())
                .unwrap()
                .work
                .axis
                .images,
            0
        );
    }
    #[test]
    fn ordered_batches_round_clip_outwards_and_merge_neighbors() {
        let mut list = DrawList::new();
        let clip = Rect::new(0.25, 1.25, 20., 20.);
        let mut c = list.canvas(clip);
        c.fill_rect(clip, Color::WHITE);
        c.parallelogram(
            Point::new(1., 2.),
            Point::new(0., 1.),
            Point::new(1., 1.),
            Color::WHITE,
        );
        c.clipped(Rect::new(3., 4., 1., 2.))
            .border(clip, 1., 1., Color::WHITE);
        c.fill_rect(clip, Color::WHITE);
        let mut f = Frame2d::default();
        f.expand(list.ops(), &list, &mut fonts(), [32, 32], 2.)
            .unwrap();
        assert_eq!(f.batches().len(), 3);
        assert_eq!(f.batches()[0].clip, [0, 2, 32, 30]);
        assert_eq!(f.batches()[0].range, 0..2);
        assert_eq!(f.batches()[1].clip, [6, 8, 2, 4]);
        assert_eq!(f.batches()[2].range, 3..4);
        assert_eq!(f.instances().len(), 4 * 48);
    }
    #[test]
    fn failed_prepare_does_not_hit_previous_snapshot() {
        let mut frame = Frame2d::default();
        frame.set_cache_enabled(true);
        let mut text = fonts();
        let mut list = DrawList::new();
        list.canvas(Rect::new(0., 0., 32., 32.))
            .fill_rect(Rect::new(15., 15., 1., 1.), Color::WHITE);
        let mut saved = DrawList::new();
        assert!(!saved.try_snapshot(&list, 0));
        assert_eq!(saved.retained_bytes(), 0);
        frame.prepare(&list, &mut text, [32, 32], 1.).unwrap();
        assert!(frame.prepare(&list, &mut text, [32, 32], f32::NAN).is_err());
        assert_eq!(frame.tile_count(), 0);
        frame.prepare(&list, &mut text, [32, 32], 1.).unwrap();
        assert_eq!(frame.tile_count(), 4);
        frame.set_filter(ReconstructionFilter::Box);
        frame.prepare(&list, &mut text, [32, 32], 1.).unwrap();
        assert_eq!(frame.tile_count(), 1);
    }
    #[test]
    fn default_filter_expands_tiles_and_switching_invalidates_prepared_frame() {
        let mut frame = Frame2d::default();
        let mut text = fonts();
        let mut list = DrawList::new();
        list.canvas(Rect::new(0., 0., 32., 32.))
            .fill_rect(Rect::new(15., 15., 1., 1.), Color::WHITE);
        assert_eq!(frame.filter(), ReconstructionFilter::Mitchell);
        frame.prepare(&list, &mut text, [32, 32], 1.).unwrap();
        assert_eq!(frame.tile_count(), 4);
        frame.set_filter(ReconstructionFilter::Box);
        assert_eq!(frame.tile_count(), 0);
        assert_eq!(frame.extent(), [0; 2]);
        frame.prepare(&list, &mut text, [32, 32], 1.).unwrap();
        assert_eq!(frame.tile_count(), 1);
        frame.set_filter(ReconstructionFilter::Box);
        assert_eq!(frame.tile_count(), 1);
    }
    #[test]
    fn fractional_clips_with_same_scissor_stay_separate() {
        let mut list = DrawList::new();
        for x in [0.25, 0.75] {
            let rect = Rect::new(x, 0., 4., 4.);
            list.canvas(rect).fill_rect(rect, Color::WHITE);
        }
        let mut f = Frame2d::default();
        f.expand(list.ops(), &list, &mut fonts(), [8, 8], 1.)
            .unwrap();
        assert_eq!(f.batches.len(), 2);
        assert_eq!(f.batches[0].clip, f.batches[1].clip);
        assert_eq!(f.batches[1].bounds, [0.75, 0., 4.75, 4.]);
    }
    #[test]
    fn middle_glyph_changes_match_full_compilation() {
        let mut text = fonts();
        let mut cached = Frame2d::default();
        let mut full = Frame2d::default();
        cached.set_cache_enabled(true);
        for (word, x, alpha) in [
            ("8 0", 44., 1.),
            ("8 0", 44., 0.4),
            ("8 8", 44., 0.4),
            ("8 8", 45.25, 0.),
            ("8 8", 46., 1.),
            ("8 文", 44., 1.),
            ("8  ", 44., 1.),
            ("8 0", 44., 1.),
        ] {
            let mut list = DrawList::new();
            let mut c = list.canvas(Rect::new(0., 0., 192., 64.));
            let layout = text.layout(word, 90., TextStyle::default()).unwrap();
            let line = text.resolve(&layout).unwrap();
            c.fill_rect(Rect::new(5., 20., 10., 8.), Color::WHITE);
            c.text(&line, Point::new(x, 0.), Color::WHITE.opacity(alpha));
            c.fill_rect(Rect::new(151., 0., 8., 8.), Color::WHITE);
            for f in [&mut full, &mut cached] {
                f.prepare(&list, &mut text, [192, 64], 1.).unwrap();
            }
            assert_eq!(cached.instances(), full.instances());
            assert_eq!(cached.outlines(), full.outlines());
            assert_eq!(cached.tile_data(), full.tile_data());
            assert_eq!(cached.grid_dispatch(), full.grid_dispatch());
        }
    }

    #[test]
    fn changing_shapes_match_full_compilation() {
        let mut text = fonts();
        let mut cached = Frame2d::default();
        let mut full = Frame2d::default();
        cached.set_cache_enabled(true);
        let bounds = Rect::new(0., 0., 128., 64.);
        for filter in [ReconstructionFilter::Box, ReconstructionFilter::Mitchell] {
            cached.set_filter(filter);
            full.set_filter(filter);
            for with_text in [false, true] {
                for i in 0..32 {
                    let mut list = DrawList::new();
                    if with_text {
                        let layout = text
                            .layout(
                                if i < 16 { "8中" } else { "8文" },
                                100.,
                                TextStyle::default(),
                            )
                            .unwrap();
                        list.canvas(bounds).text(
                            &text.resolve(&layout).unwrap(),
                            Point::new(1., 0.),
                            Color::WHITE,
                        );
                    }
                    // 首个逻辑批次可能被视口完整剔除，不能把它计入物理实例前缀。
                    if i % 8 < 4 {
                        let outside = Rect::new(300., 0., 16., 16.);
                        list.canvas(outside).fill_rect(outside, Color::WHITE);
                    }
                    if i % 7 != 0 {
                        let mut canvas = list.canvas(bounds);
                        canvas.fill_rect(Rect::new(2., 2., 12., 4.), Color::WHITE);
                        canvas
                            .fill_rect(Rect::new((i * 17 % 120) as f32, 8., 7., 24.), Color::WHITE);
                        if i % 3 != 0 {
                            canvas
                                .clipped(Rect::new(25.5, 0., 25., 50.))
                                .fill_rect(bounds, Color::WHITE);
                        }
                    }
                    for frame in [&mut cached, &mut full] {
                        frame.prepare(&list, &mut text, [128, 64], 1.).unwrap();
                    }
                    assert_eq!(cached.instances(), full.instances());
                    assert_eq!(cached.outlines(), full.outlines());
                    assert_eq!(cached.tile_data(), full.tile_data());
                    assert_eq!(cached.grid_dispatch(), full.grid_dispatch());
                }
            }
        }
    }
    #[test]
    fn outlines_ignore_size_dpi_and_pixel_phase() {
        let mut t = fonts();
        let mut f = Frame2d::default();
        let mut reference = None;
        for (size, scale) in [(12., 1.), (25., 1.25), (60., 2.)] {
            let style = TextStyle {
                font_size: size,
                line_height: size * 1.2,
                raster_scale: scale,
                ..Default::default()
            };
            let layout = t.layout("鬱中O8", 400., style).unwrap();
            let mut list = DrawList::new();
            list.canvas(Rect::new(0., 0., 400., 120.)).text(
                &t.resolve(&layout).unwrap(),
                Point::new(0.25, 0.5),
                Color::WHITE,
            );
            f.prepare(&list, &mut t, [800, 240], scale).unwrap();
            assert_eq!(list.glyphs().len(), 4);
            assert_eq!(f.keys.len(), 4);
            assert_eq!(t.stats().raster_glyphs, 0);
            assert_eq!(
                &f.outlines()[..f.persistent_bytes()],
                reference
                    .get_or_insert_with(|| f.outlines()[..f.persistent_bytes()].to_vec())
                    .as_slice()
            );
        }
    }
    #[test]
    fn glyph_prefix_survives_skipped_frame_and_rejects_foreign_font() {
        let mut t = fonts();
        let mut f = Frame2d::default();
        let mut list = DrawList::new();
        let mut prefix = Vec::new();
        for word in ["A", "AB", "A"] {
            let l = t.layout(word, 80., TextStyle::default()).unwrap();
            list.clear();
            list.canvas(Rect::new(0., 0., 80., 40.)).text(
                &t.resolve(&l).unwrap(),
                Point::default(),
                Color::WHITE,
            );
            let id = f.outline_id();
            f.prepare(&list, &mut t, [80, 40], 1.).unwrap();
            if !prefix.is_empty() {
                assert_eq!(f.outline_id(), id);
            }
            assert!(!f.outlines().is_empty() && f.outlines().starts_with(&prefix));
            prefix = f.outlines().to_vec();
        }
        assert!(matches!(
            f.prepare(&list, &mut fonts(), [80, 40], 1.),
            Err(Error::Invalid)
        ));
        assert_eq!(f.extent(), [0; 2]);
    }
}
