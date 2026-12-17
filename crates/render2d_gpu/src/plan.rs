//! 逻辑调度只读取已准备的帧和上次已完成的设备快照。派发起点的单位见 Dispatch。
use crate::cache::Previous;
use crate::{
    AreaPlan, Error, Frame2d, ReconstructionFilter, StampPlan, StampScratch, TileCache, TilePlan,
};

/// 本次允许的执行路径。逐边模式与同帧复用互斥。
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

impl Options {
    /// 允许规划器按相位复用重建图或面积，低复用小字按实例重建。
    pub const RECOMMENDED: Self = Self {
        edge_rows: false,
        area_enabled: true,
        stamp_enabled: true,
        glyph_enabled: true,
    };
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
    /// 设备分桶与常规图块任务互斥，后端只在写入推送常量时复用字段。
    pub bins: Option<BinPlan>,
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
                bins: Some(BinPlan {
                    runs: frame.tile_count(),
                    rectangles: frame.jump_stats.rect_tiles as u32,
                    split: frame.jump_stats.split_tiles as u32,
                }),
                tiles: TilePlan {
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
                bins: None,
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
            bins: None,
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

/// 设备分桶按稳定区间序压缩可见列表，前 split 个矩形先独立积分。
#[derive(Clone, Copy, Debug)]
pub struct BinPlan {
    runs: u32,
    pub rectangles: u32,
    pub split: u32,
}
/// 顺序与设备程序表一致。只有连续的互斥输出允许省略发布屏障。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinKernel {
    Count,
    Scan,
    Scatter,
    Rows,
    Split,
    Rect,
    Jump,
}
/// 直接工作组数量或设备命令区中的字节偏移。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Launch {
    Direct([u32; 3]),
    Indirect(u32),
}
/// 阶段结束后的可见性要求。Independent 仅允许后继写入互斥范围。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Publish {
    Compute,
    ComputeWrite,
    Commands,
    Draw,
    Independent,
}
impl BinKernel {
    pub const ALL: [Self; 7] = [
        Self::Count,
        Self::Scan,
        Self::Scatter,
        Self::Rows,
        Self::Split,
        Self::Rect,
        Self::Jump,
    ];
    /// 与编译后的 Slang 入口同名。
    pub fn entry(self) -> &'static std::ffi::CStr {
        match self {
            Self::Count => c"bin_count",
            Self::Scan => c"bin_scan",
            Self::Scatter => c"bin_scatter",
            Self::Rows => c"bin_rows",
            Self::Split => c"split_main",
            Self::Rect => c"rect_main",
            Self::Jump => c"jump_main",
        }
    }
}
impl BinPlan {
    /// 省略空的直接派发。间接参数由 Scan 在本帧覆盖写入，偏移单位为字节。
    pub fn stages(self) -> impl Iterator<Item = (BinKernel, Launch, Publish)> {
        use BinKernel::*;
        use Launch::*;
        use Publish::*;
        BinKernel::ALL.into_iter().filter_map(move |kernel| {
            if self.runs == 0 {
                return None;
            }
            let groups = self.runs.div_ceil(256);
            let blocks = Direct([groups.min(65535), groups.div_ceil(65535), 1]);
            let (launch, publish) = match kernel {
                Count => (blocks, ComputeWrite),
                Scan => (Direct([1, 1, 1]), Commands),
                Scatter => (blocks, Compute),
                Rows => (Indirect(32), Compute),
                Split if self.split == 0 => return None,
                Split => (
                    Direct([64, self.split.min(65535), self.split.div_ceil(65535)]),
                    Compute,
                ),
                Rect if self.rectangles == 0 => return None,
                Rect => (
                    Direct([
                        self.rectangles.min(65535),
                        4,
                        self.rectangles.div_ceil(65535),
                    ]),
                    Independent,
                ),
                Jump => (Indirect(0), Draw),
            };
            Some((kernel, launch, publish))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bin_plan_publishes_indirect_and_skips_empty_prefixes() {
        use BinKernel::*;
        use Launch::*;
        use Publish::*;
        let p = BinPlan {
            runs: 65536,
            rectangles: 0,
            split: 0,
        };
        assert_eq!(BinPlan { runs: 0, ..p }.stages().count(), 0);
        for (i, k) in BinKernel::ALL.into_iter().enumerate() {
            assert_eq!(k as usize, i);
        }
        let large = BinPlan {
            runs: 65535 * 256 + 1,
            ..p
        };
        assert_eq!(
            large.stages().next(),
            Some((Count, Direct([65535, 2, 1]), ComputeWrite))
        );
        assert_eq!(
            large.stages().nth(2),
            Some((Scatter, Direct([65535, 2, 1]), Compute))
        );
        assert!(p.stages().eq([
            (Count, Direct([256, 1, 1]), ComputeWrite),
            (Scan, Direct([1, 1, 1]), Commands),
            (Scatter, Direct([256, 1, 1]), Compute),
            (Rows, Indirect(32), Compute),
            (Jump, Indirect(0), Draw)
        ]));
        let p = BinPlan {
            rectangles: 65536,
            split: 65536,
            ..p
        };
        assert!(p.stages().skip(4).eq([
            (Split, Direct([64, 65535, 2]), Compute),
            (Rect, Direct([65535, 4, 2]), Independent),
            (Jump, Indirect(0), Draw)
        ]));
    }
}
