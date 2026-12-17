//! 逻辑调度只读取已准备的帧和上次已完成的设备快照。派发起点的单位见 Dispatch。
use crate::cache::Previous;
use crate::{
    AreaPlan, Error, Frame2d, ReconstructionFilter, StampPlan, StampScratch, TileCache, TilePlan,
};

/// 本次允许的实验路径。逐边模式与同帧复用互斥。
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Options {
    /// 逐行积分独立路径。
    pub edge_rows: bool,
    /// 同相位面积复用。
    pub area_enabled: bool,
    /// 允许同相位重建图复用，同时启用面积复用。
    pub stamp_enabled: bool,
    /// 对低复用的小路径按实例重建。
    pub glyph_enabled: bool,
}

/// 一次派发所需的计算管线。枚举顺序只用于本地管线缓存。
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kernel {
    #[default]
    Jump,
    AxisGrid,
    AxisProject,
    AxisRows,
    AxisPack,
    AxisNarrow,
    AxisVertical,
    AxisStripe,
    AxisCell,
    Grid,
    GlyphGrid,
    Integrate,
    Stamp,
    Glyph,
    Path,
    Spatial,
    AreaPath,
    AreaSpatial,
    Gather,
    GlyphGather,
    Edge,
    SpatialEdge,
}
impl Kernel {
    /// 管线缓存槽数。
    pub const COUNT: usize = Self::SpatialEdge as usize + 1;
}

/// 线程组的逻辑调度范围。前置任务使用任务表字偏移，重建使用槽序内的相对偏移。
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dispatch {
    /// 计算入口。
    pub kernel: Kernel,
    /// 工作组列数，为零时跳过。
    pub count: u32,
    /// 起始字或槽号。
    pub start: u32,
}
impl Dispatch {
    pub(super) fn new(kernel: Kernel, count: u32, start: u32) -> Self {
        Self {
            kernel,
            count,
            start,
        }
    }
}

/// 上传结束后保留的调度数据。前置工作依次为求交、积分和重建，各阶段完成后再读。
#[derive(Default, Clone, Copy)]
pub struct Work {
    /// 本帧单轴任务统计。
    pub axis: crate::AxisStats,
    /// 同帧面积任务。
    pub area: AreaPlan,
    /// 重建任务及缓冲布局。复用上次结果时保留布局但任务数为零。
    pub stamp: StampPlan,
    /// 各阶段按顺序执行，后一个阶段可读取前一个阶段写入的缓冲。
    pub stages: [Dispatch; 4],
    /// 每个 16×16 物理块只由其中一个批次写入，批次间无依赖。
    pub batches: [Dispatch; 3],
}
/// 不可变借用持续到上传结束。data 与 tail 须按顺序拼接。
pub struct FramePlan<'a> {
    /// 块头、裁剪、引用和本帧任务。
    pub tiles: TilePlan<'a>,
    /// 追加的槽序和查找表。
    pub tail: &'a [u32],
    /// 交点、面积和重建共用的缓冲所需字节。
    pub bytes: u64,
    /// 是否需发布设备缓存。
    pub cached: bool,
    /// 可移交后端的调度数据。
    pub work: Work,
}

/// 一个设备前景与临时缓冲对应一个规划器。失败、跳帧或缓冲被替换时必须失效。
#[derive(Default)]
pub struct Planner {
    cache: TileCache,
    order: Vec<u32>,
    scratch: StampScratch,
    resident: Previous,
    options: Options,
}
impl Planner {
    /// 丢弃所有依赖上次设备写入的状态，保留独占的排序工作区。
    pub fn invalidate(&mut self) {
        self.cache = TileCache::default();
        self.resident = Previous::Whole;
    }

    /// 仅在上一份写入已完成或失效后调用。失败或放弃执行时调用 invalidate。
    /// 未成功准备的帧返回 Invalid，已准备的空场景生成零工作计划。
    pub fn plan<'a>(
        &'a mut self,
        frame: &'a Frame2d,
        options: Options,
    ) -> Result<FramePlan<'a>, Error> {
        if frame.extent().contains(&0) {
            self.invalidate();
            return Err(Error::Invalid);
        }
        if options != self.options {
            self.invalidate();
            self.options = options;
        }
        if frame.device_bin_bytes() != 0 {
            self.invalidate();
            return Ok(FramePlan {
                tiles: TilePlan {
                    data: &[],
                    // 设备分桶的矩形前缀长度。余下可见区间使用间接重建。
                    dirty_start: frame.jump_stats.rect_tiles as u32,
                    grid_count: frame.jump_stats.split_tiles as u32,
                    dirty_count: frame.tile_count(),
                    ..Default::default()
                },
                tail: &[],
                bytes: frame.device_bin_bytes(),
                cached: false,
                work: Work::default(),
            });
        }
        if let Some((work, bytes)) = frame.axis_plan.filter(|_| frame.tile_count() > 0) {
            self.invalidate();
            let tiles = TilePlan {
                data: frame.tile_data(),
                grid_count: work.stages[0].count,
                dirty_start: work.stamp.slots,
                dirty_count: frame.tile_count(),
            };
            return Ok(FramePlan {
                tiles,
                tail: &frame.axis_tail,
                bytes,
                cached: false,
                work,
            });
        }
        let stamps = options.stamp_enabled && !options.edge_rows;
        let glyphs = options.glyph_enabled && !options.edge_rows;
        let (grid_start, jobs, bytes) = frame.grid_dispatch();
        let plan = self
            .cache
            .plan_inner(frame, stamps, glyphs, &mut self.resident);
        let cached = plan.is_some();
        let mut tiles = plan.unwrap_or(TilePlan {
            data: frame.tile_data(),
            grid_count: jobs,
            dirty_start: 0,
            dirty_count: if frame.filter() == ReconstructionFilter::Mitchell {
                frame.tile_count()
            } else {
                0
            },
        });
        let dirty = tiles.dirty_count;
        let order = &mut self.order;
        let isolated = frame.split_paths(&tiles, order);
        let prefix = tiles.data.len() / 4;
        let first = if order.is_empty() {
            tiles.dirty_start
        } else {
            prefix as u32
        };
        let area = if self.resident != Previous::Glyph
            && (options.area_enabled || stamps)
            && !options.edge_rows
            && isolated >= 128
            && dirty == frame.tile_count()
        {
            frame.plan_areas(order, stamps)
        } else {
            AreaPlan::default()
        };
        let stamp = if self.resident == Previous::Glyph && dirty > 0 {
            // 只更新混合槽时没有汇合任务，省去逐实例建立和上传偏移表。
            tiles.grid_count = 0;
            if isolated == 0 {
                StampPlan {
                    glyphs: true,
                    base: frame.grid.slots,
                    ..Default::default()
                }
            } else {
                let mut layout = frame.glyph_layout(isolated, order, prefix, first);
                if !layout.glyphs {
                    return Err(Error::Capacity);
                }
                layout.count = 0;
                layout
            }
        } else if stamps && area.count > 0 {
            frame.plan_stamps(&tiles, isolated, &area, order, &mut self.scratch)
        } else if glyphs && area.count == 0 && dirty == frame.tile_count() {
            frame.plan_glyphs(isolated, order)
        } else {
            StampPlan::default()
        };
        if dirty > 0 {
            self.resident = if !cached || area.count != 0 {
                Previous::Whole
            } else if stamp.glyphs {
                Previous::Glyph
            } else {
                Previous::Plain
            };
        }
        tiles.dirty_start = if stamp.hits > 0 { stamp.slots } else { first };
        let bytes = if stamp.glyphs {
            u64::from(stamp.base) * 4
        } else {
            bytes
        } + area.bytes
            + stamp.bytes;
        use Kernel::*;
        let spatial = frame.spatial_stats().0 > 0;
        let path = match (options.edge_rows, area.count > 0, spatial) {
            (true, _, true) => SpatialEdge,
            (true, _, false) => Edge,
            (_, true, true) => AreaSpatial,
            (_, true, false) => AreaPath,
            (_, _, true) => Spatial,
            _ => Path,
        };
        let stages = [
            Dispatch::new(
                if stamp.glyphs { GlyphGrid } else { Grid },
                tiles.grid_count,
                grid_start,
            ),
            Dispatch::new(Integrate, area.count, area.start),
            Dispatch::new(
                if stamp.glyphs { Glyph } else { Stamp },
                stamp.count,
                stamp.start,
            ),
            Dispatch::default(),
        ];
        let batches = [
            Dispatch::new(
                if stamp.glyphs { GlyphGather } else { Gather },
                stamp.hits,
                0,
            ),
            Dispatch::new(path, isolated - stamp.hits, stamp.hits),
            Dispatch::new(Jump, dirty - isolated, isolated),
        ];
        Ok(FramePlan {
            tiles,
            tail: order,
            bytes,
            cached,
            work: Work {
                axis: Default::default(),
                area,
                stamp,
                stages,
                batches,
            },
        })
    }
}
