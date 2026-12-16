//! 有序二维批次。字形曲线与实例一同交接，帧可重试，不依赖前一帧是否提交。
use render2d::{
    Color, DrawList, DrawOp, OutlineSegment, Rect,
    text::{OutlineKey, TextSystem},
};
use std::ops::Range;
mod axis;
/// 解析颜色跳变片段的 Mitchell 重建。
pub const JUMP: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/jump.spv"));
/// 解析颜色跳变片段的 Box 积分。
pub const JUMP_BOX: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/jump_box.spv"));
mod jump;
mod jump_bins;
mod jump_curve;
mod jump_order;
mod jump_sweep;
pub use jump_sweep::JumpStats;
/// 直边遮罩按交点分带合成。
pub const SWEEP: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/sweep.spv"));
pub use axis::{AxisMode, AxisStats};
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
pub use plan::{Dispatch, FramePlan, Kernel, Options, Planner, Work};
mod cache;
pub use cache::{TileCache, TilePlan};
mod glyph;
mod grid;
mod raster;
pub use raster::{AreaPlan, StampPlan, StampScratch};
mod spatial;
mod tiles;
mod topology;
/// 仅含矩形、圆角和边框时使用的 Mitchell 特化。
pub const RECT_MITCHELL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/rect.spv"));
/// 二维实例展开入口。
pub const VERTEX: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/vertex.spv"));
/// 解析面积覆盖入口。
pub const FRAGMENT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/fragment.spv"));

/// 方框滤波的直边遮罩分带合成入口。
pub const SWEEP_BOX: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/sweep_box.spv"));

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
/// Mitchell–Netravali 分块计算入口。
pub const MITCHELL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/mitchell.spv"));

/// 对复杂混合区域先限量探测，再将未完成子格重新分配给连续线程。
pub const DEFERRED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/deferred.spv"));

/// 已验证互不遮挡且无局部裁剪的路径块。
pub const PATH_MITCHELL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/path.spv"));

/// 实验性独立路径入口，沿扫描行累加有向边贡献。
pub const EDGE_MITCHELL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/edge.spv"));

/// 查询字形空间分类的逐格入口。
pub const SPATIAL_MITCHELL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/spatial.spv"));
/// 查询字形空间分类的逐边入口。
pub const SPATIAL_EDGE_MITCHELL: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/spatial_edge.spv"));

/// 带有同帧面积复用的通用、独立路径、空间分类管线。
pub const REUSE_MITCHELL: [&[u8]; 3] = [
    include_bytes!(concat!(env!("OUT_DIR"), "/reuse.spv")),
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

/// 独立字形与混合块共用同一紧凑交点缓冲。
pub const GLYPH_MIXED: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/glyph_mixed.spv"));
/// 单字形工作组专用，按网格线保存一个 FP32 参数。
pub const GLYPH_GRID: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/glyph_grid.spv"));
/// Mitchell 子区域与单调曲线的交点预计算。
pub const GRID: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/grid.spv"));

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Instance {
    // 平行四边形用 rect.zw 与 params.yz 存两条边，其余用左上角与尺寸。
    rect: [f32; 4],
    color: [f32; 4],
    // 普通路径的 w 为本帧交点表槽位，0 表示直接求根。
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
    jump_enabled: bool,
    jump_stats: JumpStats,
    axis_mode: AxisMode,
    axes: axis::Axes,
    axis_tail: Vec<u32>,
    axis_plan: Option<(Work, u64)>,
    cache_enabled: bool,
    compiled: Option<DrawList>,
    prefix_instances: usize,
    glyph_slots: Vec<u32>,
    previous_tiles: tiles::Tiles,
    rectangles_only: bool,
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
        params: [1., t.table as f32, t.bands as f32, 0.],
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
    /// 下次完整准备时尝试单轴求交。启用跨帧缓存或不满足独立性时使用常规计划。
    pub fn set_axis_mode(&mut self, mode: AxisMode) {
        self.axis_mode = mode;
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
    /// 同时允许 CPU 场景复用和后端 Mitchell 图块复用。默认关闭。
    pub fn set_cache_enabled(&mut self, enabled: bool) {
        self.cache_enabled = enabled;
        if !enabled {
            self.compiled = None;
            self.glyph_slots = Vec::new();
            self.previous_tiles = tiles::Tiles::default();
        }
    }
    /// 后端可选择在缓存预算内保存上一帧。
    pub fn cache_enabled(&self) -> bool {
        self.cache_enabled && !self.jump_enabled
    }

    /// 限制求交表可使用的字节数，默认至多 128 MiB。零预算逐子区域直接积分。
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
    /// 当前帧是否允许使用矩形特化。空帧不调度。
    pub fn rectangles_only(&self) -> bool {
        self.rectangles_only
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
        self.axis_plan = None;
        self.grid_budget = self.next_grid_budget;
        if self.extent == extent
            && !extent.contains(&0)
            && self.scale == scale
            && self.font == Some(text.id())
            && let Some(old) = &self.compiled
        {
            if old == list {
                return Ok(());
            }
            if !self.jump_enabled
                && !self.glyph_slots.is_empty()
                && let Some(range) = old.glyph_changes(list)
            {
                if range.len() <= 256 && self.update_glyphs(list, range, extent, scale)? {
                    return Ok(());
                }
            } else if !self.jump_enabled
                && self.tiles.data.capacity() <= 4 * 1024 * 1024
                && old.same_before_shapes(list)
            {
                return self.update_shapes(list, text, extent, scale);
            }
        }
        self.extent = [0; 2];
        self.previous_tiles = tiles::Tiles::default();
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
        self.glyph_slots.clear();
        if self.cache_enabled()
            && list.glyphs().len() <= 1 << 20
            && self.glyph_slots.try_reserve(list.glyphs().len()).is_ok()
        {
            self.glyph_slots.resize(list.glyphs().len(), u32::MAX);
        }
        let tail = list.shape_tail();
        self.expand(&list.ops()[..tail], list, text, extent, scale)?;
        self.prefix_instances = self.instances.len();
        self.expand(&list.ops()[tail..], list, text, extent, scale)?;
        self.compile_geometry(list, scale)?;
        if self.jump_enabled {
            self.jump_stats = Default::default();
            if !self.direct_jumps(extent, scale)? {
                self.jumps(extent, scale)?;
            }
        } else {
            self.bin(extent, scale)?;
        }
        self.finish(list, extent, scale);
        Ok(())
    }

    fn bin(&mut self, extent: [u32; 2], scale: f32) -> Result<(), Error> {
        self.grid = grid::Grid::default();
        self.rasters.clear();
        self.tiles
            .build(&self.instances, &self.batches, scale, extent, self.filter)?;
        self.schedule_geometry(extent, scale)
    }

    fn schedule_geometry(&mut self, extent: [u32; 2], scale: f32) -> Result<(), Error> {
        if self.filter == ReconstructionFilter::Mitchell && self.tiles.count > 0 {
            if self.axis_mode != AxisMode::Off && !self.cache_enabled() && scale == 1. {
                self.extent = extent;
                self.scale = scale;
                self.rectangles_only = false;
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

    // 槽号来自成功展开的字形。不可见、空轮廓或未驻留的替换字形回退完整编译。
    fn update_glyphs(
        &mut self,
        list: &DrawList,
        range: Range<usize>,
        extent: [u32; 2],
        scale: f32,
    ) -> Result<bool, Error> {
        self.extent = [0; 2];
        list.validate()?;
        let old = self.compiled.as_ref().unwrap();
        let mut rebin = false;
        for i in range {
            let g = list.glyphs()[i];
            if g == old.glyphs()[i] {
                continue;
            }
            if Some(g.font_set) != self.font {
                return Err(Error::Invalid);
            }
            let Some(slot) = self.instances.get_mut(self.glyph_slots[i] as usize) else {
                // 空格或被整批裁去的字形没有实例。只改颜色不会使其产生轮廓。
                let prior = old.glyphs()[i];
                if g.cache_key == prior.cache_key
                    && g.scale == prior.scale
                    && g.origin == prior.origin
                {
                    continue;
                }
                return Ok(false);
            };
            let key: OutlineKey = g.cache_key.into();
            let Ok(j) = self.keys.binary_search_by_key(&key, |v| v.0) else {
                return Ok(false);
            };
            let Some(t) = self.keys[j].1 else {
                return Ok(false);
            };
            let mut next = glyph_instance(g, t)?;
            rebin |= slot.rect != next.rect
                || slot.params[..3] != next.params[..3]
                || (slot.color[3] == 0.) != (next.color[3] == 0.);
            next.params[3] = slot.params[3];
            *slot = next;
        }
        if rebin {
            for item in &mut self.instances {
                item.params[3] = 0.;
            }
            self.bin(extent, scale)?;
        }
        self.finish(list, extent, scale);
        Ok(true)
    }
    // 末尾形状不消费轮廓和求交表。先回滚实例及合并过的末批，再重放尾部。
    fn update_shapes(
        &mut self,
        list: &DrawList,
        text: &mut TextSystem,
        extent: [u32; 2],
        scale: f32,
    ) -> Result<(), Error> {
        self.extent = [0; 2];
        list.validate()?;
        let old = self.compiled.as_ref().unwrap();
        let tail = list.shape_tail();
        let mut keep = self.prefix_instances;
        // 若首个形状批次只在末端追加、截断或修改，保留其共同部分。
        if let (
            Some(DrawOp::Shapes { range: a, clip: x }),
            Some(DrawOp::Shapes { range: b, clip: y }),
        ) = (old.ops().get(tail), list.ops().get(tail))
            && x == y
            && scissor(*x, scale, extent).is_some()
            && a.start == b.start
        {
            let left = &old.shapes()[a.start as usize..a.end as usize];
            let right = &list.shapes()[b.start as usize..b.end as usize];
            keep += left.iter().zip(right).take_while(|(l, r)| l == r).count();
        }
        self.instances.truncate(self.prefix_instances);
        while self
            .batches
            .last()
            .is_some_and(|b| b.range.start as usize >= self.prefix_instances)
        {
            self.batches.pop();
        }
        if let Some(batch) = self.batches.last_mut() {
            batch.range.end = self.prefix_instances as u32;
        }
        self.expand(&list.ops()[tail..], list, text, extent, scale)?;
        self.tiles.exchange(&mut self.previous_tiles);
        self.tiles.rebuild(
            &self.instances,
            &self.batches,
            scale,
            extent,
            self.filter,
            Some((&mut self.previous_tiles, keep as u32)),
        )?;
        let start = self.tiles.data.len();
        let len = self.grid.count as usize * grid::JOB_WORDS;
        u32::try_from(start + len).map_err(|_| Error::Capacity)?;
        self.tiles
            .data
            .try_reserve(len)
            .map_err(|_| Error::Capacity)?;
        let old = &self.previous_tiles.data;
        self.tiles.data.extend_from_slice(&old[old.len() - len..]);
        self.grid.start = if self.filter == ReconstructionFilter::Mitchell
            && self.tiles.count > 0
            && self.grid_budget.unwrap_or(u64::MAX) >= 8
        {
            start as u32
        } else {
            0
        };
        self.finish(list, extent, scale);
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
                        if let Some(slot) = self.glyph_slots.get_mut(i as usize) {
                            *slot = self.instances.len() as u32;
                        }
                        self.instances.push(glyph_instance(g, t)?);
                    }
                }
                DrawOp::Images { .. } => unreachable!(),
            }
            let end = u32::try_from(self.instances.len()).map_err(|_| Error::Capacity)?;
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
    fn compile_geometry(&mut self, list: &DrawList, scale: f32) -> Result<(), Error> {
        self.transient = Some(self.words.len());
        for (index, range, style) in &self.paths {
            topology::prepare(
                &list.segments()[range.clone()],
                *style,
                scale,
                &mut self.pieces,
            )?;
            if let Some(t) = glyph::pack(&mut self.words, &mut self.pieces, &mut self.order)? {
                let instance = &mut self.instances[*index];
                instance.rect = [t.origin[0], t.origin[1], t.size[0], t.size[1]];
                instance.params = [1., t.table as f32, t.bands as f32, 0.];
            }
        }
        for (index, range) in &self.partitions {
            let mut lo = [f32::INFINITY; 2];
            let mut hi = [f32::NEG_INFINITY; 2];
            // 每个面存储表偏移、带数、包围盒和预乘 RGBA。
            let start = self.words.len();
            if range.len() > ((1 << 24) - start) / 10 {
                return Err(Error::Capacity);
            }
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
                instance.params = [3., start as f32, cursor as f32, 0.];
            }
        }
        Ok(())
    }
    fn finish(&mut self, list: &DrawList, extent: [u32; 2], scale: f32) {
        if self.cache_enabled
            && !self
                .compiled
                .get_or_insert_with(DrawList::new)
                .try_snapshot(list, 16 * 1024 * 1024)
        {
            self.compiled = None;
        }
        self.rectangles_only = self.instances.iter().all(|item| item.params[0] == 0.);
        self.extent = extent;
        self.scale = scale;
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
    /// 非空块数量。每块一次实例化绘制，块内由着色器按顺序合成。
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
    /// 每帧重建的块头、裁剪框、实例索引和可选求交任务。与持久轮廓前缀分开上传。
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
    fn fonts() -> TextSystem {
        TextSystem::new(
            [include_bytes!("../../../assets/fonts/NotoSansSC-Regular.otf").to_vec()],
            Default::default(),
        )
        .unwrap()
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
        for enabled in [true, false, true] {
            f.set_jump_enabled(enabled);
            for _ in 0..2 {
                f.prepare(&list, &mut text, [32; 2], 1.).unwrap();
                assert_eq!(f.jump_stats().is_some(), enabled);
                let plan = planner.plan(&f, Options::default()).unwrap();
                assert_eq!(plan.work.batches[2].kernel == Kernel::Jump, enabled);
            }
        }
        assert!(matches!(
            f.prepare(&list, &mut text, [65536; 2], 1.),
            Err(Error::Capacity)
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
        f.prepare(&list, &mut fonts(), [32, 32], 2.).unwrap();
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
        f.prepare(&list, &mut fonts(), [8, 8], 1.).unwrap();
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
            assert_eq!(f.instances.len(), 4);
            assert_eq!(f.keys.len(), 4);
            assert_eq!(t.stats().raster_glyphs, 0);
            assert_eq!(
                f.outlines(),
                reference
                    .get_or_insert_with(|| f.outlines().to_vec())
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
