//! 固定 64x64 sparse quad 输入的矩形分解。
//!
//! 输入为非零 dyadic square 列表或连续标签切面，内部派生区间、chord 与 cut。
//! 少量叶子使用区间事件；大量叶子使用 SIMD 栅格扫描。
use core::num::NonZeroU16;

use crate::geometry::{ShapeError, cell_range_mask, coord_between_mask, validate_square};

use crate::optimal::fixed::FixedVec;
use crate::optimal::matching::{ChordBuffer, MatchingScratch};

use crate::optimal::types::{
    ActiveRect, EffectiveChord, Orientation, PackedRectangles64, RangeU8, Rectangle, Run,
    ValuedChord,
};
use crate::optimal::{get, slice};
#[cfg(verus_only)]
use vstd::prelude::*;

#[path = "optimal_dense.rs"]
mod dense;
#[path = "optimal_output.rs"]
mod output;
#[path = "optimal_scan.rs"]
mod scan;
#[path = "optimal_select.rs"]
mod select;
#[path = "optimal_sink.rs"]
mod sink;
pub use dense::DenseLabels64;
use vstd::prelude::{Ghost, Seq, int, verus};

verus! {

const EDGE: usize = 64;

const EDGE_U8: u8 = 64;

const MAX_AXIS_INTERVALS: usize = EDGE * EDGE;

const MAX_RECTANGLES: usize = EDGE * EDGE;

const EMPTY_INTERVAL: Interval = Interval { start: 0, end: 0, value: 0 };

const EMPTY_CHORD: ValuedChord = ValuedChord {
    value: 0,
    chord: EffectiveChord { orientation: Orientation::Horizontal, x1: 0, y1: 0, x2: 0, y2: 0 },
};

/// 64x64 sparse quad image 的非零叶子。
///
/// `lod` 表示正方形边长的 log2，`size = 1 << lod`。`value` 为非零 label，
/// 0 始终表示隐式 background。
///
/// 规范输入域：`lod <= 6`，`u`、`v` 均为 `size` 的倍数，
/// `u + size <= 64`、`v + size <= 64`（按数学整数计算）。叶子覆盖的单元集合两两不交，
/// 相同标签也不能重叠；允许任意排列和空列表。覆盖处的标签为 `value`，其余单元为 0。
/// 公共字段不建立这些不变量，分解入口须在执行期校验。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct QuadLeaf64 {
    /// 正方形左边界；须按 `1 << lod` 对齐。
    pub u: u8,
    /// 正方形上边界；须按 `1 << lod` 对齐。
    pub v: u8,
    /// 边长的 log2，合法范围为 `0..=6`。
    pub lod: u8,
    /// 由调用方映射的非零合并标签。
    pub value: NonZeroU16,
}

pub use crate::error::SparseQuadError;

/// sparse optimal 分解的固定容量内联 scratch。
///
/// 可以放在 worker 栈上复用；对象较大，调用时传递 `&mut`，避免按值传递。
///
/// # 契约
///
/// 全部入口共用 [`crate::optimal`] 的 `Partition` 与 `Opt` 规范。
/// 任意 `DenseLabels64` 和满足 [`QuadLeaf64`] 输入域的列表，在 sink 均成功时成功，
/// 内核的 `CapacityOverflow` 对这些输入不可达；sink 可原样返回任意错误变体。
/// 非法列表返回对应输入错误，不调用 sink；同时违反多项约束时不约定错误优先级。
/// 输入不变，成功及任意错误返回后均可直接再次调用任何分解入口，无需 reset。
/// 借用结果只在当前 scratch 借用期内有效；不承诺保留失败前的内部结果。
/// 相同输入及相同 sink 行为在任意正常返回历史之后产生相同序列与错误，不依赖残留缓存。
/// 固定数组只允许读取本次已写入或由有效长度／占用位明确保留的内容。
pub struct SparseOptimalScratch64 {
    row_buckets: [IntervalBucket; EDGE],
    column_buckets: [IntervalBucket; EDGE],
    rows: AxisIntervals,
    columns: AxisIntervals,
    dense_labels: DenseLabels64,
    chord_groups: SparseChords,
    matching: MatchingScratch,
    horizontal_cuts: ChordBuffer<HorizontalCut>,
    vertical_cuts: ChordBuffer<VerticalCut>,
    horizontal_cut_masks: FixedVec<u64, EDGE>,
    vertical_cut_masks: FixedVec<u128, EDGE>,
    partition: PartitionScratch,
    rectangles: FixedVec<Rectangle, MAX_RECTANGLES>,
}

impl Default for SparseOptimalScratch64 {
    fn default() -> (result: Self)
        ensures
            result.valid(),
            result.initialized(),
    {
        Self::EMPTY
    }
}

impl SparseOptimalScratch64 {
    /// 自身固定容量的总字节数；不含调用方输入、输出、调用栈或分配器开销。
    pub const fn retained_bytes(&self) -> (result: usize)
        ensures
            result as nat == vstd::layout::size_of::<Self>(),
    {
        size_of::<Self>()
    }

    #[allow(clippy::large_stack_arrays)]  // 固定容量初值仍由 const 项求值。
    exec const EMPTY: Self
        ensures
            Self::EMPTY.valid(),
            Self::EMPTY.initialized(),
    {
        let output = Self {
            row_buckets: [EMPTY_BUCKET;EDGE],
            column_buckets: [EMPTY_BUCKET;EDGE],
            rows: AxisIntervals::new(),
            columns: AxisIntervals::new(),
            dense_labels: DenseLabels64::new(),
            chord_groups: SparseChords::new(),
            matching: MatchingScratch::new(),
            horizontal_cuts: FixedVec::new(HorizontalCut { line: 0, start: 0, end: 0 }),
            vertical_cuts: FixedVec::new(VerticalCut { line: 0, start: 0, end: 0 }),
            horizontal_cut_masks: FixedVec::new(0),
            vertical_cut_masks: FixedVec::new(0),
            partition: PartitionScratch::new(),
            rectangles: FixedVec::new(
                Rectangle { value: 0, x: RangeU8::new(0, 0), y: RangeU8::new(0, 0) },
            ),
        };
        proof {
            scratch_proof::new_owner(&output);
        }
        output
    }

    /// 创建可直接使用的内联缓存；初始化与借用分解均不分配堆内存。
    /// 在 worker 的任务循环外创建一次，并通过可变引用复用。
    #[must_use]
    pub const fn new() -> (result: Self)
        ensures
            result.valid(),
            result.initialized(),
    {
        Self::EMPTY
    }

    /// 对 sparse quad leaves 执行 64x64 最优分解，结果借用自 scratch。
    ///
    /// 资源契约：从 `new()` 创建后即可使用，本函数不调用堆分配器。
    ///
    /// # Errors
    ///
    /// leaf 越界、未按 lod 对齐、lod 超出范围或互相重叠时返回错误。
    /// 失败不返回旧结果；scratch 可继续复用，输入始终不变。
    pub fn decompose_borrowed(&mut self, leaves: &[QuadLeaf64]) -> (result: Result<
        &[Rectangle],
        SparseQuadError,
    >)
        ensures
            final(self).sparse_borrowed(leaves@, result),
    {
        proof {
            reveal(SparseOptimalScratch64::sparse_borrowed);
            reveal(SparseOptimalScratch64::produced);
            scratch_proof::establish(&*self);
        }
        build_axis_intervals_from_leaves(
            leaves,
            &mut self.dense_labels,
            &mut self.rows,
            &mut self.columns,
            &mut self.row_buckets,
            &mut self.column_buckets,
        )?;
        proof {
            scratch_proof::represented_rows(&self.rows, input_proof::labels(leaves@));
        }
        self.decompose_intervals_borrowed()
    }

    /// 对 sparse leaves 分解，每个完成的矩形直接交给调用方。
    ///
    /// 输出顺序与 `decompose_borrowed` 相同；不写入 scratch 的矩形数组。
    /// 库不分配堆内存，sink 的资源行为由调用方决定。
    ///
    /// # Errors
    ///
    /// 输入错误在调用 sink 前返回。sink 错误会立即终止分区并原样返回；
    /// 已交给 sink 的前缀及失败调用产生的副作用不回滚。后续调用可继续复用 scratch。
    ///
    /// 记同一输入的完整 borrowed 结果为 `R`。sink 全部成功时，
    /// 调用序列等于 `R`，返回值等于调用次数。
    /// 第 k 次调用（从 0 开始）失败时，仅调用 `R[0]..=R[k]`，其中此前 k 次成功；
    /// 原样返回该错误且不再调用 sink。失败调用的外部副作用由 sink 自身决定。
    pub fn decompose_into<F>(
        &mut self,
        leaves: &[QuadLeaf64],
        sink: F,
        #[cfg(verus_only)]
        events: &mut Ghost<Seq<sink::proof::Event>>,
    ) -> (result: Result<usize, SparseQuadError>) where
        F: FnMut(Rectangle) -> Result<(), SparseQuadError>,

        ensures
            final(self).sparse_delivery(leaves@, final(events)@, result),
    {
        proof {
            reveal(SparseOptimalScratch64::sparse_delivery);
            events@ = Seq::empty();
            scratch_proof::establish(self);
        }
        build_axis_intervals_from_leaves(
            leaves,
            &mut self.dense_labels,
            &mut self.rows,
            &mut self.columns,
            &mut self.row_buckets,
            &mut self.column_buckets,
        )?;
        proof {
            scratch_proof::represented_rows(&self.rows, input_proof::labels(leaves@));
        }
        extract_sparse_chords(&self.rows, &self.columns, &mut self.chord_groups)?;
        self.select_cuts()?;
        self.sparse_partition_into(
            sink,
            #[cfg(verus_only)]
            events,
        )
    }

    /// 将矩形直接写入调用方的 bounds / labels `SoA` 输出。
    ///
    /// 调用开始时清空输出；整个调用不分配堆内存，也不经过 `AoS` 中间结果。
    ///
    /// # Errors
    ///
    /// 输入非法时返回错误，输出为空。
    pub fn decompose_packed(
        &mut self,
        leaves: &[QuadLeaf64],
        output: &mut PackedRectangles64,
    ) -> (result: Result<usize, SparseQuadError>)
        ensures
            final(self).sparse_packed(leaves@, final(output), result),
    {
        proof {
            reveal(SparseOptimalScratch64::sparse_packed);
            reveal(SparseOptimalScratch64::produced);
            scratch_proof::establish(&*self);
        }
        output.clear();
        build_axis_intervals_from_leaves(
            leaves,
            &mut self.dense_labels,
            &mut self.rows,
            &mut self.columns,
            &mut self.row_buckets,
            &mut self.column_buckets,
        )?;
        proof {
            scratch_proof::represented_rows(&self.rows, input_proof::labels(leaves@));
        }
        self.decompose_intervals_packed(output)
    }

    // 两种输入复用同一 packed 扫描核，避免重复单态化。
    #[inline(never)]
    fn decompose_intervals_packed(&mut self, output: &mut PackedRectangles64) -> (result: Result<
        usize,
        SparseQuadError,
    >)
        requires
            old(self).axes_ready(),
            old(output).valid(),
            old(output)@ == Seq::empty(),
        ensures
            final(self).valid(),
            final(output).valid(),
            final(self).rows == old(self).rows,
            final(self).columns == old(self).columns,
            match result {
                Ok(count) => count == final(output)@.len() && final(self).produced(
                    old(self).rows.labels(),
                    final(output)@,
                ),
                Err(_) => false,
            },
    {
        proof {
            reveal(SparseOptimalScratch64::produced);
        }
        extract_sparse_chords(&self.rows, &self.columns, &mut self.chord_groups)?;
        self.select_cuts()?;
        let cut_boundaries = build_cut_masks(
            &self.horizontal_cuts,
            &self.vertical_cuts,
            &mut self.horizontal_cut_masks,
            &mut self.vertical_cut_masks,
        )?;
        proof {
            scratch_proof::prepare_output(self, cut_boundaries);
        }
        let count = {
            let mut scanner = scan::RectScan::new(
                &self.rows,
                &self.horizontal_cut_masks,
                &self.vertical_cut_masks,
                cut_boundaries,
                &mut self.partition,
            )?;
            output::write_packed(&mut scanner, output)?
        };
        proof {
            scratch_proof::establish(&*self);
        }
        Ok(count)
    }

    fn decompose_intervals_borrowed(&mut self) -> (result: Result<&[Rectangle], SparseQuadError>)
        requires
            old(self).axes_ready(),
        ensures
            final(self).valid(),
            final(self).rows == old(self).rows,
            final(self).columns == old(self).columns,
            match result {
                Ok(rectangles) => rectangles@ == final(self).rectangles@ && final(self).produced(
                    old(self).rows.labels(),
                    rectangles@,
                ),
                Err(_) => false,
            },
    {
        proof {
            reveal(SparseOptimalScratch64::produced);
        }
        extract_sparse_chords(&self.rows, &self.columns, &mut self.chord_groups)?;
        self.select_cuts()?;
        self.sparse_partition()
    }
}

impl SparseOptimalScratch64 {
    fn select_cuts(&mut self) -> (result: Result<(), SparseQuadError>)
        requires
            old(self).valid(),
            selection_proof::complete(
                old(self).rows.labels(),
                old(self).chord_groups.horizontal@,
                old(self).chord_groups.vertical@,
            ),
        ensures
            result.is_ok(),
            final(self).valid(),
            final(self).cuts_ready(),
            selection_proof::frame(old(self), final(self)),
    {
        let groups = &self.chord_groups;
        let matching = &mut self.matching;
        let horizontal_cuts = &mut self.horizontal_cuts;
        let vertical_cuts = &mut self.vertical_cuts;

        horizontal_cuts.clear();
        vertical_cuts.clear();

        if groups.horizontal.is_empty() && groups.vertical.is_empty() {
            proof {
                selection_proof::empty(self.rows.labels(), groups.horizontal@, groups.vertical@);
                selection_proof::selected_union(Set::empty(), horizontal_cuts@, vertical_cuts@);
            }
            return Ok(());
        }
        let horizontal_cap = groups.horizontal.len();
        let vertical_cap = groups.vertical.len();
        reserve_exact(horizontal_cuts, horizontal_cap)?;
        reserve_exact(vertical_cuts, vertical_cap)?;

        // chord 的闭段格点至少有三个同色邻像素，不同标签连端点也不能相交。
        // 全图是逐标签图的不相交并，匹配和独立集的大小可直接相加。
        {
            let horizontal = groups.horizontal.as_slice();
            let vertical = groups.vertical.as_slice();
            proof {
                chord_proof::graph_domain(self.rows.labels(), false, horizontal@);
                chord_proof::graph_domain(self.rows.labels(), true, vertical@);
            }
            matching.select_maximum_independent_set(horizontal, vertical);
            select::fill_cuts(horizontal, matching.selected_horizontal(), horizontal_cuts)?;
            select::fill_cuts(vertical, matching.selected_vertical(), vertical_cuts)?;
            proof {
                selection_proof::canonical_cuts(
                    self.rows.labels(),
                    horizontal@,
                    vertical@,
                    matching.selected_horizontal_view(),
                    matching.selected_vertical_view(),
                );
            }
        }
        proof {
            scratch_proof::establish(self);
            assert(self.cuts_ready());
        }
        Ok(())
    }
}

impl SparseOptimalScratch64 {
    fn sparse_partition(&mut self) -> (result: Result<&[Rectangle], SparseQuadError>)
        requires
            old(self).valid(),
            old(self).rows.lines@.len() == 64,
            old(self).rows.boundaries_complete(),
            old(self).cuts_ready(),
        ensures
            final(self).valid(),
            final(self).rows == old(self).rows,
            final(self).columns == old(self).columns,
            match result {
                Ok(rectangles) => rectangles@ == final(self).rectangles@ && rectangles@
                    == final(self).canonical() && rectangles@
                    == crate::partition::optimality::result_for(old(self).rows.labels())
                    && crate::partition::optimal(old(self).rows.labels(), rectangles@),
                Err(_) => false,
            },
    {
        let cut_boundaries = build_cut_masks(
            &self.horizontal_cuts,
            &self.vertical_cuts,
            &mut self.horizontal_cut_masks,
            &mut self.vertical_cut_masks,
        )?;

        proof {
            scratch_proof::prepare_output(self, cut_boundaries);
        }
        {
            let result = &mut self.rectangles;
            result.clear();
            reserve_exact(result, self.rows.intervals.len())?;
            let mut scanner = scan::RectScan::new(
                &self.rows,
                &self.horizontal_cut_masks,
                &self.vertical_cut_masks,
                cut_boundaries,
                &mut self.partition,
            )?;
            output::write_aos(&mut scanner, result)?;
        }
        proof {
            scratch_proof::establish(&*self);
        }
        Ok(self.rectangles.as_slice())
    }
}

impl SparseOptimalScratch64 {
    fn sparse_partition_into<F>(
        &mut self,
        sink: F,
        #[cfg(verus_only)]
        events: &mut Ghost<Seq<sink::proof::Event>>,
    ) -> (result: Result<usize, SparseQuadError>) where
        F: FnMut(Rectangle) -> Result<(), SparseQuadError>,

        requires
            old(self).valid(),
            old(self).rows.lines@.len() == 64,
            old(self).rows.boundaries_complete(),
            old(self).cuts_ready(),
            old(events)@ == Seq::empty(),
        ensures
            final(self).valid(),
            final(self).rows == old(self).rows,
            final(self).columns == old(self).columns,
            sink::proof::delivery(final(self).canonical(), final(events)@, result),
            crate::partition::optimal(old(self).rows.labels(), final(self).canonical()),
            final(self).canonical() == crate::partition::optimality::result_for(
                old(self).rows.labels(),
            ),
    {
        let cut_boundaries = build_cut_masks(
            &self.horizontal_cuts,
            &self.vertical_cuts,
            &mut self.horizontal_cut_masks,
            &mut self.vertical_cut_masks,
        )?;
        proof {
            scratch_proof::prepare_output(self, cut_boundaries);
        }
        let result = partition_rows(
            &self.rows,
            &self.horizontal_cut_masks,
            &self.vertical_cut_masks,
            cut_boundaries,
            &mut self.partition,
            sink,
            #[cfg(verus_only)]
            events,
        );
        proof {
            scratch_proof::establish(self);
        }
        result
    }
}

// Leaf 校验
/// 是否全部为单位像素；只决定执行路径，不代替叶子形状或重叠校验。
const fn all_unit_leaves(leaves: &[QuadLeaf64]) -> (result: bool)
    ensures
        result == (forall|i: int| 0 <= i < leaves@.len() ==> #[trigger] leaves@[i].lod == 0),
{
    let mut index = 0;
    while index < leaves.len()
        invariant
            index <= leaves@.len(),
            forall|i: int| 0 <= i < index ==> #[trigger] leaves@[i].lod == 0,
        decreases leaves@.len() - index,
    {
        if leaves[index].lod != 0 {
            return false;
        }
        index += 1;
    }
    true
}

#[inline]
fn validate_leaf_shape(leaf: QuadLeaf64) -> (result: Result<u8, SparseQuadError>)
    ensures
        proof::leaf_checked(leaf, result),
{
    match validate_square(leaf.u, leaf.v, leaf.lod) {
        Ok(size) => Ok(size),
        Err(ShapeError::LodOutOfRange) => Err(SparseQuadError::LodOutOfRange),
        Err(ShapeError::Misaligned) => Err(SparseQuadError::Misaligned),
        Err(ShapeError::OutOfBounds) => Err(SparseQuadError::OutOfBounds),
    }
}

// 几何类型
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(verus_only, derive(StructuralEq))]
struct Interval {
    start: u8,
    end: u8,
    value: u16,
}

/// 区间直接存入起点对应的槽；位图记录占用，清空只重置位图。
#[derive(Clone, Copy)]
struct IntervalBucket {
    items: [Interval; EDGE],
    starts: u64,
}

exec const EMPTY_BUCKET: IntervalBucket
    ensures
        EMPTY_BUCKET.valid(),
        EMPTY_BUCKET.starts == 0,
{
    IntervalBucket::new()
}

impl IntervalBucket {
    const fn new() -> (result: Self)
        ensures
            result.valid(),
            result.starts == 0,
    {
        let output = Self { items: [Interval { start: 0, end: 0, value: 0 };EDGE], starts: 0 };
        proof {
            proof::bucket_empty(&output);
        }
        output
    }

    const fn clear(&mut self)
        ensures
            final(self).valid(),
            final(self).starts == 0,
            final(self).items@ == old(self).items@,
    {
        self.starts = 0;
        proof {
            proof::bucket_empty(self);
        }
    }

    fn try_push(&mut self, interval: Interval) -> (result: Result<(), SparseQuadError>)
        requires
            old(self).valid(),
            proof::interval_valid(interval),
        ensures
            final(self).valid(),
            result.is_ok() <==> old(self).starts & (1u64 << interval.start as u64) == 0,
            result.is_ok() ==> final(self).starts == old(self).starts | (1u64
                << interval.start as u64) && final(self).items@ == old(self).items@.update(
                interval.start as int,
                interval,
            ),
            result.is_err() ==> result is Err && result->Err_0 is Overlap && final(self).starts
                == old(self).starts && final(self).items@ == old(self).items@,
    {
        let ghost before = self.items@;
        let ghost starts = self.starts;
        let slot = self.items.get_mut(usize::from(interval.start)).ok_or(
            SparseQuadError::CapacityOverflow,
        )?;
        let bit = 1u64 << u32::from(interval.start);
        if self.starts & bit != 0 {
            return Err(SparseQuadError::Overlap);
        }
        *slot = interval;
        self.starts |= bit;
        proof {
            proof::bucket_insert(before, starts, interval, self);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[cfg_attr(verus_only, derive(StructuralEq))]
struct LineRange {
    start: usize,
    end: usize,
}

/// 验证目标：构建成功后，每条线引用其最大同标签非零闭开区间，按起点严格递增且互不相交。
/// 相邻同标签区间必须合并；区间展开恰等于对应像素行／列，不改变标签或背景。
/// `boundaries` 可保守多标，但相邻线内容不同时必须置位；第 0 线由分区入口单独处理。
/// 行间可复用同一只读区间片段，全部引用范围有效；每轴存储区间数至多 4096。
struct AxisIntervals {
    lines: FixedVec<LineRange, EDGE>,
    intervals: FixedVec<Interval, MAX_AXIS_INTERVALS>,
    boundaries: u64,
}

impl AxisIntervals {
    const fn new() -> (result: Self)
        ensures
            result.valid(),
            result.lines@.len() == 0,
            result.intervals@.len() == 0,
            result.boundaries == 0,
    {
        let output = Self {
            lines: FixedVec::new(LineRange { start: 0, end: 0 }),
            intervals: FixedVec::new(EMPTY_INTERVAL),
            boundaries: 0,
        };
        proof {
            proof::empty_axis(&output);
        }
        output
    }

    fn clear_for_build(&mut self) -> (result: Result<(), SparseQuadError>)
        requires
            old(self).valid(),
        ensures
            result.is_ok(),
            final(self).valid(),
            final(self).lines@.len() == 64,
            final(self).intervals@.len() == 0,
            final(self).boundaries == 0,
    {
        self.lines.clear();
        self.intervals.clear();
        self.boundaries = 0;
        reserve_exact(&self.lines, EDGE)?;
        self.lines.resize(EDGE, LineRange { start: 0, end: 0 });
        proof {
            proof::cleared_axis(self);
        }
        Ok(())
    }

    fn line(&self, index: usize) -> (result: &[Interval])
        requires
            self.valid(),
            index < self.lines@.len(),
        ensures
            result@ == self.line_spec(index as int),
            proof::line_valid(result@),
    {
        let range = get(&self.lines, index);
        slice(&self.intervals, range.start..range.end)
    }

    const fn publish_line(&mut self, index: usize, range: LineRange)
        requires
            old(self).valid(),
            index < old(self).lines@.len(),
            old(self).range_valid(range),
        ensures
            final(self).valid(),
            final(self).lines@ == old(self).lines@.update(index as int, range),
            final(self).intervals@ == old(self).intervals@,
            final(self).boundaries == old(self).boundaries,
    {
        proof {
            proof::publication_preserves_owner(self, index, range);
        }
        self.lines.set(index, range);
    }
}

// 从 leaves 构造轴区间
/// 三种输入策略共用的边界：任意叶子列表均执行真实校验；合法图必成功。
/// 错误仅来自叶子形状或覆盖重叠，失败后两轴仍是有效所有者，供下次清空复用。
fn build_axis_intervals_from_leaves(
    leaves: &[QuadLeaf64],
    dense_labels: &mut DenseLabels64,
    rows: &mut AxisIntervals,
    columns: &mut AxisIntervals,
    row_buckets: &mut [IntervalBucket; EDGE],
    column_buckets: &mut [IntervalBucket; EDGE],
) -> (result: Result<(), SparseQuadError>)
    requires
        old(rows).valid(),
        old(columns).valid(),
    ensures
        final(rows).valid(),
        final(columns).valid(),
        input_proof::checked(leaves@, result),
        result.is_ok() == input_proof::valid(leaves@),
        match result {
            Ok(()) => failure_proof::failure_for(leaves@).is_none(),
            Err(error) => failure_proof::failure_for(leaves@) == Some(error),
        },
        result.is_ok() ==> final(rows).represents(input_proof::labels(leaves@), false)
            && final(columns).represents(input_proof::labels(leaves@), true)
            && final(rows).boundaries_complete() && final(columns).boundaries_complete(),
{
    let result = if leaves.len() >= dense::DENSE_LEAF_THRESHOLD {
        match dense::rasterize_leaves(leaves, dense_labels, row_buckets) {
            Ok(()) => dense::build_axes(dense_labels, rows, columns, column_buckets),
            Err(error) => {
                proof {
                    failure_proof::raster_result(leaves@, error);
                }
                Err(error)
            },
        }
    } else {
        match seed_leaf_axis_intervals(leaves, row_buckets, column_buckets) {
            Ok(true) => build_unit_leaf_axes(
                Ghost(leaves@),
                row_buckets,
                column_buckets,
                rows,
                columns,
            ),
            Ok(false) => {
                let result = build_event_leaf_axes(
                    Ghost(leaves@),
                    row_buckets,
                    column_buckets,
                    rows,
                    columns,
                );
                proof {
                    if result is Err {
                        input_proof::checked_status(leaves@, result);
                        failure_proof::sweep_result(leaves@);
                    }
                }
                result
            },
            Err(error) => {
                proof {
                    failure_proof::seed_result(leaves@, error);
                }
                Err(error)
            },
        }
    };
    proof {
        input_proof::checked_status(leaves@, result);
        if result is Ok {
            failure_proof::valid_result(leaves@);
        }
    }
    result
}

fn build_event_leaf_axes(
    Ghost(leaves): Ghost<Seq<QuadLeaf64>>,
    row_buckets: &[IntervalBucket; EDGE],
    column_buckets: &[IntervalBucket; EDGE],
    rows: &mut AxisIntervals,
    columns: &mut AxisIntervals,
) -> (result: Result<(), SparseQuadError>)
    requires
        old(rows).valid(),
        old(columns).valid(),
        input_proof::seeded(leaves, row_buckets@, false),
        input_proof::seeded(leaves, column_buckets@, true),
    ensures
        final(rows).valid(),
        final(columns).valid(),
        input_proof::checked(leaves, result),
        result.is_ok() == input_proof::valid(leaves),
        result is Err ==> result->Err_0 is Overlap,
        result.is_ok() ==> final(rows).represents(input_proof::labels(leaves), false)
            && final(columns).represents(input_proof::labels(leaves), true)
            && final(rows).boundaries_complete() && final(columns).boundaries_complete(),
{
    proof {
        input_proof::seeded_domain(leaves, row_buckets@, false);
        input_proof::seeded_domain(leaves, column_buckets@, true);
    }
    let result = build_axis_intervals_from_buckets(row_buckets, rows, true);
    proof {
        if result is Err {
            input_proof::seeded_validity(leaves, row_buckets@, false);
            input_proof::checked_status(leaves, Err(result->Err_0));
        }
    }
    result?;
    proof {
        input_proof::event_axis_completed(leaves, row_buckets@, rows, false);
        input_proof::seeded_validity(leaves, column_buckets@, true);
    }
    build_axis_intervals_from_buckets(column_buckets, columns, false)?;
    proof {
        input_proof::event_axis_completed(leaves, column_buckets@, columns, true);
    }
    Ok(())
}

fn build_unit_leaf_axes(
    Ghost(leaves): Ghost<Seq<QuadLeaf64>>,
    row_buckets: &[IntervalBucket; EDGE],
    column_buckets: &[IntervalBucket; EDGE],
    rows: &mut AxisIntervals,
    columns: &mut AxisIntervals,
) -> (result: Result<(), SparseQuadError>)
    requires
        old(rows).valid(),
        old(columns).valid(),
        input_proof::seeded(leaves, row_buckets@, false),
        input_proof::seeded(leaves, column_buckets@, true),
        forall|i: int| 0 <= i < leaves.len() ==> #[trigger] leaves[i].lod == 0,
    ensures
        result.is_ok(),
        input_proof::valid(leaves),
        final(rows).represents(input_proof::labels(leaves), false),
        final(columns).represents(input_proof::labels(leaves), true),
        final(rows).boundaries_complete(),
        final(columns).boundaries_complete(),
{
    proof {
        input_proof::seeded_units(leaves, row_buckets@, false);
        input_proof::seeded_units(leaves, column_buckets@, true);
    }
    build_complete_axis_intervals_from_buckets(row_buckets, rows)?;
    build_complete_axis_intervals_from_buckets(column_buckets, columns)?;
    proof {
        input_proof::unit_axis_completed(leaves, row_buckets@, rows, false);
        input_proof::unit_axis_completed(leaves, column_buckets@, columns, true);
    }
    Ok(())
}

/// 只清一个 bucket 的占用位，所有槽位内容保持不变。
#[inline]
fn clear_interval_bucket(buckets: &mut [IntervalBucket; EDGE], index: usize)
    requires
        index < 64,
    ensures
        final(buckets)@[index as int].valid(),
        final(buckets)@[index as int].starts == 0,
        forall|i: int|
            0 <= i < 64 ==> #[trigger] final(buckets)@[i].items@ == old(buckets)@[i].items@,
        forall|i: int|
            0 <= i < 64 && i != index ==> #[trigger] final(buckets)@[i] == old(buckets)@[i],
{
    {
        let bucket = crate::optimal::get_mut(buckets, index);
        bucket.clear();
    }
    proof {
        proof::bucket_items_frame(old(buckets)@, buckets@, index);
    }
}

fn prepare_interval_buckets(buckets: &mut [IntervalBucket; EDGE])
    ensures
        forall|i: int| 0 <= i < 64 ==> #[trigger] final(buckets)@[i].valid(),
        forall|i: int| 0 <= i < 64 ==> #[trigger] final(buckets)@[i].starts == 0,
        forall|i: int|
            0 <= i < 64 ==> #[trigger] final(buckets)@[i].items@ == old(buckets)@[i].items@,
{
    let mut index = 0;
    while index < EDGE
        invariant
            index <= 64,
            forall|i: int| 0 <= i < index ==> #[trigger] buckets@[i].valid(),
            forall|i: int| 0 <= i < index ==> #[trigger] buckets@[i].starts == 0,
            forall|i: int| 0 <= i < 64 ==> #[trigger] buckets@[i].items@ == old(buckets)@[i].items@,
        decreases 64 - index,
    {
        clear_interval_bucket(buckets, index);
        index += 1;
    }
}

#[inline]
fn push_leaf_origin<const COLUMNS: bool>(
    leaf: QuadLeaf64,
    size: u8,
    buckets: &mut [IntervalBucket; EDGE],
) -> (result: Result<(), SparseQuadError>)
    requires
        proof::leaf_valid(leaf),
        size == crate::geometry::side(leaf.lod),
        forall|line: int| 0 <= line < 64 ==> #[trigger] old(buckets)@[line].valid(),
    ensures
        input_proof::origin_write(old(buckets)@, final(buckets)@, leaf, COLUMNS, result),
        forall|line: int| 0 <= line < 64 ==> #[trigger] final(buckets)@[line].valid(),
{
    let line = if COLUMNS {
        leaf.u
    } else {
        leaf.v
    };
    let start = if COLUMNS {
        leaf.v
    } else {
        leaf.u
    };
    let interval = Interval { start, end: start + size, value: leaf.value.get() };
    proof {
        input_proof::bit_test(buckets@[line as int].starts, start);
    }
    let result = {
        let bucket = crate::optimal::get_mut(buckets, usize::from(line));
        bucket.try_push(interval)
    };
    proof {
        input_proof::origin_inserted(old(buckets)@, buckets@, leaf, COLUMNS, result);
    }
    result
}

#[inline]
fn push_leaf_axis_intervals_one(
    leaf: QuadLeaf64,
    row_buckets: &mut [IntervalBucket; EDGE],
    column_buckets: &mut [IntervalBucket; EDGE],
) -> (result: Result<(), SparseQuadError>)
    requires
        forall|line: int| 0 <= line < 64 ==> #[trigger] old(row_buckets)@[line].valid(),
        forall|line: int| 0 <= line < 64 ==> #[trigger] old(column_buckets)@[line].valid(),
    ensures
        input_proof::seed_write(
            old(row_buckets)@,
            final(row_buckets)@,
            old(column_buckets)@,
            final(column_buckets)@,
            leaf,
            result,
        ),
        input_proof::seed_context(
            old(row_buckets)@,
            final(row_buckets)@,
            old(column_buckets)@,
            final(column_buckets)@,
            leaf,
            result,
        ),
        forall|line: int| 0 <= line < 64 ==> #[trigger] final(row_buckets)@[line].valid(),
        forall|line: int| 0 <= line < 64 ==> #[trigger] final(column_buckets)@[line].valid(),
{
    let result = match validate_leaf_shape(leaf) {
        Ok(size) => match push_leaf_origin::<false>(leaf, size, row_buckets) {
            Ok(()) => push_leaf_origin::<true>(leaf, size, column_buckets),
            Err(error) => Err(error),
        },
        Err(error) => Err(error),
    };
    proof {
        input_proof::seed_frontiers(
            old(row_buckets)@,
            row_buckets@,
            old(column_buckets)@,
            column_buckets@,
            leaf,
            result,
        );
    }
    result
}

/// 原点事件表不要求输入排序；相同原点立即拒绝，其余覆盖重叠由行扫描检查。
fn seed_leaf_axis_intervals(
    leaves: &[QuadLeaf64],
    row_buckets: &mut [IntervalBucket; EDGE],
    column_buckets: &mut [IntervalBucket; EDGE],
) -> (result: Result<bool, SparseQuadError>)
    ensures
        forall|line: int| 0 <= line < 64 ==> #[trigger] final(row_buckets)@[line].valid(),
        forall|line: int| 0 <= line < 64 ==> #[trigger] final(column_buckets)@[line].valid(),
        match result {
            Ok(unit) => input_proof::seeded(leaves@, final(row_buckets)@, false)
                && input_proof::seeded(leaves@, final(column_buckets)@, true) && unit == (forall|
                i: int,
            |
                0 <= i < leaves@.len() ==> #[trigger] leaves@[i].lod == 0),
            Err(error) => input_proof::checked(leaves@, Err(error)) && failure_proof::seed_error(
                leaves@,
                error,
            ),
        },
{
    prepare_interval_buckets(row_buckets);
    prepare_interval_buckets(column_buckets);
    proof {
        input_proof::seeded_empty(row_buckets@, false);
        input_proof::seeded_empty(column_buckets@, true);
    }
    let mut all_lod_zero = true;
    let mut index = 0;
    while index < leaves.len()
        invariant
            index <= leaves@.len(),
            input_proof::seeded(leaves@.take(index as int), row_buckets@, false),
            input_proof::seeded(leaves@.take(index as int), column_buckets@, true),
            all_lod_zero == (forall|i: int| 0 <= i < index ==> #[trigger] leaves@[i].lod == 0),
        decreases leaves@.len() - index,
    {
        let leaf = crate::optimal::copy(leaves, index);
        let result = push_leaf_axis_intervals_one(leaf, row_buckets, column_buckets);
        proof {
            input_proof::prefix_step(leaves@, index as int);
        }
        proof {
            if result is Err {
                failure_proof::seed_failed(leaves@, index as int, result->Err_0);
                input_proof::error_prefix(leaves@, index as int + 1, result->Err_0);
            }
        }
        result?;
        all_lod_zero &= leaf.lod == 0;
        index += 1;
    }
    proof {
        assert(leaves@.take(index as int) =~= leaves@);
    }
    Ok(all_lod_zero)
}

// 轴区间构建
fn append_bucket_line(bucket: &IntervalBucket, output: &mut AxisIntervals) -> (result: Result<
    LineRange,
    SparseQuadError,
>)
    requires
        bucket.disjoint(),
        old(output).valid(),
        old(output).intervals@.len() <= MAX_AXIS_INTERVALS - EDGE,
    ensures
        result.is_ok(),
        final(output).valid(),
        final(output).lines == old(output).lines,
        final(output).boundaries == old(output).boundaries,
        result->Ok_0.start == old(output).intervals@.len(),
        result->Ok_0.end == final(output).intervals@.len(),
        old(output).intervals@.len() <= final(output).intervals@.len() <= old(
            output,
        ).intervals@.len() + EDGE,
        final(output).intervals@.take(old(output).intervals@.len() as int) == old(
            output,
        ).intervals@,
        proof::line_valid(final(output).intervals@.skip(old(output).intervals@.len() as int)),
        forall|p: int|
            0 <= p < 64 ==> #[trigger] proof::line_value(
                final(output).intervals@.skip(old(output).intervals@.len() as int),
                p,
            ) == proof::bucket_value(bucket, p),
{
    let start = output.intervals.len();
    let mut starts = bucket.starts;
    reserve_exact(&output.intervals, starts.count_ones() as usize)?;
    proof {
        proof::bucket_started(bucket);
        assert(output.intervals@.skip(start as int) =~= Seq::<Interval>::empty());
    }
    while starts != 0
        invariant
            output.valid(),
            start == old(output).intervals@.len(),
            start <= MAX_AXIS_INTERVALS - EDGE,
            output.lines == old(output).lines,
            output.boundaries == old(output).boundaries,
            forall|i: int|
                0 <= i < output.lines@.len() ==> #[trigger] output.lines@[i].end <= start,
            output.intervals@.take(start as int) == old(output).intervals@,
            proof::bucket_progress(bucket, output.intervals@.skip(start as int), starts),
            output.intervals@.len() == start + output.intervals@.skip(start as int).len(),
        decreases starts,
    {
        let ghost previous = output.intervals@.skip(start as int);
        proof {
            proof::lowest(starts);
        }
        let slot = starts.trailing_zeros() as usize;
        let interval = *get(&bucket.items, slot);
        proof {
            proof::bucket_next(
                bucket,
                output.intervals@.skip(start as int),
                starts,
                slot as u64,
                starts & ((starts - 1) as u64),
            );
        }
        push_merged_interval(output, start, interval)?;
        proof {
            assert(output.intervals@.skip(start as int) =~= proof::merged(previous, interval));
        }
        starts &= starts - 1;
    }
    proof {
        let mask = bucket.starts;
        assert(mask & !0u64 == mask) by (bit_vector);
    }
    Ok(LineRange { start, end: output.intervals.len() })
}

fn publish_bucket_line(
    buckets: &[IntervalBucket; EDGE],
    output: &mut AxisIntervals,
    line: usize,
    previous: LineRange,
) -> (result: Result<LineRange, SparseQuadError>)
    requires
        line < 64,
        proof::complete_progress(buckets@, old(output), line as int),
        buckets@[line as int].disjoint(),
        old(output).range_valid(previous),
        line == 0 ==> previous.start == 0 && previous.end == 0,
        line > 0 ==> previous == old(output).lines@[line as int - 1],
    ensures
        result.is_ok(),
        proof::complete_progress(buckets@, final(output), line as int + 1),
        final(output).range_valid(result->Ok_0),
        final(output).lines@[line as int] == result->Ok_0,
{
    let bucket = get(buckets, line);
    let appended = append_bucket_line(bucket, output)?;
    let start = appended.start;
    let end = appended.end;
    proof {
        assert(output.intervals@.take(old(output).intervals@.len() as int) =~= old(
            output,
        ).intervals@);
        proof::keep_published(output, old(output));
    }
    let ghost new_line = output.intervals@.subrange(start as int, end as int);
    proof {
        assert(new_line =~= output.intervals@.skip(start as int));
    }
    let reused = end - start == previous.end - previous.start && slice(
        &output.intervals,
        start..end,
    ) == slice(&output.intervals, previous.start..previous.end);
    let range = if reused {
        output.intervals.resize(start, EMPTY_INTERVAL);
        proof {
            assert(output.intervals@ == old(output).intervals@);
        }
        previous
    } else {
        output.boundaries |= 1u64 << line;
        LineRange { start, end }
    };
    proof {
        assert(output.intervals@.take(old(output).intervals@.len() as int) =~= old(
            output,
        ).intervals@);
        proof::keep_published(output, old(output));
        assert(output.range_valid(range));
        assert(output.intervals@.subrange(range.start as int, range.end as int) == new_line);
    }
    output.publish_line(line, range);
    proof {
        proof::boundary_kept(old(output).boundaries, output.boundaries, line as u64);
        proof::complete_step_finished(
            buckets@,
            old(output),
            output,
            line,
            range,
            previous,
            new_line,
        );
    }
    Ok(range)
}

fn build_complete_axis_intervals_from_buckets(
    buckets: &[IntervalBucket; EDGE],
    output: &mut AxisIntervals,
) -> (result: Result<(), SparseQuadError>)
    requires
        old(output).valid(),
        forall|i: int| 0 <= i < 64 ==> #[trigger] buckets@[i].disjoint(),
    ensures
        result.is_ok(),
        proof::complete_progress(buckets@, final(output), 64),
{
    output.clear_for_build()?;
    let mut previous = LineRange { start: 0, end: 0 };
    let mut line = 0;
    proof {
        proof::complete_started(buckets@, output);
    }
    while line < EDGE
        invariant
            proof::complete_progress(buckets@, output, line as int),
            output.range_valid(previous),
            line == 0 ==> previous.start == 0 && previous.end == 0,
            line > 0 ==> previous == output.lines@[line as int - 1],
            forall|i: int| 0 <= i < 64 ==> #[trigger] buckets@[i].disjoint(),
        decreases 64 - line,
    {
        previous = publish_bucket_line(buckets, output, line, previous)?;
        line += 1;
    }
    Ok(())
}

/// 事件扫描阶段独占的活跃槽与到期位；复用原先两个局部缓冲。
struct AxisEventSweep {
    active: IntervalBucket,
    end_masks: [u64; EDGE],
}

impl AxisEventSweep {
    const fn new() -> (result: Self)
        ensures
            result.active.valid(),
            result.active.starts == 0,
            forall|line: int| 0 <= line < 64 ==> #[trigger] result.end_masks@[line] == 0,
    {
        Self { active: IntervalBucket::new(), end_masks: [0u64;EDGE] }
    }

    /// 先删除本行到期的槽；没有起止事件时不写入活跃状态。
    #[inline]
    fn expire_line(&mut self, buckets: &[IntervalBucket; EDGE], line: usize) -> (changed: bool)
        requires
            line < 64,
            event_proof::model(buckets@, old(self), line as int - 1, 0),
        ensures
            event_proof::model(buckets@, final(self), line as int, buckets@[line as int].starts),
            changed == (buckets@[line as int].starts | old(self).end_masks@[line as int] != 0),
            final(self).active.starts == old(self).active.starts & !old(
                self,
            ).end_masks@[line as int],
            final(self).active.items@ == old(self).active.items@,
            final(self).end_masks@ == old(self).end_masks@,
            !changed ==> buckets@[line as int].starts == 0 && final(self).active.starts == old(
                self,
            ).active.starts && final(self).active.items@ == old(self).active.items@,
    {
        let expired = *get(&self.end_masks, line);
        let changed = get(buckets, line).starts | expired != 0;
        proof {
            event_proof::union_empty(buckets@[line as int].starts, expired);
        }
        if changed {
            self.active.starts &= !expired;
        }
        proof {
            if !changed {
                let mask = old(self).active.starts;
                assert(mask & !expired == mask) by (bit_vector)
                    requires
                        expired == 0,
                ;
            }
            event_proof::expired(buckets@, old(self), self, line);
        }
        changed
    }

    /// 插入当前最低原点事件并登记到期位；相同活跃起点的碰撞已经构成覆盖重叠。
    #[inline]
    fn insert_event(
        &mut self,
        buckets: &[IntervalBucket; EDGE],
        line: usize,
        remaining: &mut u64,
    ) -> (result: Result<(), SparseQuadError>)
        requires
            line < 64,
            *old(remaining) != 0,
            event_proof::model(buckets@, old(self), line as int, *old(remaining)),
        ensures
            match result {
                Ok(()) => event_proof::model(buckets@, final(self), line as int, *final(remaining))
                    && *final(remaining) < *old(remaining),
                Err(error) => error is Overlap && event_proof::overlap(buckets@),
            },
    {
        proof {
            proof::lowest(*remaining);
        }
        let slot = remaining.trailing_zeros() as usize;
        proof {
            event_proof::selected(buckets@, self, line, *remaining, slot as u64);
            input_proof::bit_test(self.active.starts, slot as u8);
        }
        let interval = *get(&get(buckets, line).items, slot);
        let result = self.active.try_push(interval);
        proof {
            if result is Err {
                event_proof::collision(buckets@, old(self), line, *old(remaining), slot as u64);
            }
        }
        result?;
        let end_line = line + usize::from(interval.end - interval.start);
        if end_line < EDGE {
            *crate::optimal::get_mut(&mut self.end_masks, end_line) |= 1u64 << interval.start;
        }
        *remaining &= *remaining - 1;
        proof {
            event_proof::inserted(
                buckets@,
                old(self),
                self,
                line,
                *old(remaining),
                *remaining,
                slot as u64,
            );
        }
        Ok(())
    }

    #[inline]
    fn insert_line_events(&mut self, buckets: &[IntervalBucket; EDGE], line: usize) -> (result:
        Result<(), SparseQuadError>)
        requires
            line < 64,
            event_proof::model(buckets@, old(self), line as int, buckets@[line as int].starts),
        ensures
            match result {
                Ok(()) => event_proof::model(buckets@, final(self), line as int, 0),
                Err(error) => error is Overlap && event_proof::overlap(buckets@),
            },
    {
        let mut remaining = get(buckets, line).starts;
        while remaining != 0
            invariant
                event_proof::model(buckets@, self, line as int, remaining),
            decreases remaining,
        {
            self.insert_event(buckets, line, &mut remaining)?;
        }
        Ok(())
    }
}

fn publish_event_line(
    buckets: &[IntervalBucket; EDGE],
    state: &mut AxisEventSweep,
    output: &mut AxisIntervals,
    line: usize,
    previous: LineRange,
    validate_overlap: bool,
) -> (result: Result<LineRange, SparseQuadError>)
    requires
        line < 64,
        event_proof::progress(buckets@, old(state), old(output), line as int, previous),
        !validate_overlap ==> !event_proof::overlap(buckets@),
    ensures
        final(output).valid(),
        match result {
            Ok(range) => event_proof::progress(
                buckets@,
                final(state),
                final(output),
                line as int + 1,
                range,
            ),
            Err(error) => error is Overlap && event_proof::overlap(buckets@),
        },
{
    let changed = state.expire_line(buckets, line);
    let range = if changed {
        output.boundaries |= 1u64 << line;
        state.insert_line_events(buckets, line)?;
        proof {
            if !validate_overlap {
                event_proof::active_disjoint(buckets@, state, line as int);
            }
        }
        let result = append_active_line(&state.active, output, validate_overlap);
        proof {
            assert(output.intervals@.take(old(output).intervals@.len() as int) =~= old(
                output,
            ).intervals@);
            proof::keep_published(output, old(output));
        }
        match result {
            Ok(range) => range,
            Err(error) => {
                proof {
                    event_proof::active_overlap(buckets@, state, line as int);
                }
                return Err(error);
            },
        }
    } else {
        previous
    };
    proof {
        assert(output.intervals@.take(old(output).intervals@.len() as int) =~= old(
            output,
        ).intervals@);
        assert(output.range_valid(range));
        proof::boundary_kept(old(output).boundaries, output.boundaries, line as u64);
    }
    output.publish_line(line, range);
    proof {
        event_proof::step_finished(
            buckets@,
            old(state),
            state,
            old(output),
            output,
            line,
            previous,
            range,
        );
    }
    Ok(range)
}

fn build_axis_intervals_from_buckets(
    buckets: &[IntervalBucket; EDGE],
    output: &mut AxisIntervals,
    validate_overlap: bool,
) -> (result: Result<(), SparseQuadError>)
    requires
        old(output).valid(),
        event_proof::domain(buckets@),
        !validate_overlap ==> !event_proof::overlap(buckets@),
    ensures
        final(output).valid(),
        match result {
            Ok(()) => !event_proof::overlap(buckets@) && final(output).lines@.len() == 64
                && final(output).boundaries_complete() && (forall|line: int, pos: int|
                0 <= line < 64 && 0 <= pos < 64 ==> #[trigger] proof::line_value(
                    final(output).line_spec(line),
                    pos,
                ) == event_proof::value_at(buckets@, line, pos)),
            Err(error) => error is Overlap && event_proof::overlap(buckets@),
        },
{
    output.clear_for_build()?;
    let mut state = AxisEventSweep::new();
    let mut range = LineRange { start: 0, end: 0 };
    let mut line = 0;
    proof {
        event_proof::started(buckets@, &state);
        event_proof::progress_started(buckets@, &state, output);
    }
    while line < EDGE
        invariant
            event_proof::progress(buckets@, &state, output, line as int, range),
            !validate_overlap ==> !event_proof::overlap(buckets@),
        decreases 64 - line,
    {
        range = publish_event_line(buckets, &mut state, output, line, range, validate_overlap)?;
        line += 1;
    }
    proof {
        event_proof::progress_completed(buckets@, &state, output, range);
    }
    Ok(())
}

/// 以起点顺序检查并合并活跃区间；重叠检查仍在对应区间的追加之前。
fn append_active_line(
    bucket: &IntervalBucket,
    output: &mut AxisIntervals,
    validate_overlap: bool,
) -> (result: Result<LineRange, SparseQuadError>)
    requires
        bucket.valid(),
        old(output).valid(),
        old(output).intervals@.len() <= MAX_AXIS_INTERVALS - EDGE,
        !validate_overlap ==> bucket.disjoint(),
    ensures
        final(output).valid(),
        final(output).lines == old(output).lines,
        final(output).boundaries == old(output).boundaries,
        old(output).intervals@.len() <= final(output).intervals@.len() <= old(
            output,
        ).intervals@.len() + EDGE,
        final(output).intervals@.take(old(output).intervals@.len() as int) == old(
            output,
        ).intervals@,
        proof::line_valid(final(output).intervals@.skip(old(output).intervals@.len() as int)),
        match result {
            Ok(range) => range.start == old(output).intervals@.len() && range.end
                == final(output).intervals@.len() && bucket.disjoint() && (forall|p: int|
                0 <= p < 64 ==> #[trigger] proof::line_value(
                    final(output).intervals@.skip(old(output).intervals@.len() as int),
                    p,
                ) == proof::bucket_value(bucket, p)),
            Err(error) => error is Overlap && !bucket.disjoint(),
        },
{
    let start = output.intervals.len();
    let mut remaining = bucket.starts;
    reserve_exact(&output.intervals, remaining.count_ones() as usize)?;
    let mut previous_end = 0u8;
    proof {
        event_proof::ordered_started(bucket);
        assert(output.intervals@.skip(start as int) =~= Seq::<Interval>::empty());
    }
    while remaining != 0
        invariant
            output.valid(),
            start == old(output).intervals@.len(),
            start <= MAX_AXIS_INTERVALS - EDGE,
            output.lines == old(output).lines,
            output.boundaries == old(output).boundaries,
            forall|i: int|
                0 <= i < output.lines@.len() ==> #[trigger] output.lines@[i].end <= start,
            output.intervals@.take(start as int) == old(output).intervals@,
            output.intervals@.len() == start + output.intervals@.skip(start as int).len(),
            event_proof::ordered_prefix(
                bucket,
                output.intervals@.skip(start as int),
                remaining,
                previous_end,
            ),
            !validate_overlap ==> bucket.disjoint(),
        decreases remaining,
    {
        let ghost before = output.intervals@.skip(start as int);
        let ghost old_end = previous_end;
        let ghost old_remaining = remaining;
        proof {
            proof::lowest(remaining);
        }
        let slot = remaining.trailing_zeros() as usize;
        proof {
            event_proof::ordered_selected(bucket, before, remaining, previous_end, slot as u64);
        }
        let interval = *get(&bucket.items, slot);
        if validate_overlap && previous_end > interval.start {
            return Err(SparseQuadError::Overlap);
        }
        previous_end = interval.end;
        push_merged_interval(output, start, interval)?;
        remaining &= remaining - 1;
        proof {
            assert(output.intervals@.skip(start as int) =~= proof::merged(before, interval));
            event_proof::ordered_advanced(
                bucket,
                before,
                output.intervals@.skip(start as int),
                old_remaining,
                remaining,
                old_end,
                slot as u64,
            );
        }
    }
    proof {
        event_proof::ordered_complete(bucket, output.intervals@.skip(start as int), previous_end);
    }
    Ok(LineRange { start, end: output.intervals.len() })
}

fn push_merged_interval(
    output: &mut AxisIntervals,
    line_start: usize,
    interval: Interval,
) -> (result: Result<(), SparseQuadError>)
    requires
        old(output).valid(),
        line_start <= old(output).intervals@.len() < MAX_AXIS_INTERVALS,
        proof::appendable(old(output).intervals@.skip(line_start as int), interval),
        forall|i: int|
            0 <= i < old(output).lines@.len() ==> #[trigger] old(output).lines@[i].end
                <= line_start,
    ensures
        result.is_ok(),
        final(output).valid(),
        final(output).lines == old(output).lines,
        final(output).boundaries == old(output).boundaries,
        final(output).intervals@ == old(output).intervals@.take(line_start as int) + proof::merged(
            old(output).intervals@.skip(line_start as int),
            interval,
        ),
{
    proof {
        proof::prefix_preserves_owner(output, line_start);
    }
    if line_start < output.intervals.len() {
        let last_index = output.intervals.len() - 1;
        proof {
            proof::slot_preserves_owner(output, last_index);
        }
        let joined = {
            let last = output.intervals.slot_mut(last_index);
            if last.value == interval.value && last.end == interval.start {
                last.end = interval.end;
                true
            } else {
                false
            }
        };
        if joined {
            proof {
                assert(output.intervals@ =~= old(output).intervals@.take(line_start as int)
                    + proof::merged(old(output).intervals@.skip(line_start as int), interval));
                assert(output.intervals@.take(line_start as int) =~= old(output).intervals@.take(
                    line_start as int,
                ));
                proof::keep_prefix(output, old(output), line_start);
            }
            return Ok(());
        }
    }
    reserve_one(&output.intervals)?;
    proof {
        proof::append_preserves_owner(output, interval);
    }
    output.intervals.push(interval);
    proof {
        assert(output.intervals@ =~= old(output).intervals@.take(line_start as int) + proof::merged(
            old(output).intervals@.skip(line_start as int),
            interval,
        ));
        assert(output.intervals@.take(line_start as int) =~= old(output).intervals@.take(
            line_start as int,
        ));
        proof::keep_prefix(output, old(output), line_start);
    }
    Ok(())
}

// Chord 提取
struct SparseChords {
    horizontal: ChordBuffer<ValuedChord>,
    vertical: ChordBuffer<ValuedChord>,
}

impl SparseChords {
    const fn new() -> (result: Self)
        ensures
            result.horizontal.valid(),
            result.vertical.valid(),
            result.horizontal@.len() == 0,
            result.vertical@.len() == 0,
    {
        Self { horizontal: FixedVec::new(EMPTY_CHORD), vertical: FixedVec::new(EMPTY_CHORD) }
    }

    const fn clear(&mut self)
        requires
            old(self).horizontal.valid(),
            old(self).vertical.valid(),
        ensures
            final(self).horizontal.valid(),
            final(self).vertical.valid(),
            final(self).horizontal@.len() == 0,
            final(self).vertical@.len() == 0,
    {
        self.horizontal.clear();
        self.vertical.clear();
    }
}

/// 验证目标：完整且无重复地提取每条内部格线两侧最大同标签区间 a、b 的非空交集，
/// 条件为 `a.start != b.start ∧ a.end != b.end`。交集端点各有恰三个该标签邻单元，
/// 内部格点有四个；这与同标签凹角间内部 chord 的几何定义须证明等价。
/// 同一直线的 chord 闭段互不相交，不同标签的 chord 连端点也不相交。
fn extract_sparse_chords(
    rows: &AxisIntervals,
    columns: &AxisIntervals,
    groups: &mut SparseChords,
) -> (result: Result<(), SparseQuadError>)
    requires
        rows.valid(),
        rows.lines@.len() == 64,
        rows.boundaries_complete(),
        columns.represents(rows.labels(), true),
        columns.boundaries_complete(),
        old(groups).horizontal.valid(),
        old(groups).vertical.valid(),
    ensures
        result.is_ok(),
        final(groups).horizontal.valid(),
        final(groups).vertical.valid(),
        chord_proof::axis_collected(rows.labels(), false, final(groups).horizontal@, 64),
        chord_proof::axis_collected(rows.labels(), true, final(groups).vertical@, 64),
        chord_proof::ids(final(groups).horizontal@).to_set() == crate::partition::good::chords(
            rows.labels(),
            false,
        ),
        chord_proof::ids(final(groups).vertical@).to_set() == crate::partition::good::chords(
            rows.labels(),
            true,
        ),
        crate::optimal::graph::proof::chords_valid(final(groups).horizontal@, false),
        crate::optimal::graph::proof::chords_valid(final(groups).vertical@, true),
{
    groups.clear();
    proof {
        chord_proof::rows_self(rows);
    }
    let mut y = 1u8;
    while y < EDGE_U8
        invariant
            1 <= y <= 64,
            rows.represents(rows.labels(), false),
            rows.boundaries_complete(),
            groups.horizontal.valid(),
            groups.vertical.valid(),
            groups.vertical@.len() == 0,
            chord_proof::axis_collected(rows.labels(), false, groups.horizontal@, y as int),
        decreases 64 - y,
    {
        proof {
            chord_proof::axis_line(rows, rows.labels(), false, y as int - 1);
            chord_proof::axis_line(rows, rows.labels(), false, y as int);
            chord_proof::boundary_bit(rows.boundaries, y);
        }
        if rows.boundaries & (1u64 << y) != 0 {
            collect_chords_for_boundary::<true>(
                rows.line(usize::from(y - 1)),
                rows.line(usize::from(y)),
                y,
                &mut groups.horizontal,
                Ghost(rows.labels()),
            )?;
        }
        proof {
            if rows.boundaries & (1u64 << y) == 0 {
                chord_proof::same_lines_empty(rows.labels(), false, y, rows.line_spec(y as int));
            }
        }
        y += 1;
    }
    let mut x = 1u8;
    while x < EDGE_U8
        invariant
            1 <= x <= 64,
            columns.represents(rows.labels(), true),
            columns.boundaries_complete(),
            groups.horizontal.valid(),
            groups.vertical.valid(),
            chord_proof::axis_collected(rows.labels(), false, groups.horizontal@, 64),
            chord_proof::axis_collected(rows.labels(), true, groups.vertical@, x as int),
        decreases 64 - x,
    {
        proof {
            chord_proof::axis_line(columns, rows.labels(), true, x as int - 1);
            chord_proof::axis_line(columns, rows.labels(), true, x as int);
            chord_proof::boundary_bit(columns.boundaries, x);
        }
        if columns.boundaries & (1u64 << x) != 0 {
            collect_chords_for_boundary::<false>(
                columns.line(usize::from(x - 1)),
                columns.line(usize::from(x)),
                x,
                &mut groups.vertical,
                Ghost(rows.labels()),
            )?;
        }
        proof {
            if columns.boundaries & (1u64 << x) == 0 {
                chord_proof::same_lines_empty(rows.labels(), true, x, columns.line_spec(x as int));
            }
        }
        x += 1;
    }
    proof {
        chord_proof::extraction_complete(rows.labels(), false, groups.horizontal@);
        chord_proof::extraction_complete(rows.labels(), true, groups.vertical@);
        chord_proof::graph_domain(rows.labels(), false, groups.horizontal@);
        chord_proof::graph_domain(rows.labels(), true, groups.vertical@);
    }
    Ok(())
}

/// 输入是已合并的最大同色区间。
/// 两段同色且相交时，起点不等意味着交集左侧恰有一个同色像素，即凹角；
/// 终点不等给出另一端的凹角。无需重新查询相邻像素。
fn collect_chords_for_boundary<const HORIZONTAL: bool>(
    first: &[Interval],
    second: &[Interval],
    coordinate: u8,
    output: &mut ChordBuffer<ValuedChord>,
    _labels: Ghost<Seq<u16>>,
) -> (result: Result<(), SparseQuadError>)
    requires
        old(output).valid(),
        1 <= coordinate <= 63,
        chord_proof::line_matches(_labels@, !HORIZONTAL, coordinate as int - 1, first@),
        chord_proof::line_matches(_labels@, !HORIZONTAL, coordinate as int, second@),
        chord_proof::all_good(_labels@, !HORIZONTAL, old(output)@),
        chord_proof::ids(old(output)@).no_duplicates(),
        chord_proof::ordered(old(output)@),
        forall|p: int|
            0 <= p < old(output)@.len() ==> #[trigger] old(output)@[p].line() < coordinate,
    ensures
        result.is_ok(),
        final(output).valid(),
        chord_proof::all_good(_labels@, !HORIZONTAL, final(output)@),
        chord_proof::ids(final(output)@).no_duplicates(),
        chord_proof::ordered(final(output)@),
        old(output)@.len() <= final(output)@.len(),
        final(output)@.take(old(output)@.len() as int) == old(output)@,
        forall|p: int|
            old(output)@.len() <= p < final(output)@.len() ==> #[trigger] final(output)@[p].line()
                == coordinate,
        forall|p: int|
            0 <= p < final(output)@.len() ==> #[trigger] final(output)@[p].line() <= coordinate,
        forall|id: int|
            chord_proof::ids(old(output)@).contains(id) ==> #[trigger] chord_proof::ids(
                final(output)@,
            ).contains(id),
        forall|id: int|
            crate::partition::good::good(_labels@, id) && crate::partition::good::vertical(id)
                == !HORIZONTAL && crate::partition::good::line(id) == coordinate
                ==> #[trigger] chord_proof::ids(final(output)@).contains(id),
{
    let (mut i, mut j) = (0, 0);
    proof {
        chord_proof::collector_started(_labels@, !HORIZONTAL, coordinate, first@, second@, output@);
    }
    while i < first.len() && j < second.len()
        invariant
            output.valid(),
            chord_proof::collector_progress(
                _labels@,
                !HORIZONTAL,
                coordinate,
                first@,
                second@,
                output@,
                i as int,
                j as int,
            ),
            old(output)@.len() <= output@.len(),
            output@.take(old(output)@.len() as int) == old(output)@,
            chord_proof::suffix_on_line(output@, old(output)@.len() as int, coordinate),
        decreases (first@.len() - i) + (second@.len() - j),
    {
        collect_chord_pair::<HORIZONTAL>(
            first,
            second,
            coordinate,
            &mut i,
            &mut j,
            output,
            Ghost(_labels@),
        )?;
    }
    proof {
        chord_proof::collector_complete(
            _labels@,
            !HORIZONTAL,
            coordinate,
            first@,
            second@,
            output@,
            i as int,
            j as int,
        );
        chord_proof::prefix_ids(old(output)@, output@);
    }
    Ok(())
}

/// 合并游标的一步；写入当前交集后，耗尽的两侧同时前进。
#[inline]
fn collect_chord_pair<const HORIZONTAL: bool>(
    first: &[Interval],
    second: &[Interval],
    coordinate: u8,
    i: &mut usize,
    j: &mut usize,
    output: &mut ChordBuffer<ValuedChord>,
    _labels: Ghost<Seq<u16>>,
) -> (result: Result<(), SparseQuadError>)
    requires
        old(output).valid(),
        chord_proof::collector_progress(
            _labels@,
            !HORIZONTAL,
            coordinate,
            first@,
            second@,
            old(output)@,
            *old(i) as int,
            *old(j) as int,
        ),
        *old(i) < first@.len(),
        *old(j) < second@.len(),
    ensures
        result.is_ok(),
        final(output).valid(),
        chord_proof::collector_progress(
            _labels@,
            !HORIZONTAL,
            coordinate,
            first@,
            second@,
            final(output)@,
            *final(i) as int,
            *final(j) as int,
        ),
        *final(i) as int == *old(i) as int + if first@[*old(i) as int].end <= second@[*old(
            j,
        ) as int].end {
            1int
        } else {
            0int
        },
        *final(j) as int == *old(j) as int + if second@[*old(j) as int].end <= first@[*old(
            i,
        ) as int].end {
            1int
        } else {
            0int
        },
        old(output)@.len() <= final(output)@.len(),
        final(output)@.take(old(output)@.len() as int) == old(output)@,
        forall|p: int|
            old(output)@.len() <= p < final(output)@.len() ==> #[trigger] final(output)@[p].line()
                == coordinate,
        forall|start: int|
            0 <= start <= old(output)@.len() && chord_proof::suffix_on_line(
                old(output)@,
                start,
                coordinate,
            ) ==> #[trigger] chord_proof::suffix_on_line(final(output)@, start, coordinate),
{
    proof {
        chord_proof::line_count(first@);
        chord_proof::line_count(second@);
    }
    let a = crate::optimal::copy(first, *i);
    let b = crate::optimal::copy(second, *j);
    let start = a.start.max(b.start);
    let end = a.end.min(b.end);
    if a.value == b.value && a.start != b.start && a.end != b.end && start < end {
        proof {
            chord_proof::candidate_ready(
                _labels@,
                !HORIZONTAL,
                coordinate,
                first@,
                second@,
                output@,
                *i as int,
                *j as int,
            );
        }
        reserve_one(output)?;
        let chord = ValuedChord::on_axis::<HORIZONTAL>(coordinate, start, end, a.value);
        proof {
            assert(chord == chord_proof::converted(!HORIZONTAL, coordinate, a, b));
        }
        output.push(chord);
    }
    if a.end == b.end {
        *i += 1;
        *j += 1;
    } else if a.end < b.end {
        *i += 1;
    } else {
        *j += 1;
    }
    proof {
        chord_proof::collector_step(
            _labels@,
            !HORIZONTAL,
            coordinate,
            first@,
            second@,
            old(output)@,
            output@,
            *old(i) as int,
            *old(j) as int,
            *i as int,
            *j as int,
        );
    }
    Ok(())
}

// Cut / 分区类型
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Cut<const VERTICAL: bool> {
    line: u8,
    start: u8,
    end: u8,
}

type HorizontalCut = Cut<false>;

type VerticalCut = Cut<true>;

// 扫描线分区
struct PartitionScratch {
    runs: FixedVec<Run, EDGE>,
    active: FixedVec<ActiveRect, EDGE>,
    next_active: FixedVec<ActiveRect, EDGE>,
}

impl PartitionScratch {
    const fn new() -> (result: Self)
        ensures
            result.runs.valid(),
            result.active.valid(),
            result.next_active.valid(),
            result.runs@.len() == 0,
            result.active@.len() == 0,
            result.next_active@.len() == 0,
    {
        Self {
            runs: FixedVec::new(Run { value: 0, x_start: 0, x_end: 0 }),
            active: FixedVec::new(ActiveRect::new(0, 0, 0, 0)),
            next_active: FixedVec::new(ActiveRect::new(0, 0, 0, 0)),
        }
    }
}

/// 验证目标：有效轴区间及非冲突选线产生满足 `Partition(L,R)` 的完成序列。
/// 每个扫描边界之前，已交付矩形与活跃矩形在已扫描单元上构成精确、不重叠覆盖；
/// 活跃矩形仅在标签、x 范围相同且没有水平切线穿过时延长；活跃项的 x 范围非空，
/// y 起点不晚于当前扫描行；交付矩形的宽高均为正。
/// 未标记的行边界不能有标签区间或竖直切线变化，跳行与逐行扫描等价。
/// 对最大独立集选线，还须证明最终数量达到几何下界，不能由覆盖不变量代替。
/// 每行 runs／活跃项至多 64，最终交付至多 4096 项；计数只包含 sink 成功调用。
fn partition_rows<F>(
    rows: &AxisIntervals,
    horizontal_cut_masks: &FixedVec<u64, EDGE>,
    vertical_cut_masks: &FixedVec<u128, EDGE>,
    cut_boundaries: u64,
    scratch: &mut PartitionScratch,
    sink: F,
    #[cfg(verus_only)]
    events: &mut Ghost<Seq<sink::proof::Event>>,
) -> (result: Result<usize, SparseQuadError>) where
    F: FnMut(Rectangle) -> Result<(), SparseQuadError>,

    requires
        scan::proof::ready(rows, horizontal_cut_masks@, vertical_cut_masks@, cut_boundaries),
        old(scratch).runs.valid(),
        old(scratch).active.valid(),
        old(scratch).next_active.valid(),
        old(events)@ == Seq::empty(),
    ensures
        final(scratch).runs.valid(),
        final(scratch).active.valid(),
        final(scratch).next_active.valid(),
        sink::proof::delivery(
            crate::partition::scan_model::canonical(
                rows.labels(),
                scan::proof::selection(rows.labels(), vertical_cut_masks@),
                scan::proof::block_fn(horizontal_cut_masks@),
            ),
            final(events)@,
            result,
        ),
{
    let mut scanner = scan::RectScan::new(
        rows,
        horizontal_cut_masks,
        vertical_cut_masks,
        cut_boundaries,
        scratch,
    )?;
    let result = sink::write(
        &mut scanner,
        sink,
        #[cfg(verus_only)]
        events,
    );
    proof {
        FixedVec::establish(&scratch.runs);
        FixedVec::establish(&scratch.active);
        FixedVec::establish(&scratch.next_active);
    }
    result
}

/// 验证目标：水平第 y 行的第 x 位恰表示选中水平线覆盖单元边 `[x,x+1]`；
/// 竖直第 y 行的第 x 位恰表示选中竖线覆盖 `[y,y+1]`。竖线端点事件的 XOR 前缀
/// 必须等于覆盖集合的 OR，此结论依赖同线 chord 不重叠；变化行必须进入返回的 boundaries。
fn build_cut_masks(
    horizontal_cuts: &[HorizontalCut],
    vertical_cuts: &[VerticalCut],
    horizontal_masks: &mut FixedVec<u64, EDGE>,
    vertical_masks: &mut FixedVec<u128, EDGE>,
) -> (result: Result<u64, SparseQuadError>)
    requires
        old(horizontal_masks).valid(),
        old(vertical_masks).valid(),
        mask_proof::input(horizontal_cuts@),
        mask_proof::vertical_input(vertical_cuts@),
    ensures
        result.is_ok(),
        final(horizontal_masks).valid(),
        final(vertical_masks).valid(),
        mask_proof::built(
            horizontal_cuts@,
            vertical_cuts@,
            final(horizontal_masks)@,
            final(vertical_masks)@,
            result->Ok_0,
        ),
{
    // 位图用 OR 合并，切线顺序无关；无需在收集后排序。
    horizontal_masks.clear();
    horizontal_masks.resize(EDGE, 0);
    vertical_masks.clear();
    vertical_masks.resize(EDGE, 0);

    let mut boundaries = 0u64;

    let mut index = 0;
    proof {
        mask_proof::vertical_started(vertical_cuts@);
    }
    while index < vertical_cuts.len()
        invariant
            vertical_masks.valid(),
            mask_proof::vertical_events(vertical_cuts@, index as int, vertical_masks@, boundaries),
        decreases vertical_cuts@.len() - index,
    {
        insert_vertical_cut(
            crate::optimal::copy(vertical_cuts, index),
            vertical_masks.as_mut_slice(),
            &mut boundaries,
            Ghost((vertical_cuts@, index as int)),
        )?;
        index += 1;
    }
    // 同向 chord 在相同 x 上连端点都互不重叠，因此每个 x 的覆盖数仅为 0/1。
    // 起止端点 XOR 后做前缀即可重建 OR 覆盖；end=64 在最终关闭时隐式处理。
    let mut active = 0u128;
    // 没有竖切线时，清零后的 64 行已是最终覆盖掩码。
    let mut row = if vertical_cuts.is_empty() {
        EDGE
    } else {
        0
    };
    proof {
        mask_proof::prefix_started(vertical_cuts@, vertical_masks@, boundaries);
    }
    while row < EDGE
        invariant
            vertical_masks.valid(),
            mask_proof::vertical_prefix(vertical_cuts@, vertical_masks@, row as int, active),
        decreases 64 - row,
    {
        prefix_vertical_row(row, vertical_masks.as_mut_slice(), &mut active, Ghost(vertical_cuts@));
        row += 1;
    }

    let mut index = 0;
    proof {
        mask_proof::horizontal_started(horizontal_cuts@, boundaries);
    }
    while index < horizontal_cuts.len()
        invariant
            horizontal_masks.valid(),
            mask_proof::horizontal_progress(
                horizontal_cuts@,
                index as int,
                horizontal_masks@,
                boundaries,
            ),
            mask_proof::vertical_marked(vertical_cuts@, vertical_cuts@.len() as int, boundaries),
        decreases horizontal_cuts@.len() - index,
    {
        let ghost previous = boundaries;
        insert_horizontal_cut(
            crate::optimal::copy(horizontal_cuts, index),
            horizontal_masks.as_mut_slice(),
            &mut boundaries,
            Ghost((horizontal_cuts@, index as int)),
        )?;
        index += 1;
        proof {
            mask_proof::vertical_marks_preserved(
                vertical_cuts@,
                vertical_cuts@.len() as int,
                previous,
                boundaries,
            );
        }
    }

    Ok(boundaries)
}

#[inline]
fn insert_vertical_cut(
    cut: VerticalCut,
    masks: &mut [u128],
    boundaries: &mut u64,
    _context: Ghost<(Seq<VerticalCut>, int)>,
) -> (result: Result<(), SparseQuadError>)
    requires
        mask_proof::vertical_events(_context@.0, _context@.1, old(masks)@, *old(boundaries)),
        _context@.1 < _context@.0.len(),
        cut == _context@.0[_context@.1],
    ensures
        result.is_ok(),
        mask_proof::vertical_events(
            _context@.0,
            _context@.1 + 1,
            final(masks)@,
            *final(boundaries),
        ),
{
    proof {
        assert(mask_proof::valid(cut));
    }
    if cut.start >= cut.end {
        return Ok(());
    }
    let bit = 1u128 << u32::from(cut.line);
    {
        let Some(mask) = masks.get_mut(usize::from(cut.start)) else {
            return Err(SparseQuadError::CapacityOverflow);
        };
        *mask ^= bit;
    }
    *boundaries |= 1u64 << cut.start;
    if cut.end < EDGE_U8 {
        *crate::optimal::get_mut(masks, usize::from(cut.end)) ^= bit;
        *boundaries |= 1u64 << cut.end;
    }
    proof {
        mask_proof::vertical_inserted(
            _context@.0,
            _context@.1,
            old(masks)@,
            masks@,
            *old(boundaries),
            *boundaries,
        );
    }
    Ok(())
}

#[inline]
fn prefix_vertical_row(
    row: usize,
    masks: &mut [u128],
    active: &mut u128,
    _cuts: Ghost<Seq<VerticalCut>>,
)
    requires
        mask_proof::vertical_prefix(_cuts@, old(masks)@, row as int, *old(active)),
        row < 64,
    ensures
        mask_proof::vertical_prefix(_cuts@, final(masks)@, row as int + 1, *final(active)),
{
    *active ^= crate::optimal::copy(masks, row);
    *crate::optimal::get_mut(masks, row) = *active;
    proof {
        mask_proof::prefix_step(_cuts@, old(masks)@, masks@, row as int, *old(active), *active);
    }
}

#[inline]
fn insert_horizontal_cut(
    cut: HorizontalCut,
    masks: &mut [u64],
    boundaries: &mut u64,
    _context: Ghost<(Seq<HorizontalCut>, int)>,
) -> (result: Result<(), SparseQuadError>)
    requires
        mask_proof::horizontal_progress(_context@.0, _context@.1, old(masks)@, *old(boundaries)),
        _context@.1 < _context@.0.len(),
        cut == _context@.0[_context@.1],
    ensures
        result.is_ok(),
        mask_proof::horizontal_progress(
            _context@.0,
            _context@.1 + 1,
            final(masks)@,
            *final(boundaries),
        ),
        forall|p: u8|
            scan_proof::bit64(*old(boundaries), p) ==> #[trigger] scan_proof::bit64(
                *final(boundaries),
                p,
            ),
{
    proof {
        assert(mask_proof::valid(cut));
    }
    let range = cell_range_mask(cut.start, cut.end);
    {
        let Some(mask) = masks.get_mut(usize::from(cut.line)) else {
            return Err(SparseQuadError::CapacityOverflow);
        };
        *mask |= range;
    }
    *boundaries |= 1u64 << cut.line;
    proof {
        mask_proof::horizontal_step(
            _context@.0,
            _context@.1,
            old(masks)@,
            masks@,
            *old(boundaries),
            *boundaries,
            range,
        );
    }
    Ok(())
}

fn build_runs_for_row(
    intervals: &[Interval],
    vertical_cut_mask: u128,
    runs: &mut FixedVec<Run, EDGE>,
) -> (result: Result<(), SparseQuadError>)
    requires
        old(runs).valid(),
        proof::line_valid(intervals@),
    ensures
        result.is_ok(),
        final(runs).valid(),
        scan_proof::progress(intervals@, vertical_cut_mask, final(runs)@, 64),
{
    if vertical_cut_mask == 0 {
        runs.clear();
        proof {
            scan_proof::line_count_bound(intervals@, intervals@.len());
            scan_proof::started(intervals@, 0);
        }
        reserve_exact(runs, intervals.len())?;
        let mut index = 0;
        while index < intervals.len()
            invariant
                index <= intervals@.len(),
                proof::line_valid(intervals@),
                runs.valid(),
                scan_proof::progress(
                    intervals@,
                    0,
                    runs@,
                    if index == 0 {
                        0
                    } else {
                        intervals@[index as int - 1].end as int
                    },
                ),
            decreases intervals@.len() - index,
        {
            let item = crate::optimal::copy(intervals, index);
            proof {
                assert(proof::interval_valid(item));
                scan_proof::advance_gap(intervals@, 0, runs@, index as int);
            }
            let ghost before = runs@;
            runs.push(Run { value: item.value, x_start: item.start, x_end: item.end });
            index += 1;
            proof {
                scan_proof::append_unsplit(intervals@, before, ((index - 1) as int));
            }
        }
        proof {
            scan_proof::finished(intervals@, 0, runs@);
        }
        return Ok(());
    }
    runs.clear();
    let mut index = 0;
    proof {
        scan_proof::started(intervals@, vertical_cut_mask);
    }
    while index < intervals.len()
        invariant
            index <= intervals@.len(),
            proof::line_valid(intervals@),
            runs.valid(),
            scan_proof::progress(
                intervals@,
                vertical_cut_mask,
                runs@,
                if index == 0 {
                    0
                } else {
                    intervals@[index as int - 1].end as int
                },
            ),
        decreases intervals@.len() - index,
    {
        let interval = crate::optimal::copy(intervals, index);
        proof {
            assert(proof::interval_valid(intervals@[index as int]));
            scan_proof::advance_gap(intervals@, vertical_cut_mask, runs@, index as int);
        }
        let mut start = interval.start;
        let coordinates = coord_between_mask(
            interval.start.saturating_add(1),
            interval.end.saturating_sub(1),
        );
        // 内部分割点仅在 1..63，收窄后再枚举。
        let mut split_mask = (vertical_cut_mask & coordinates) as u64;
        proof {
            scan_proof::mask_started(
                vertical_cut_mask,
                coordinates,
                start,
                interval.end,
                split_mask,
            );
            scan_proof::split_capacity(
                vertical_cut_mask,
                split_mask,
                start as int,
                interval.end as int,
            );
        }
        reserve_exact(runs, split_mask.count_ones() as usize + 1)?;
        while split_mask != 0
            invariant
                index < intervals@.len(),
                proof::line_valid(intervals@),
                interval == intervals@[index as int],
                runs.valid(),
                interval.start <= start < interval.end <= 64,
                start == interval.start || scan_proof::bit128(vertical_cut_mask, start as u32),
                scan_proof::progress(intervals@, vertical_cut_mask, runs@, start as int),
                scan_proof::remaining(
                    vertical_cut_mask,
                    split_mask,
                    start as int,
                    interval.end as int,
                ),
            decreases split_mask,
        {
            proof {
                scan_proof::next_split(
                    vertical_cut_mask,
                    split_mask,
                    start as int,
                    interval.end as int,
                );
            }
            let split = u8::try_from(split_mask.trailing_zeros()).map_err(
                |_| SparseQuadError::CapacityOverflow,
            )?;
            proof {
                scan_proof::piece(intervals@, vertical_cut_mask, index as int, start, split);
            }
            let ghost before = runs@;
            push_run(runs, interval.value, start, split)?;
            proof {
                scan_proof::append_piece(
                    intervals@,
                    vertical_cut_mask,
                    before,
                    index as int,
                    start,
                    split,
                );
            }
            start = split;
            split_mask &= split_mask - 1;
        }
        proof {
            scan_proof::no_split(vertical_cut_mask, start as int, interval.end as int);
            scan_proof::piece(intervals@, vertical_cut_mask, index as int, start, interval.end);
        }
        let ghost before = runs@;
        push_run(runs, interval.value, start, interval.end)?;
        index += 1;
        proof {
            scan_proof::append_piece(
                intervals@,
                vertical_cut_mask,
                before,
                ((index - 1) as int),
                start,
                interval.end,
            );
        }
    }
    proof {
        scan_proof::finished(intervals@, vertical_cut_mask, runs@);
    }
    Ok(())
}

fn push_run(runs: &mut FixedVec<Run, EDGE>, value: u16, start: u8, end: u8) -> (result: Result<
    (),
    SparseQuadError,
>)
    requires
        old(runs).valid(),
        start < end ==> old(runs)@.len() < 64,
    ensures
        result.is_ok(),
        final(runs).valid(),
        final(runs)@ == if start < end {
            old(runs)@.push(Run { value, x_start: start, x_end: end })
        } else {
            old(runs)@
        },
{
    if start >= end {
        return Ok(());
    }
    reserve_one(runs)?;
    runs.push(Run { value, x_start: start, x_end: end });
    Ok(())
}

fn horizontal_cut_overlaps(mask: u64, start: u8, end: u8) -> (result: bool)
    requires
        start <= 64,
        end <= 64,
    ensures
        result == scan_proof::overlaps(mask, start, end),
{
    let range = cell_range_mask(start, end);
    proof {
        scan_proof::overlap_mask(mask, start, end, range);
    }
    mask & range != 0
}

// 工具函数
const fn reserve_exact<T: Copy, const N: usize>(
    items: &FixedVec<T, N>,
    additional: usize,
) -> (result: Result<(), SparseQuadError>)
    requires
        items.valid(),
    ensures
        result.is_ok() <==> items@.len() + additional <= N,
{
    if additional <= items.capacity() - items.len() {
        return Ok(());
    }
    Err(SparseQuadError::CapacityOverflow)
}

const fn reserve_one<T: Copy, const N: usize>(items: &FixedVec<T, N>) -> (result: Result<
    (),
    SparseQuadError,
>)
    requires
        items.valid(),
    ensures
        result.is_ok() <==> items@.len() < N,
{
    if items.len() < items.capacity() {
        return Ok(());
    }
    Err(SparseQuadError::CapacityOverflow)
}

// 测试
} // verus!
#[cfg(verus_only)]
mod chord_proof {
    //! 实际最大轴区间、相邻区间交集与像素 good chord 的桥。

    use super::proof::{interval_valid, line_valid, line_value, value_at};
    use super::{AxisIntervals, EffectiveChord, Interval, Orientation, ValuedChord};
    use crate::partition::{corners, good};
    use vstd::prelude::*;

    verus! {

pub(super) open spec fn native_good(labels: Seq<u16>, vertical: bool, chord: ValuedChord) -> bool {
    chord.well_formed(vertical) && good::chord(
        labels,
        vertical,
        chord.line(),
        chord.start(),
        chord.end(),
        chord.value,
    )
}

pub(super) open spec fn ids(chords: Seq<ValuedChord>) -> Seq<int> {
    chords.map_values(|chord: ValuedChord| chord.id())
}

pub(super) open spec fn all_good(
    labels: Seq<u16>,
    vertical: bool,
    chords: Seq<ValuedChord>,
) -> bool {
    forall|i: int| 0 <= i < chords.len() ==> #[trigger] native_good(labels, vertical, chords[i])
}

pub(super) open spec fn ordered(chords: Seq<ValuedChord>) -> bool {
    forall|i: int, j: int|
        0 <= i < j < chords.len() ==> (#[trigger] chords[i]).id() < (#[trigger] chords[j]).id()
}

proof fn same_ordered_prefix(first: Seq<ValuedChord>, second: Seq<ValuedChord>, count: int)
    requires
        ordered(first),
        ordered(second),
        ids(first).to_set() == ids(second).to_set(),
        0 <= count <= first.len(),
        count <= second.len(),
    ensures
        forall|i: int| 0 <= i < count ==> (#[trigger] first[i]).id() == (#[trigger] second[i]).id(),
    decreases count,
{
    broadcast use vstd::seq_lib::group_seq_properties;

    if count > 0 {
        same_ordered_prefix(first, second, count - 1);
        let i = count - 1;
        assert(ids(first)[i] == first[i].id());
        assert(ids(second)[i] == second[i].id());
        assert(ids(first).contains(first[i].id()));
        assert(ids(second).contains(second[i].id()));
        assert(ids(first).to_set().contains(first[i].id()));
        assert(ids(second).to_set().contains(second[i].id()));
        assert(ids(second).contains(first[i].id()));
        assert(ids(first).contains(second[i].id()));
        let a = choose|a: int| 0 <= a < first.len() && ids(first)[a] == second[i].id();
        let b = choose|b: int| 0 <= b < second.len() && ids(second)[b] == first[i].id();
        if a < i {
            assert(first[a].id() == second[a].id());
        }
        if b < i {
            assert(first[b].id() == second[b].id());
        }
        assert(a >= i && b >= i);
        assert(first[i].id() == second[i].id());
    }
}

/// 完整 good 集加实际枚举顺序确定整个 chord 序列，不受区间底层存储历史影响。
pub(super) proof fn extraction_unique(
    labels: Seq<u16>,
    vertical: bool,
    first: Seq<ValuedChord>,
    second: Seq<ValuedChord>,
)
    requires
        axis_collected(labels, vertical, first, 64),
        axis_collected(labels, vertical, second, 64),
    ensures
        first == second,
{
    broadcast use vstd::seq_lib::group_seq_properties;

    extraction_complete(labels, vertical, first);
    extraction_complete(labels, vertical, second);
    ids(first).unique_seq_to_set();
    ids(second).unique_seq_to_set();
    assert(first.len() == second.len());
    same_ordered_prefix(first, second, first.len() as int);
    assert forall|i: int| 0 <= i < first.len() implies #[trigger] first[i] == second[i] by {
        assert(native_good(labels, vertical, first[i]));
        assert(native_good(labels, vertical, second[i]));
        native_id(labels, vertical, first[i]);
        native_id(labels, vertical, second[i]);
        assert(first[i].well_formed(vertical) && second[i].well_formed(vertical));
        assert(first[i].line() == second[i].line() && first[i].start() == second[i].start()
            && first[i].end() == second[i].end() && first[i].value == second[i].value);
        if vertical {
            assert(first[i].chord.orientation is Vertical
                && second[i].chord.orientation is Vertical);
            assert(first[i].chord.x2 == second[i].chord.x2);
        } else {
            assert(first[i].chord.orientation is Horizontal
                && second[i].chord.orientation is Horizontal);
            assert(first[i].chord.y2 == second[i].chord.y2);
        }
        assert(first[i].chord == second[i].chord);
    }
    assert(first =~= second);
}

pub(super) proof fn interval_start_bound(items: Seq<Interval>, i: int)
    requires
        line_valid(items),
        0 <= i < items.len(),
    ensures
        i <= items[i].start,
    decreases i,
{
    if i > 0 {
        interval_start_bound(items, i - 1);
        assert(interval_valid(items[i - 1]));
        assert(items[i - 1].end <= items[i].start);
    }
}

pub(super) proof fn line_count(items: Seq<Interval>)
    requires
        line_valid(items),
    ensures
        items.len() <= 64,
{
    if items.len() > 0 {
        interval_start_bound(items, items.len() - 1);
        assert(interval_valid(items.last()));
    }
}

pub(super) open spec fn suffix_on_line(
    items: Seq<ValuedChord>,
    start: int,
    coordinate: u8,
) -> bool {
    forall|p: int| start <= p < items.len() ==> #[trigger] items[p].line() == coordinate
}

pub(super) proof fn suffix_preserved(
    before: Seq<ValuedChord>,
    after: Seq<ValuedChord>,
    coordinate: u8,
)
    requires
        before.len() <= after.len(),
        after.take(before.len() as int) == before,
        suffix_on_line(after, before.len() as int, coordinate),
    ensures
        forall|start: int|
            0 <= start <= before.len() && suffix_on_line(before, start, coordinate)
                ==> #[trigger] suffix_on_line(after, start, coordinate),
{
    assert forall|start: int|
        0 <= start <= before.len() && suffix_on_line(
            before,
            start,
            coordinate,
        ) implies #[trigger] suffix_on_line(after, start, coordinate) by {
        assert forall|p: int| start <= p < after.len() implies #[trigger] after[p].line()
            == coordinate by {
            if p < before.len() {
                assert(after[p] == before[p]);
            }
        }
    }
}

pub(super) proof fn prefix_ids(before: Seq<ValuedChord>, after: Seq<ValuedChord>)
    requires
        before.len() <= after.len(),
        after.take(before.len() as int) == before,
    ensures
        forall|id: int| ids(before).contains(id) ==> #[trigger] ids(after).contains(id),
{
    broadcast use vstd::seq_lib::group_seq_properties;

    assert forall|id: int| ids(before).contains(id) implies #[trigger] ids(after).contains(id) by {
        let i = choose|i: int| 0 <= i < before.len() && ids(before)[i] == id;
        assert(after[i] == before[i]);
        assert(ids(after)[i] == id);
    }
}

pub(super) proof fn native_id(labels: Seq<u16>, vertical: bool, chord: ValuedChord)
    requires
        native_good(labels, vertical, chord),
    ensures
        good::good(labels, chord.id()),
        good::vertical(chord.id()) == vertical,
        good::line(chord.id()) == chord.line(),
        good::start(chord.id()) == chord.start(),
        good::end(chord.id()) == chord.end(),
        good::value(labels, chord.id()) == chord.value,
{
    good::encoded_chord(labels, vertical, chord.line(), chord.start(), chord.end(), chord.value);
}

pub(super) proof fn append_capacity(
    labels: Seq<u16>,
    vertical: bool,
    before: Seq<ValuedChord>,
    chord: ValuedChord,
)
    requires
        all_good(labels, vertical, before),
        ids(before).no_duplicates(),
        native_good(labels, vertical, chord),
        !ids(before).contains(chord.id()),
    ensures
        before.len() < 1953,
        all_good(labels, vertical, before.push(chord)),
        ids(before.push(chord)).no_duplicates(),
        ids(before.push(chord)) == ids(before).push(chord.id()),
{
    broadcast use vstd::seq_lib::group_seq_properties;
    broadcast use vstd::set_lib::group_set_properties;

    let after = before.push(chord);
    assert(ids(after) =~= ids(before).push(chord.id()));
    assert forall|i: int| 0 <= i < after.len() implies #[trigger] native_good(
        labels,
        vertical,
        after[i],
    ) by {
        if i < before.len() {
            assert(after[i] == before[i]);
        }
    }
    assert forall|i: int, j: int| 0 <= i < j < ids(after).len() implies #[trigger] ids(after)[i]
        != #[trigger] ids(after)[j] by {
        if j < before.len() {
            assert(ids(after)[j] == ids(before)[j]);
        } else {
            assert(!ids(before).contains(chord.id()));
        }
    }
    assert(ids(after).no_duplicates());
    let produced = ids(after).to_set();
    ids(after).unique_seq_to_set();
    vstd::set_lib::lemma_int_range(0, 524288);
    assert(produced.subset_of(good::chords(labels, vertical))) by {
        assert forall|id: int| #[trigger] produced.contains(id) implies good::chords(
            labels,
            vertical,
        ).contains(id) by {
            let i = choose|i: int| 0 <= i < after.len() && ids(after)[i] == id;
            native_id(labels, vertical, after[i]);
        }
    }
    good::chord_capacity(labels, vertical);
    vstd::set_lib::lemma_len_subset(produced, good::chords(labels, vertical));
}

pub(super) open spec fn cell(labels: Seq<u16>, columns: bool, line: int, p: int) -> u16 {
    if columns {
        corners::at(labels, line, p)
    } else {
        corners::at(labels, p, line)
    }
}

pub(super) open spec fn line_matches(
    labels: Seq<u16>,
    columns: bool,
    line: int,
    items: Seq<Interval>,
) -> bool {
    labels.len() == 4096 && 0 <= line < 64 && line_valid(items) && forall|p: int|
        0 <= p < 64 ==> #[trigger] line_value(items, p) == cell(labels, columns, line, p)
}

pub(super) proof fn axis_line(axis: &AxisIntervals, labels: Seq<u16>, columns: bool, line: int)
    requires
        axis.represents(labels, columns),
        0 <= line < 64,
    ensures
        line_matches(labels, columns, line, axis.line_spec(line)),
{
    assert forall|p: int| 0 <= p < 64 implies #[trigger] line_value(axis.line_spec(line), p)
        == cell(labels, columns, line, p) by {
        if columns {
            corners::cell_coordinates(line, p);
        } else {
            corners::cell_coordinates(p, line);
        }
    }
}

pub(super) proof fn adjacent_distinct(items: Seq<Interval>, i: int, p: int)
    requires
        line_valid(items),
        0 <= i < items.len(),
        p == items[i].start - 1 || p == items[i].end,
    ensures
        line_value(items, p) != items[i].value,
{
    assert(interval_valid(items[i]));
    if exists|j: int| 0 <= j < items.len() && #[trigger] items[j].start <= p < items[j].end {
        let j = choose|j: int|
            0 <= j < items.len() && #[trigger] items[j].start <= p < items[j].end;
        value_at(items, p, j);
        assert(interval_valid(items[j]));
        if p == items[i].end {
            if j <= i {
                if j < i {
                    assert(items[j].end <= items[i].start);
                }
            }
            assert(i < j);
            assert(items[i].end <= items[j].start);
        } else {
            if i <= j {
                if i < j {
                    assert(items[i].end <= items[j].start);
                }
            }
            assert(j < i);
            assert(items[j].end <= items[i].start);
        }
    }
}

pub(super) open spec fn maximal(
    labels: Seq<u16>,
    columns: bool,
    line: int,
    interval: Interval,
) -> bool {
    interval_valid(interval) && cell(labels, columns, line, interval.start - 1) != interval.value
        && cell(labels, columns, line, interval.end as int) != interval.value && forall|p: int|
        interval.start <= p < interval.end ==> #[trigger] cell(labels, columns, line, p)
            == interval.value
}

pub(super) proof fn interval_maximal(
    labels: Seq<u16>,
    columns: bool,
    line: int,
    items: Seq<Interval>,
    i: int,
)
    requires
        line_matches(labels, columns, line, items),
        0 <= i < items.len(),
    ensures
        maximal(labels, columns, line, items[i]),
{
    let interval = items[i];
    assert(interval_valid(interval));
    adjacent_distinct(items, i, interval.start - 1);
    adjacent_distinct(items, i, interval.end as int);
    assert forall|p: int| interval.start <= p < interval.end implies #[trigger] cell(
        labels,
        columns,
        line,
        p,
    ) == interval.value by {
        value_at(items, p, i);
    }
}

pub(super) open spec fn eligible(a: Interval, b: Interval) -> bool {
    a.value == b.value && a.start != b.start && a.end != b.end && vstd::math::max(
        a.start as int,
        b.start as int,
    ) < vstd::math::min(a.end as int, b.end as int)
}

pub(super) proof fn pair_good(
    labels: Seq<u16>,
    columns: bool,
    coordinate: int,
    first: Seq<Interval>,
    second: Seq<Interval>,
    i: int,
    j: int,
)
    requires
        1 <= coordinate <= 63,
        line_matches(labels, columns, coordinate - 1, first),
        line_matches(labels, columns, coordinate, second),
        0 <= i < first.len(),
        0 <= j < second.len(),
        eligible(first[i], second[j]),
    ensures
        good::chord(
            labels,
            columns,
            coordinate,
            vstd::math::max(first[i].start as int, second[j].start as int),
            vstd::math::min(first[i].end as int, second[j].end as int),
            first[i].value,
        ),
{
    interval_maximal(labels, columns, coordinate - 1, first, i);
    interval_maximal(labels, columns, coordinate, second, j);
    let a = first[i];
    let b = second[j];
    let start = vstd::math::max(a.start as int, b.start as int);
    let end = vstd::math::min(a.end as int, b.end as int);
    let value = a.value;
    assert(1 <= start < end <= 63);
    if a.start < b.start {
        assert(cell(labels, columns, coordinate - 1, start - 1) == value);
        assert(cell(labels, columns, coordinate, start - 1) != value);
    } else {
        assert(cell(labels, columns, coordinate - 1, start - 1) != value);
        assert(cell(labels, columns, coordinate, start - 1) == value);
    }
    assert(cell(labels, columns, coordinate - 1, start) == value);
    assert(cell(labels, columns, coordinate, start) == value);
    if a.end < b.end {
        assert(cell(labels, columns, coordinate - 1, end) != value);
        assert(cell(labels, columns, coordinate, end) == value);
    } else {
        assert(cell(labels, columns, coordinate - 1, end) == value);
        assert(cell(labels, columns, coordinate, end) != value);
    }
    assert(cell(labels, columns, coordinate - 1, end - 1) == value);
    assert(cell(labels, columns, coordinate, end - 1) == value);
    if columns {
    } else {
    }
    assert(good::reflex(labels, columns, coordinate, start, value));
    assert(good::reflex(labels, columns, coordinate, end, value));
    assert forall|p: int| start <= p < end implies #[trigger] good::unit_inside(
        labels,
        columns,
        coordinate,
        p,
        value,
    ) by {
        assert(cell(labels, columns, coordinate - 1, p) == value);
        assert(cell(labels, columns, coordinate, p) == value);
    }
}

pub(super) proof fn find_interval(
    labels: Seq<u16>,
    columns: bool,
    line: int,
    items: Seq<Interval>,
    p: int,
    value: u16,
)
    requires
        line_matches(labels, columns, line, items),
        0 <= p < 64,
        cell(labels, columns, line, p) == value,
        value != 0,
    ensures
        exists|i: int|
            0 <= i < items.len() && #[trigger] items[i].value == value && items[i].start <= p
                < items[i].end,
{
    assert(line_value(items, p) == value);
    assert(exists|i: int| 0 <= i < items.len() && #[trigger] items[i].start <= p < items[i].end);
    let i = choose|i: int| 0 <= i < items.len() && #[trigger] items[i].start <= p < items[i].end;
    value_at(items, p, i);
}

pub(super) proof fn contained_prefix(
    labels: Seq<u16>,
    columns: bool,
    line: int,
    items: Seq<Interval>,
    i: int,
    start: int,
    end: int,
    value: u16,
)
    requires
        line_matches(labels, columns, line, items),
        0 <= i < items.len(),
        0 <= start < end <= 64,
        items[i].start <= start < items[i].end,
        items[i].value == value,
        forall|p: int| start <= p < end ==> #[trigger] cell(labels, columns, line, p) == value,
    ensures
        end <= items[i].end,
{
    interval_maximal(labels, columns, line, items, i);
    if items[i].end < end {
        assert(cell(labels, columns, line, items[i].end as int) == value);
    }
}

/// 任意像素 good chord 在两条真实最大轴区间中有且仅有对应的正交集对。
pub(super) proof fn find_pair(
    labels: Seq<u16>,
    columns: bool,
    coordinate: int,
    first: Seq<Interval>,
    second: Seq<Interval>,
    start: int,
    end: int,
    value: u16,
)
    requires
        good::chord(labels, columns, coordinate, start, end, value),
        line_matches(labels, columns, coordinate - 1, first),
        line_matches(labels, columns, coordinate, second),
    ensures
        exists|i: int, j: int|
            0 <= i < first.len() && 0 <= j < second.len() && #[trigger] eligible(
                first[i],
                second[j],
            ) && first[i].value == value && vstd::math::max(
                first[i].start as int,
                second[j].start as int,
            ) == start && vstd::math::min(first[i].end as int, second[j].end as int) == end,
{
    assert(good::unit_inside(labels, columns, coordinate, start, value));
    assert forall|p: int| start <= p < end implies #[trigger] cell(
        labels,
        columns,
        coordinate - 1,
        p,
    ) == value by {
        assert(good::unit_inside(labels, columns, coordinate, p, value));
    }
    assert forall|p: int| start <= p < end implies #[trigger] cell(labels, columns, coordinate, p)
        == value by {
        assert(good::unit_inside(labels, columns, coordinate, p, value));
    }
    find_interval(labels, columns, coordinate - 1, first, start, value);
    find_interval(labels, columns, coordinate, second, start, value);
    let i = choose|i: int|
        0 <= i < first.len() && #[trigger] first[i].value == value && first[i].start <= start
            < first[i].end;
    let j = choose|j: int|
        0 <= j < second.len() && #[trigger] second[j].value == value && second[j].start <= start
            < second[j].end;
    contained_prefix(labels, columns, coordinate - 1, first, i, start, end, value);
    contained_prefix(labels, columns, coordinate, second, j, start, end, value);
    interval_maximal(labels, columns, coordinate - 1, first, i);
    interval_maximal(labels, columns, coordinate, second, j);
    let a = first[i];
    let b = second[j];
    good::endpoint_blocks(labels, columns, coordinate, start, end, value);
    if a.start < start && b.start < start {
        assert(cell(labels, columns, coordinate - 1, start - 1) == value);
        assert(cell(labels, columns, coordinate, start - 1) == value);
    }
    if end < a.end && end < b.end {
        assert(cell(labels, columns, coordinate - 1, end) == value);
        assert(cell(labels, columns, coordinate, end) == value);
    }
    assert(vstd::math::max(a.start as int, b.start as int) == start);
    assert(vstd::math::min(a.end as int, b.end as int) == end);
    if a.start == b.start {
        assert(cell(labels, columns, coordinate - 1, start - 1) != value);
        assert(cell(labels, columns, coordinate, start - 1) != value);
        assert(good::quadrants(
            labels,
            if columns {
                coordinate
            } else {
                start
            },
            if columns {
                start
            } else {
                coordinate
            },
            value,
        ) == 2);
    }
    if a.end == b.end {
        assert(cell(labels, columns, coordinate - 1, end) != value);
        assert(cell(labels, columns, coordinate, end) != value);
        assert(good::unit_inside(labels, columns, coordinate, end - 1, value));
        assert(good::quadrants(
            labels,
            if columns {
                coordinate
            } else {
                end
            },
            if columns {
                end
            } else {
                coordinate
            },
            value,
        ) == 2);
    }
    assert(eligible(a, b));
}

pub(super) open spec fn converted(
    vertical: bool,
    coordinate: u8,
    a: Interval,
    b: Interval,
) -> ValuedChord {
    let start = vstd::math::max(a.start as int, b.start as int) as u8;
    let end = vstd::math::min(a.end as int, b.end as int) as u8;
    ValuedChord {
        value: a.value,
        chord: if vertical {
            EffectiveChord {
                orientation: Orientation::Vertical,
                x1: coordinate,
                y1: start,
                x2: coordinate,
                y2: end,
            }
        } else {
            EffectiveChord {
                orientation: Orientation::Horizontal,
                x1: start,
                y1: coordinate,
                x2: end,
                y2: coordinate,
            }
        },
    }
}

pub(super) proof fn pair_native(
    labels: Seq<u16>,
    vertical: bool,
    coordinate: u8,
    first: Seq<Interval>,
    second: Seq<Interval>,
    i: int,
    j: int,
)
    requires
        1 <= coordinate <= 63,
        line_matches(labels, vertical, coordinate - 1, first),
        line_matches(labels, vertical, coordinate as int, second),
        0 <= i < first.len(),
        0 <= j < second.len(),
        eligible(first[i], second[j]),
    ensures
        native_good(labels, vertical, converted(vertical, coordinate, first[i], second[j])),
{
    pair_good(labels, vertical, coordinate as int, first, second, i, j);
}

pub(super) proof fn pair_unique(
    labels: Seq<u16>,
    vertical: bool,
    coordinate: u8,
    first: Seq<Interval>,
    second: Seq<Interval>,
    i: int,
    j: int,
    a: int,
    b: int,
)
    requires
        1 <= coordinate <= 63,
        line_matches(labels, vertical, coordinate - 1, first),
        line_matches(labels, vertical, coordinate as int, second),
        0 <= i < first.len(),
        0 <= j < second.len(),
        eligible(first[i], second[j]),
        0 <= a < first.len(),
        0 <= b < second.len(),
        eligible(first[a], second[b]),
        converted(vertical, coordinate, first[i], second[j]).id() == converted(
            vertical,
            coordinate,
            first[a],
            second[b],
        ).id(),
    ensures
        i == a,
        j == b,
{
    let left = converted(vertical, coordinate, first[i], second[j]);
    let right = converted(vertical, coordinate, first[a], second[b]);
    pair_native(labels, vertical, coordinate, first, second, i, j);
    pair_native(labels, vertical, coordinate, first, second, a, b);
    native_id(labels, vertical, left);
    native_id(labels, vertical, right);
    assert(left.start() == right.start());
    super::proof::unique_interval(first, left.start(), i, a);
    super::proof::unique_interval(second, left.start(), j, b);
}

pub(super) open spec fn processed(
    vertical: bool,
    coordinate: u8,
    first: Seq<Interval>,
    second: Seq<Interval>,
    i: int,
    j: int,
    id: int,
) -> bool {
    exists|a: int, b: int|
        0 <= a < first.len() && 0 <= b < second.len() && (a < i || b < j) && #[trigger] eligible(
            first[a],
            second[b],
        ) && converted(vertical, coordinate, first[a], second[b]).id() == id
}

pub(super) proof fn pair_advance(
    vertical: bool,
    coordinate: u8,
    first: Seq<Interval>,
    second: Seq<Interval>,
    i: int,
    j: int,
    next_i: int,
    next_j: int,
    id: int,
)
    requires
        line_valid(first),
        line_valid(second),
        0 <= i < first.len(),
        0 <= j < second.len(),
        next_i == i + if first[i].end <= second[j].end {
            1int
        } else {
            0int
        },
        next_j == j + if second[j].end <= first[i].end {
            1int
        } else {
            0int
        },
    ensures
        processed(vertical, coordinate, first, second, next_i, next_j, id) <==> processed(
            vertical,
            coordinate,
            first,
            second,
            i,
            j,
            id,
        ) || (eligible(first[i], second[j]) && converted(
            vertical,
            coordinate,
            first[i],
            second[j],
        ).id() == id),
{
    if processed(vertical, coordinate, first, second, next_i, next_j, id) {
        let (a, b) = choose|a: int, b: int|
            0 <= a < first.len() && 0 <= b < second.len() && (a < next_i || b < next_j)
                && #[trigger] eligible(first[a], second[b]) && converted(
                vertical,
                coordinate,
                first[a],
                second[b],
            ).id() == id;
        if a < i || b < j {
            assert(processed(vertical, coordinate, first, second, i, j, id));
        } else {
            if a == i && j < b {
                assert(first[i].end <= second[j].end <= second[b].start);
            }
            if b == j && i < a {
                assert(second[j].end <= first[i].end <= first[a].start);
            }
            assert(a == i && b == j);
        }
    }
    if processed(vertical, coordinate, first, second, i, j, id) {
        let (a, b) = choose|a: int, b: int|
            0 <= a < first.len() && 0 <= b < second.len() && (a < i || b < j)
                && #[trigger] eligible(first[a], second[b]) && converted(
                vertical,
                coordinate,
                first[a],
                second[b],
            ).id() == id;
        assert(a < next_i || b < next_j);
        assert(processed(vertical, coordinate, first, second, next_i, next_j, id));
    }
    if eligible(first[i], second[j]) && converted(vertical, coordinate, first[i], second[j]).id()
        == id {
        assert(i < next_i || j < next_j);
        assert(processed(vertical, coordinate, first, second, next_i, next_j, id));
    }
}

pub(super) open spec fn collector_progress(
    labels: Seq<u16>,
    vertical: bool,
    coordinate: u8,
    first: Seq<Interval>,
    second: Seq<Interval>,
    output: Seq<ValuedChord>,
    i: int,
    j: int,
) -> bool {
    1 <= coordinate <= 63 && line_matches(labels, vertical, coordinate - 1, first) && line_matches(
        labels,
        vertical,
        coordinate as int,
        second,
    ) && 0 <= i <= first.len() && 0 <= j <= second.len() && all_good(labels, vertical, output)
        && ids(output).no_duplicates() && ordered(output) && (forall|p: int|
        0 <= p < output.len() ==> #[trigger] output[p].line() <= coordinate) && (forall|id: int|
        good::line(id) == coordinate ==> (#[trigger] ids(output).contains(id) <==> processed(
            vertical,
            coordinate,
            first,
            second,
            i,
            j,
            id,
        )))
}

pub(super) proof fn collector_started(
    labels: Seq<u16>,
    vertical: bool,
    coordinate: u8,
    first: Seq<Interval>,
    second: Seq<Interval>,
    output: Seq<ValuedChord>,
)
    requires
        1 <= coordinate <= 63,
        line_matches(labels, vertical, coordinate - 1, first),
        line_matches(labels, vertical, coordinate as int, second),
        all_good(labels, vertical, output),
        ids(output).no_duplicates(),
        ordered(output),
        forall|p: int| 0 <= p < output.len() ==> #[trigger] output[p].line() < coordinate,
    ensures
        collector_progress(labels, vertical, coordinate, first, second, output, 0, 0),
{
    broadcast use vstd::seq_lib::group_seq_properties;

    assert forall|id: int| good::line(id) == coordinate implies (!#[trigger] ids(output).contains(
        id,
    )) by {
        if ids(output).contains(id) {
            let p = choose|p: int| 0 <= p < output.len() && ids(output)[p] == id;
            native_id(labels, vertical, output[p]);
        }
    }
}

pub(super) proof fn candidate_ready(
    labels: Seq<u16>,
    vertical: bool,
    coordinate: u8,
    first: Seq<Interval>,
    second: Seq<Interval>,
    output: Seq<ValuedChord>,
    i: int,
    j: int,
)
    requires
        collector_progress(labels, vertical, coordinate, first, second, output, i, j),
        i < first.len(),
        j < second.len(),
        eligible(first[i], second[j]),
    ensures
        output.len() < 1953,
        native_good(labels, vertical, converted(vertical, coordinate, first[i], second[j])),
        !ids(output).contains(converted(vertical, coordinate, first[i], second[j]).id()),
{
    let chord = converted(vertical, coordinate, first[i], second[j]);
    pair_native(labels, vertical, coordinate, first, second, i, j);
    native_id(labels, vertical, chord);
    if ids(output).contains(chord.id()) {
        assert(processed(vertical, coordinate, first, second, i, j, chord.id()));
        let (a, b) = choose|a: int, b: int|
            0 <= a < first.len() && 0 <= b < second.len() && (a < i || b < j)
                && #[trigger] eligible(first[a], second[b]) && converted(
                vertical,
                coordinate,
                first[a],
                second[b],
            ).id() == chord.id();
        pair_unique(labels, vertical, coordinate, first, second, i, j, a, b);
    }
    append_capacity(labels, vertical, output, chord);
}

pub(super) proof fn candidate_last(
    labels: Seq<u16>,
    vertical: bool,
    coordinate: u8,
    first: Seq<Interval>,
    second: Seq<Interval>,
    output: Seq<ValuedChord>,
    i: int,
    j: int,
)
    requires
        collector_progress(labels, vertical, coordinate, first, second, output, i, j),
        i < first.len(),
        j < second.len(),
        eligible(first[i], second[j]),
    ensures
        ordered(output.push(converted(vertical, coordinate, first[i], second[j]))),
{
    broadcast use vstd::seq_lib::group_seq_properties;

    let chord = converted(vertical, coordinate, first[i], second[j]);
    pair_native(labels, vertical, coordinate, first, second, i, j);
    native_id(labels, vertical, chord);
    assert forall|p: int| 0 <= p < output.len() implies (#[trigger] output[p]).id()
        < chord.id() by {
        let previous = output[p];
        native_id(labels, vertical, previous);
        assert(ids(output)[p] == previous.id());
        if previous.line() == coordinate {
            assert(ids(output).contains(previous.id()));
            assert(processed(vertical, coordinate, first, second, i, j, previous.id()));
            let (a, b) = choose|a: int, b: int|
                0 <= a < first.len() && 0 <= b < second.len() && (a < i || b < j)
                    && #[trigger] eligible(first[a], second[b]) && converted(
                    vertical,
                    coordinate,
                    first[a],
                    second[b],
                ).id() == previous.id();
            let earlier = converted(vertical, coordinate, first[a], second[b]);
            pair_native(labels, vertical, coordinate, first, second, a, b);
            native_id(labels, vertical, earlier);
            assert(previous.start() == earlier.start() && previous.end() == earlier.end());
            if a < i {
                assert(first[a].end <= first[i].start);
            } else {
                assert(second[b].end <= second[j].start);
            }
            assert(previous.end() <= chord.start());
        }
        assert(previous.line() < chord.line() || previous.line() == chord.line() && previous.start()
            < chord.start());
    }
    assert forall|a: int, b: int| 0 <= a < b < output.push(chord).len() implies (
    #[trigger] output.push(chord)[a]).id() < (#[trigger] output.push(chord)[b]).id() by {
        if b < output.len() {
            assert(output.push(chord)[a] == output[a]);
            assert(output.push(chord)[b] == output[b]);
        }
    }
}

pub(super) proof fn collector_step(
    labels: Seq<u16>,
    vertical: bool,
    coordinate: u8,
    first: Seq<Interval>,
    second: Seq<Interval>,
    before: Seq<ValuedChord>,
    after: Seq<ValuedChord>,
    i: int,
    j: int,
    next_i: int,
    next_j: int,
)
    requires
        collector_progress(labels, vertical, coordinate, first, second, before, i, j),
        i < first.len(),
        j < second.len(),
        next_i == i + if first[i].end <= second[j].end {
            1int
        } else {
            0int
        },
        next_j == j + if second[j].end <= first[i].end {
            1int
        } else {
            0int
        },
        after == if eligible(first[i], second[j]) {
            before.push(converted(vertical, coordinate, first[i], second[j]))
        } else {
            before
        },
    ensures
        collector_progress(labels, vertical, coordinate, first, second, after, next_i, next_j),
        before.len() <= after.len(),
        after.take(before.len() as int) == before,
        forall|p: int| before.len() <= p < after.len() ==> #[trigger] after[p].line() == coordinate,
        forall|start: int|
            0 <= start <= before.len() && suffix_on_line(before, start, coordinate)
                ==> #[trigger] suffix_on_line(after, start, coordinate),
{
    broadcast use vstd::seq_lib::group_seq_properties;

    let emit = eligible(first[i], second[j]);
    let chord = converted(vertical, coordinate, first[i], second[j]);
    if emit {
        candidate_ready(labels, vertical, coordinate, first, second, before, i, j);
        candidate_last(labels, vertical, coordinate, first, second, before, i, j);
        append_capacity(labels, vertical, before, chord);
        assert(ids(after) =~= ids(before).push(chord.id()));
    }
    assert(after.take(before.len() as int) =~= before);
    assert(suffix_on_line(after, before.len() as int, coordinate));
    suffix_preserved(before, after, coordinate);
    assert forall|p: int| 0 <= p < after.len() implies #[trigger] after[p].line() <= coordinate by {
        if p < before.len() {
            assert(after[p] == before[p]);
        }
    }
    assert forall|id: int| good::line(id) == coordinate implies (#[trigger] ids(after).contains(id)
        <==> processed(vertical, coordinate, first, second, next_i, next_j, id)) by {
        pair_advance(vertical, coordinate, first, second, i, j, next_i, next_j, id);
    }
}

pub(super) proof fn collector_complete(
    labels: Seq<u16>,
    vertical: bool,
    coordinate: u8,
    first: Seq<Interval>,
    second: Seq<Interval>,
    output: Seq<ValuedChord>,
    i: int,
    j: int,
)
    requires
        collector_progress(labels, vertical, coordinate, first, second, output, i, j),
        i == first.len() || j == second.len(),
    ensures
        forall|id: int|
            good::good(labels, id) && good::vertical(id) == vertical && good::line(id) == coordinate
                ==> #[trigger] ids(output).contains(id),
{
    assert forall|id: int|
        good::good(labels, id) && good::vertical(id) == vertical && good::line(id)
            == coordinate implies #[trigger] ids(output).contains(id) by {
        good::decoded_id(id);
        find_pair(
            labels,
            vertical,
            coordinate as int,
            first,
            second,
            good::start(id),
            good::end(id),
            good::value(labels, id),
        );
        let (a, b) = choose|a: int, b: int|
            0 <= a < first.len() && 0 <= b < second.len() && #[trigger] eligible(
                first[a],
                second[b],
            ) && first[a].value == good::value(labels, id) && vstd::math::max(
                first[a].start as int,
                second[b].start as int,
            ) == good::start(id) && vstd::math::min(first[a].end as int, second[b].end as int)
                == good::end(id);
        assert(converted(vertical, coordinate, first[a], second[b]).id() == id);
        assert(processed(vertical, coordinate, first, second, i, j, id));
    }
}

pub(super) proof fn rows_self(axis: &AxisIntervals)
    requires
        axis.valid(),
        axis.lines@.len() == 64,
    ensures
        axis.represents(axis.labels(), false),
{
    assert forall|line: int, p: int| 0 <= line < 64 && 0 <= p < 64 implies #[trigger] line_value(
        axis.line_spec(line),
        p,
    ) == axis.labels()[line * 64 + p] by {
        assert((line * 64 + p) / 64 == line && (line * 64 + p) % 64 == p) by (nonlinear_arith)
            requires
                0 <= p < 64,
        ;
    }
}

pub(super) proof fn boundary_bit(mask: u64, coordinate: u8)
    requires
        coordinate < 64,
    ensures
        (mask & (1u64 << coordinate)) == 0 <==> !super::proof::bit(mask, coordinate as u64),
{
    assert((mask & (1u64 << coordinate)) == 0 <==> !super::proof::bit(mask, coordinate as u64))
        by (bit_vector)
        requires
            coordinate < 64,
    ;
}

pub(super) proof fn same_lines_empty(
    labels: Seq<u16>,
    vertical: bool,
    coordinate: u8,
    items: Seq<Interval>,
)
    requires
        1 <= coordinate <= 63,
        line_matches(labels, vertical, coordinate - 1, items),
        line_matches(labels, vertical, coordinate as int, items),
    ensures
        forall|id: int|
            good::good(labels, id) && good::vertical(id) == vertical ==> good::line(id)
                != coordinate,
{
    assert forall|id: int|
        good::good(labels, id) && good::vertical(id) == vertical implies good::line(id)
        != coordinate by {
        if good::line(id) == coordinate {
            find_pair(
                labels,
                vertical,
                coordinate as int,
                items,
                items,
                good::start(id),
                good::end(id),
                good::value(labels, id),
            );
            let (i, j) = choose|i: int, j: int|
                0 <= i < items.len() && 0 <= j < items.len() && #[trigger] eligible(
                    items[i],
                    items[j],
                ) && items[i].value == good::value(labels, id) && vstd::math::max(
                    items[i].start as int,
                    items[j].start as int,
                ) == good::start(id) && vstd::math::min(items[i].end as int, items[j].end as int)
                    == good::end(id);
            super::proof::unique_interval(items, good::start(id), i, j);
        }
    }
}

pub(super) open spec fn axis_collected(
    labels: Seq<u16>,
    vertical: bool,
    items: Seq<ValuedChord>,
    line: int,
) -> bool {
    all_good(labels, vertical, items) && ids(items).no_duplicates() && ordered(items) && (forall|
        p: int,
    |
        0 <= p < items.len() ==> #[trigger] items[p].line() < line) && (forall|id: int|
        good::good(labels, id) && good::vertical(id) == vertical && good::line(id) < line
            ==> #[trigger] ids(items).contains(id))
}

pub(super) proof fn extraction_complete(labels: Seq<u16>, vertical: bool, items: Seq<ValuedChord>)
    requires
        axis_collected(labels, vertical, items, 64),
    ensures
        ids(items).to_set() == good::chords(labels, vertical),
{
    broadcast use vstd::seq_lib::group_seq_properties;
    broadcast use vstd::set_lib::group_set_properties;

    assert(ids(items).to_set() =~= good::chords(labels, vertical)) by {
        assert forall|id: int| #[trigger] ids(items).to_set().contains(id) implies good::chords(
            labels,
            vertical,
        ).contains(id) by {
            let i = choose|i: int| 0 <= i < items.len() && ids(items)[i] == id;
            native_id(labels, vertical, items[i]);
        }
        assert forall|id: int| #[trigger] good::chords(labels, vertical).contains(id) implies ids(
            items,
        ).to_set().contains(id) by {
            assert(good::good(labels, id));
            assert(good::line(id) < 64);
        }
    }
}

pub(super) proof fn graph_domain(labels: Seq<u16>, vertical: bool, items: Seq<ValuedChord>)
    requires
        all_good(labels, vertical, items),
        ids(items).no_duplicates(),
    ensures
        crate::optimal::graph::proof::chords_valid(items, vertical),
{
    assert forall|i: int| 0 <= i < items.len() implies #[trigger] items[i].well_formed(
        vertical,
    ) by {
        assert(native_good(labels, vertical, items[i]));
    }
    assert forall|i: int, j: int|
        0 <= i < j < items.len() && items[i].line() == items[j].line() implies items[i].end()
        < items[j].start() || items[j].end() < items[i].start() by {
        assert(ids(items)[i] != ids(items)[j]);
        assert(items[i].id() != items[j].id());
        assert(native_good(labels, vertical, items[i]));
        assert(native_good(labels, vertical, items[j]));
        good::same_line_disjoint(
            labels,
            vertical,
            items[i].line(),
            items[i].start(),
            items[i].end(),
            items[i].value,
            items[j].start(),
            items[j].end(),
            items[j].value,
        );
    }
}

/// 长度为一的闭 chord 也必须由真实边界收集器交付。
fn unit_chord_example() {
    let first = [Interval { start: 1, end: 3, value: 7 }];
    let second = [Interval { start: 2, end: 4, value: 7 }];
    let labels = Ghost(
        Seq::new(
            4096,
            |p: int|
                if (p / 64 == 0 && 1 <= p % 64 < 3) || (p / 64 == 1 && 2 <= p % 64 < 4) {
                    7u16
                } else {
                    0u16
                },
        ),
    );
    proof {
        assert(line_valid(first@));
        assert(line_valid(second@));
        assert forall|p: int| 0 <= p < 64 implies #[trigger] line_value(first@, p) == cell(
            labels@,
            false,
            0,
            p,
        ) by {
            corners::cell_coordinates(p, 0);
            if 1 <= p < 3 {
                value_at(first@, p, 0);
            }
        }
        assert forall|p: int| 0 <= p < 64 implies #[trigger] line_value(second@, p) == cell(
            labels@,
            false,
            1,
            p,
        ) by {
            corners::cell_coordinates(p, 1);
            if 2 <= p < 4 {
                value_at(second@, p, 0);
            }
        }
    }
    let mut output = crate::optimal::matching::ChordBuffer::<ValuedChord>::new(super::EMPTY_CHORD);
    let result = super::collect_chords_for_boundary::<true>(
        &first,
        &second,
        1,
        &mut output,
        labels,
    );
    assert(result.is_ok());
    proof {
        pair_native(labels@, false, 1, first@, second@, 0, 0);
        native_id(labels@, false, converted(false, 1, first@[0], second@[0]));
    }
    assert(ids(output@).contains(4227));
    #[cfg(reject_chord_missing_unit)]
    assert(!ids(output@).contains(4227));
}

} // verus!
}

#[cfg(verus_only)]
mod cut_proof {
    //! 原始切线、good chord 集合与实际扫描 Ready 的几何连接。

    use super::{AxisIntervals, Cut, HorizontalCut, VerticalCut, mask_proof as masks, scan};
    use super::{proof as axis, scan_proof as bits};
    use crate::partition::{good, optimality, scan_count, scan_model, split_geometry};
    use vstd::prelude::*;

    verus! {

pub(super) open spec fn cut_id<const VERTICAL: bool>(cut: Cut<VERTICAL>) -> int {
    good::encode(VERTICAL, cut.line as int, cut.start as int, cut.end as int)
}

pub(super) open spec fn cut_ids<const VERTICAL: bool>(cuts: Seq<Cut<VERTICAL>>) -> Set<int> {
    Set::<int>::range(0, cuts.len() as int).map(|i: int| cut_id(cuts[i]))
}

proof fn encoded_coordinates(vertical: bool, line: int, start: int, end: int)
    requires
        1 <= line <= 63,
        1 <= start < end <= 63,
    ensures
        0 <= good::encode(vertical, line, start, end) < 524288,
        good::vertical(good::encode(vertical, line, start, end)) == vertical,
        good::line(good::encode(vertical, line, start, end)) == line,
        good::start(good::encode(vertical, line, start, end)) == start,
        good::end(good::encode(vertical, line, start, end)) == end,
{
    let id = good::encode(vertical, line, start, end);
    assert(id % 262144 == 4096 * line + 64 * start + end) by (nonlinear_arith)
        requires
            id == (if vertical {
                262144int
            } else {
                0
            }) + 4096 * line + 64 * start + end,
            1 <= line <= 63,
            1 <= start < end <= 63,
    ;
    assert((4096 * line + 64 * start + end) / 4096 == line) by (nonlinear_arith)
        requires
            1 <= start < end <= 63,
    ;
    assert(id % 4096 == 64 * start + end) by (nonlinear_arith)
        requires
            id == (if vertical {
                262144int
            } else {
                0
            }) + 4096 * line + 64 * start + end,
            1 <= line <= 63,
            1 <= start < end <= 63,
    ;
    assert((64 * start + end) / 64 == start) by (nonlinear_arith)
        requires
            1 <= end <= 63,
    ;
    assert(id % 64 == end) by (nonlinear_arith)
        requires
            id == (if vertical {
                262144int
            } else {
                0
            }) + 4096 * line + 64 * start + end,
            1 <= line <= 63,
            1 <= start < end <= 63,
    ;
}

pub(super) proof fn coordinates<const VERTICAL: bool>(cut: Cut<VERTICAL>)
    requires
        masks::valid(cut),
    ensures
        good::vertical(cut_id(cut)) == VERTICAL,
        good::line(cut_id(cut)) == cut.line,
        good::start(cut_id(cut)) == cut.start,
        good::end(cut_id(cut)) == cut.end,
{
    encoded_coordinates(VERTICAL, cut.line as int, cut.start as int, cut.end as int);
}

pub(super) proof fn member<const VERTICAL: bool>(cuts: Seq<Cut<VERTICAL>>, index: int)
    requires
        0 <= index < cuts.len(),
    ensures
        cut_ids(cuts).contains(cut_id(cuts[index])),
{
    broadcast use Set::lemma_map_contains;

    assert(Set::<int>::range(0, cuts.len() as int).contains(index));
}

pub(super) proof fn vertical_active(cuts: Seq<VerticalCut>, ids: Set<int>, row: int, x: u32)
    requires
        masks::vertical_input(cuts),
        ids == cut_ids(cuts),
    ensures
        masks::active(cuts, cuts.len() as int, row, x) <==> split_geometry::active(
            ids,
            x as int,
            row,
        ),
{
    broadcast use Set::lemma_map_contains;

    if masks::active(cuts, cuts.len() as int, row, x) {
        let i = choose|i: int|
            0 <= i < cuts.len() && #[trigger] cuts[i].line == x && cuts[i].start <= row
                < cuts[i].end;
        coordinates(cuts[i]);
        member(cuts, i);
        assert(exists|id: int| #[trigger]
            ids.contains(id) && good::line(id) == x && good::start(id) <= row < good::end(id));
    }
    if split_geometry::active(ids, x as int, row) {
        let id = choose|id: int|
            ids.contains(id) && #[trigger] good::line(id) == x && good::start(id) <= row
                < good::end(id);
        let i = choose|i: int|
            Set::<int>::range(0, cuts.len() as int).contains(i) && #[trigger] cut_id(cuts[i]) == id;
        coordinates(cuts[i]);
        assert(masks::active(cuts, cuts.len() as int, row, x));
    }
}

proof fn same_vertical_at(labels: Seq<u16>, a: int, b: int, y: int)
    requires
        good::good(labels, a),
        good::good(labels, b),
        good::vertical(a),
        good::vertical(b),
        good::line(a) == good::line(b),
        good::start(a) <= y <= good::end(a),
        good::start(b) <= y <= good::end(b),
    ensures
        a == b,
{
    good::decoded_id(a);
    good::decoded_id(b);
    if a != b {
        good::same_line_disjoint(
            labels,
            true,
            good::line(a),
            good::start(a),
            good::end(a),
            good::value(labels, a),
            good::start(b),
            good::end(b),
            good::value(labels, b),
        );
    }
}

pub(super) open spec fn vertical_exact(vertical: Seq<u128>, ids: Set<int>) -> bool {
    vertical.len() == 64 && forall|row: int, x: u32|
        0 <= row < 64 && x <= 64 ==> (#[trigger] bits::bit128(vertical[row], x)
            <==> split_geometry::active(ids, x as int, row))
}

pub(super) proof fn built_vertical(
    horizontal: Seq<HorizontalCut>,
    vertical: Seq<VerticalCut>,
    hm: Seq<u64>,
    vm: Seq<u128>,
    boundaries: u64,
)
    requires
        masks::built(horizontal, vertical, hm, vm, boundaries),
    ensures
        vertical_exact(vm, cut_ids(vertical)),
{
    assert forall|row: int, x: u32| 0 <= row < 64 && x <= 64 implies (#[trigger] bits::bit128(
        vm[row],
        x,
    ) <==> split_geometry::active(cut_ids(vertical), x as int, row)) by {
        masks::coverage_bit(vertical, vertical.len() as int, row, x);
        vertical_active(vertical, cut_ids(vertical), row, x);
    }
}

pub(super) proof fn derived_vertical(labels: Seq<u16>, vertical: Seq<u128>, ids: Set<int>)
    requires
        ids.subset_of(good::chords(labels, true)),
        vertical_exact(vertical, ids),
    ensures
        scan::proof::selection(labels, vertical) =~= ids,
        scan::proof::masks_match(labels, vertical),
{
    let derived = scan::proof::selection(labels, vertical);
    assert forall|id: int| #[trigger] derived.contains(id) implies ids.contains(id) by {
        let row = good::start(id);
        let x = good::line(id) as u32;
        assert(bits::bit128(vertical[row], x));
        assert(split_geometry::active(ids, x as int, row));
        let other = choose|other: int|
            ids.contains(other) && #[trigger] good::line(other) == x && good::start(other) <= row
                < good::end(other);
        assert(good::good(labels, other));
        same_vertical_at(labels, id, other, row);
    }
    assert forall|id: int| #[trigger] ids.contains(id) implies derived.contains(id) by {
        let row = good::start(id);
        let x = good::line(id) as u32;
        assert(good::good(labels, id));
        assert(exists|other: int| #[trigger]
            ids.contains(other) && good::line(other) == x && good::start(other) <= row < good::end(
                other,
            ));
        assert(split_geometry::active(ids, x as int, row));
        assert(bits::bit128(vertical[row], x));
    }
}

pub(super) proof fn horizontal_empty(
    horizontal: Seq<HorizontalCut>,
    vertical: Seq<VerticalCut>,
    hm: Seq<u64>,
    vm: Seq<u128>,
    boundaries: u64,
    row: u8,
)
    requires
        masks::built(horizontal, vertical, hm, vm, boundaries),
        row < 64,
        !bits::bit64(boundaries, row),
    ensures
        hm[row as int] == 0,
{
    let mask = hm[row as int];
    if mask != 0 {
        vstd::std_specs::bits::axiom_u64_trailing_zeros(mask);
        let x = vstd::std_specs::bits::u64_trailing_zeros(mask) as u8;
        assert(x < 64 && bits::bit64(mask, x));
        assert(masks::horizontal_active(horizontal, horizontal.len() as int, row as int, x));
        let i = choose|i: int|
            0 <= i < horizontal.len() && #[trigger] horizontal[i].line == row && horizontal[i].start
                <= x < horizontal[i].end;
        assert(bits::bit64(boundaries, horizontal[i].line));
    }
}

pub(super) proof fn unmarked_events(
    vertical: Seq<VerticalCut>,
    count: int,
    boundaries: u64,
    row: u8,
)
    requires
        masks::vertical_input(vertical),
        0 <= count <= vertical.len(),
        row < 64,
        !bits::bit64(boundaries, row),
        masks::vertical_marked(vertical, count, boundaries),
    ensures
        masks::events(vertical, count, row as int) == 0,
    decreases count,
{
    if count > 0 {
        unmarked_events(vertical, count - 1, boundaries, row);
        let cut = vertical[count - 1];
        assert(bits::bit64(boundaries, cut.start) && bits::bit64(boundaries, cut.end));
        assert(cut.start != row && cut.end != row);
        assert((0u128 ^ 0u128) == 0) by (bit_vector);
    }
}

pub(super) proof fn vertical_unchanged(
    horizontal: Seq<HorizontalCut>,
    vertical: Seq<VerticalCut>,
    hm: Seq<u64>,
    vm: Seq<u128>,
    boundaries: u64,
    row: u8,
)
    requires
        masks::built(horizontal, vertical, hm, vm, boundaries),
        0 < row < 64,
        !bits::bit64(boundaries, row),
    ensures
        vm[row as int] == vm[row as int - 1],
{
    unmarked_events(vertical, vertical.len() as int, boundaries, row);
    masks::coverage_transition(vertical, vertical.len() as int, row as int);
    let before = vm[row as int - 1];
    assert(before ^ 0u128 == before) by (bit_vector);
}

pub(super) open spec fn selected_cuts(
    selected: Set<int>,
    horizontal: Seq<HorizontalCut>,
    vertical: Seq<VerticalCut>,
) -> bool {
    cut_ids(horizontal) == optimality::horizontal_part(selected) && cut_ids(vertical)
        == optimality::vertical_part(selected)
}

pub(super) proof fn ready(
    rows: &AxisIntervals,
    selected: Set<int>,
    horizontal: Seq<HorizontalCut>,
    vertical: Seq<VerticalCut>,
    hm: Seq<u64>,
    vm: Seq<u128>,
    boundaries: u64,
)
    requires
        rows.valid(),
        rows.lines@.len() == 64,
        rows.boundaries_complete(),
        good::independent(rows.labels(), selected),
        selected_cuts(selected, horizontal, vertical),
        masks::built(horizontal, vertical, hm, vm, boundaries),
    ensures
        scan::proof::ready(rows, hm, vm, boundaries),
        scan::proof::selection(rows.labels(), vm) == optimality::vertical_part(selected),
{
    broadcast use vstd::set_lib::group_set_properties;

    built_vertical(horizontal, vertical, hm, vm, boundaries);
    let vs = optimality::vertical_part(selected);
    assert(vs.subset_of(good::chords(rows.labels(), true)));
    derived_vertical(rows.labels(), vm, vs);
    let combined = rows.boundaries | boundaries;
    assert forall|y: u64|
        0 < y < 64 && !#[trigger] axis::bit(combined, y) implies scan::proof::smooth(
        rows,
        hm,
        vm,
        y as int,
    ) by {
        let row = y as u8;
        let own = rows.boundaries;
        assert(!axis::bit(own, y) && !bits::bit64(boundaries, row)) by (bit_vector)
            requires
                combined == own | boundaries,
                (combined >> y) & 1 != 1,
                0 < y < 64,
                row == y as u8,
        ;
        horizontal_empty(horizontal, vertical, hm, vm, boundaries, row);
        vertical_unchanged(horizontal, vertical, hm, vm, boundaries, row);
    }
}

proof fn blocked_to_selected(
    horizontal: Seq<HorizontalCut>,
    hm: Seq<u64>,
    boundaries: u64,
    selected: Set<int>,
    y: int,
    a: int,
    b: int,
)
    requires
        masks::horizontal_progress(horizontal, horizontal.len() as int, hm, boundaries),
        cut_ids(horizontal) == optimality::horizontal_part(selected),
        0 <= y < 64,
        0 <= a < b <= 64,
        scan::proof::blocked(hm, y, a, b),
    ensures
        scan_count::horizontal_block(selected, y, a, b),
{
    broadcast use vstd::set_lib::group_set_properties;

    let x = choose|x: u8| x < 64 && (a as u8) <= x < (b as u8) && #[trigger] bits::bit64(hm[y], x);
    assert(masks::horizontal_active(horizontal, horizontal.len() as int, y, x));
    let i = choose|i: int|
        0 <= i < horizontal.len() && #[trigger] horizontal[i].line == y && horizontal[i].start <= x
            < horizontal[i].end;
    coordinates(horizontal[i]);
    member(horizontal, i);
    let id = cut_id(horizontal[i]);
    assert(selected.contains(id));
    assert(exists|h: int| #[trigger]
        selected.contains(h) && !good::vertical(h) && good::line(h) == y && good::start(h) < b && a
            < good::end(h));
}

proof fn selected_to_blocked(
    horizontal: Seq<HorizontalCut>,
    hm: Seq<u64>,
    boundaries: u64,
    selected: Set<int>,
    y: int,
    a: int,
    b: int,
)
    requires
        masks::horizontal_progress(horizontal, horizontal.len() as int, hm, boundaries),
        cut_ids(horizontal) == optimality::horizontal_part(selected),
        0 <= y < 64,
        0 <= a < b <= 64,
        scan_count::horizontal_block(selected, y, a, b),
    ensures
        scan::proof::blocked(hm, y, a, b),
{
    broadcast use vstd::set_lib::group_set_properties;
    broadcast use Set::lemma_map_contains;

    let id = choose|id: int|
        selected.contains(id) && !good::vertical(id) && #[trigger] good::line(id) == y
            && good::start(id) < b && a < good::end(id);
    assert(cut_ids(horizontal).contains(id));
    let i = choose|i: int|
        Set::<int>::range(0, horizontal.len() as int).contains(i) && #[trigger] cut_id(
            horizontal[i],
        ) == id;
    coordinates(horizontal[i]);
    let cut = horizontal[i];
    let point = if a > cut.start {
        a
    } else {
        cut.start as int
    };
    let x = point as u8;
    assert(0 <= point < 64 && a <= point < b && cut.start <= point < cut.end);
    assert(masks::horizontal_active(horizontal, horizontal.len() as int, y, x));
    assert(bits::bit64(hm[y], x));
    assert(exists|x: u8| x < 64 && (a as u8) <= x < (b as u8) && #[trigger] bits::bit64(hm[y], x));
}

pub(super) proof fn blocked(
    horizontal: Seq<HorizontalCut>,
    vertical: Seq<VerticalCut>,
    hm: Seq<u64>,
    vm: Seq<u128>,
    boundaries: u64,
    selected: Set<int>,
    y: int,
    a: int,
    b: int,
)
    requires
        masks::built(horizontal, vertical, hm, vm, boundaries),
        cut_ids(horizontal) == optimality::horizontal_part(selected),
        0 <= y < 64,
        0 <= a < b <= 64,
    ensures
        scan::proof::blocked(hm, y, a, b) <==> scan_count::horizontal_block(selected, y, a, b),
{
    if scan::proof::blocked(hm, y, a, b) {
        blocked_to_selected(horizontal, hm, boundaries, selected, y, a, b);
    }
    if scan_count::horizontal_block(selected, y, a, b) {
        selected_to_blocked(horizontal, hm, boundaries, selected, y, a, b);
    }
}

pub(super) proof fn unblocked(
    rows: &AxisIntervals,
    selected: Set<int>,
    horizontal: Seq<HorizontalCut>,
    vertical: Seq<VerticalCut>,
    hm: Seq<u64>,
    vm: Seq<u128>,
    boundaries: u64,
)
    requires
        rows.valid(),
        rows.lines@.len() == 64,
        rows.boundaries_complete(),
        good::independent(rows.labels(), selected),
        selected_cuts(selected, horizontal, vertical),
        masks::built(horizontal, vertical, hm, vm, boundaries),
    ensures
        scan_count::unblocked(
            rows.labels(),
            scan::proof::selection(rows.labels(), vm),
            scan::proof::block_fn(hm),
        ),
{
    ready(rows, selected, horizontal, vertical, hm, vm, boundaries);
    scan_count::independent_unblocked(rows.labels(), selected);
    let vs = optimality::vertical_part(selected);
    assert forall|y: int, a: int, b: int, value: u16| #[trigger]
        split_geometry::run(rows.labels(), vs, y - 1, a, b, value)
            && #[trigger] split_geometry::run(
            rows.labels(),
            vs,
            y,
            a,
            b,
            value,
        ) implies !scan::proof::blocked(hm, y, a, b) by {
        blocked(horizontal, vertical, hm, vm, boundaries, selected, y, a, b);
        assert(!scan_count::horizontal_block(selected, y, a, b));
    }
}

/// Raw cut 核与实际 scanner 的 canonical 最优性连接；不信任任何执行算法结论。
pub(super) proof fn prepared_optimal(
    rows: &AxisIntervals,
    selected: Set<int>,
    horizontal: Seq<HorizontalCut>,
    vertical: Seq<VerticalCut>,
    hm: Seq<u64>,
    vm: Seq<u128>,
    boundaries: u64,
)
    requires
        rows.valid(),
        rows.lines@.len() == 64,
        rows.boundaries_complete(),
        good::maximum_independent(rows.labels(), selected),
        selected_cuts(selected, horizontal, vertical),
        masks::built(horizontal, vertical, hm, vm, boundaries),
    ensures
        scan::proof::ready(rows, hm, vm, boundaries),
        scan::proof::selection(rows.labels(), vm) == optimality::vertical_part(selected),
        crate::partition::optimal(
            rows.labels(),
            scan_model::canonical(
                rows.labels(),
                scan::proof::selection(rows.labels(), vm),
                scan::proof::block_fn(hm),
            ),
        ),
{
    ready(rows, selected, horizontal, vertical, hm, vm, boundaries);
    unblocked(rows, selected, horizontal, vertical, hm, vm, boundaries);
    scan_count::canonical_optimal(rows.labels(), selected, scan::proof::block_fn(hm));
}

#[cfg(reject_cut_wrong_selection)]
proof fn reject_wrong_selection(
    rows: &AxisIntervals,
    selected: Set<int>,
    horizontal: Seq<HorizontalCut>,
    vertical: Seq<VerticalCut>,
    hm: Seq<u64>,
    vm: Seq<u128>,
    boundaries: u64,
)
    requires
        rows.valid(),
        rows.lines@.len() == 64,
        rows.boundaries_complete(),
        good::independent(rows.labels(), selected),
        selected_cuts(selected, horizontal, vertical),
        masks::built(horizontal, vertical, hm, vm, boundaries),
{
    ready(rows, selected, horizontal, vertical, hm, vm, boundaries);
    assert(scan::proof::selection(rows.labels(), vm) != optimality::vertical_part(selected));
}

#[cfg(reject_cut_wrong_block)]
proof fn reject_wrong_block(
    horizontal: Seq<HorizontalCut>,
    vertical: Seq<VerticalCut>,
    hm: Seq<u64>,
    vm: Seq<u128>,
    boundaries: u64,
    selected: Set<int>,
    y: int,
    a: int,
    b: int,
)
    requires
        masks::built(horizontal, vertical, hm, vm, boundaries),
        cut_ids(horizontal) == optimality::horizontal_part(selected),
        0 <= y < 64,
        0 <= a < b <= 64,
{
    blocked(horizontal, vertical, hm, vm, boundaries, selected, y, a, b);
    assert(scan::proof::blocked(hm, y, a, b) != scan_count::horizontal_block(selected, y, a, b));
}

} // verus!
}

#[cfg(verus_only)]
mod history_proof {
    //! 当前标签图的规范选线与实际位图扫描序列；不依赖 scratch 的旧字段。

    use super::{
        AxisIntervals, HorizontalCut, VerticalCut, cut_proof as cuts, mask_proof as masks, scan,
    };
    use crate::partition::{optimality, scan_model};
    use vstd::prelude::*;

    verus! {

pub(super) proof fn prepared(
    rows: &AxisIntervals,
    selected: Set<int>,
    horizontal: Seq<HorizontalCut>,
    vertical: Seq<VerticalCut>,
    hm: Seq<u64>,
    vm: Seq<u128>,
    boundaries: u64,
)
    requires
        rows.valid(),
        rows.lines@.len() == 64,
        rows.boundaries_complete(),
        optimality::canonical_choice(rows.labels(), selected),
        cuts::selected_cuts(selected, horizontal, vertical),
        masks::built(horizontal, vertical, hm, vm, boundaries),
    ensures
        scan_model::canonical(
            rows.labels(),
            scan::proof::selection(rows.labels(), vm),
            scan::proof::block_fn(hm),
        ) == optimality::result_for(rows.labels()),
{
    cuts::ready(rows, selected, horizontal, vertical, hm, vm, boundaries);
    optimality::selected_for_unique(rows.labels(), selected);
    let actual = scan::proof::block_fn(hm);
    let expected = optimality::canonical_block(selected);
    assert forall|y: int, a: int, b: int| #[trigger] actual(y, a, b) == expected(y, a, b) by {
        if 0 <= y < 64 && 0 <= a < b <= 64 {
            cuts::blocked(horizontal, vertical, hm, vm, boundaries, selected, y, a, b);
        }
    }
    assert(actual =~= expected);
}

} // verus!
}

#[cfg(verus_only)]
mod mask_proof {
    //! 选中内部切线的端点 XOR、逐行覆盖和边界标记。

    use super::scan_proof::{bit64, bit128};
    use super::{Cut, HorizontalCut, VerticalCut};
    use vstd::prelude::*;

    verus! {

pub(super) open spec fn valid<const VERTICAL: bool>(cut: Cut<VERTICAL>) -> bool {
    1 <= cut.line <= 63 && 1 <= cut.start < cut.end <= 63
}

pub(super) open spec fn input<const VERTICAL: bool>(cuts: Seq<Cut<VERTICAL>>) -> bool {
    forall|i: int| 0 <= i < cuts.len() ==> #[trigger] valid(cuts[i])
}

pub(super) open spec fn vertical_input(cuts: Seq<VerticalCut>) -> bool {
    input(cuts) && (forall|i: int, j: int|
        0 <= i < j < cuts.len() && cuts[i].line == cuts[j].line ==> #[trigger] cuts[i].end
            < #[trigger] cuts[j].start || cuts[j].end < cuts[i].start)
}

pub(super) open spec fn cut_bit(cut: VerticalCut) -> u128 {
    1u128 << cut.line as u32
}

pub(super) open spec fn event(cut: VerticalCut, row: int) -> u128 {
    if row == cut.start || row == cut.end {
        cut_bit(cut)
    } else {
        0
    }
}

pub(super) open spec fn cover(cut: VerticalCut, row: int) -> u128 {
    if cut.start <= row < cut.end {
        cut_bit(cut)
    } else {
        0
    }
}

pub(super) open spec fn events(cuts: Seq<VerticalCut>, count: int, row: int) -> u128
    decreases count,
{
    if count <= 0 {
        0
    } else {
        events(cuts, count - 1, row) ^ event(cuts[count - 1], row)
    }
}

pub(super) open spec fn coverage(cuts: Seq<VerticalCut>, count: int, row: int) -> u128
    decreases count,
{
    if count <= 0 {
        0
    } else {
        coverage(cuts, count - 1, row) ^ cover(cuts[count - 1], row)
    }
}

pub(super) open spec fn active(cuts: Seq<VerticalCut>, count: int, row: int, x: u32) -> bool {
    exists|i: int|
        0 <= i < count && #[trigger] cuts[i].line == x && cuts[i].start <= row < cuts[i].end
}

pub(super) proof fn cut_transition(cut: VerticalCut, row: int)
    requires
        valid(cut),
        0 <= row < 64,
    ensures
        cover(cut, row) == cover(cut, row - 1) ^ event(cut, row),
{
    let bit = cut_bit(cut);
    assert(bit ^ bit == 0 && bit ^ 0 == bit && 0u128 ^ bit == bit && 0u128 ^ 0u128 == 0)
        by (bit_vector);
    if row < cut.start {
    } else if row == cut.start {
    } else if row < cut.end {
    } else if row == cut.end {
    } else {
    }
}

pub(super) proof fn coverage_transition(cuts: Seq<VerticalCut>, count: int, row: int)
    requires
        0 <= count <= cuts.len(),
        0 <= row < 64,
        forall|i: int| 0 <= i < count ==> #[trigger] valid(cuts[i]),
    ensures
        coverage(cuts, count, row) == coverage(cuts, count, row - 1) ^ events(cuts, count, row),
    decreases count,
{
    assert(0u128 ^ 0u128 == 0) by (bit_vector);
    if count > 0 {
        coverage_transition(cuts, count - 1, row);
        cut_transition(cuts[count - 1], row);
        let a = coverage(cuts, count - 1, row - 1);
        let b = events(cuts, count - 1, row);
        let c = cover(cuts[count - 1], row - 1);
        let d = event(cuts[count - 1], row);
        assert((a ^ b) ^ (c ^ d) == (a ^ c) ^ (b ^ d)) by (bit_vector);
    }
}

pub(super) proof fn before_zero(cuts: Seq<VerticalCut>, count: int)
    requires
        0 <= count <= cuts.len(),
    ensures
        coverage(cuts, count, -1) == 0,
    decreases count,
{
    assert(0u128 ^ 0u128 == 0) by (bit_vector);
    if count > 0 {
        before_zero(cuts, count - 1);
    }
}

pub(super) proof fn cover_bit(cut: VerticalCut, row: int, x: u32)
    requires
        valid(cut),
        x < 128,
    ensures
        bit128(cover(cut, row), x) <==> cut.line == x && cut.start <= row < cut.end,
{
    let p = cut.line as u32;
    let enabled = cut.start <= row < cut.end;
    let mask = if enabled {
        1u128 << p
    } else {
        0u128
    };
    assert(bit128(mask, x) <==> enabled && p == x) by (bit_vector)
        requires
            p < 128,
            x < 128,
            mask == if enabled {
                1u128 << p
            } else {
                0u128
            },
    ;
}

pub(super) proof fn bit_zero(mask: u128, x: u32)
    ensures
        !bit128(mask, x) <==> (mask >> x) & 1 == 0,
{
    assert(!bit128(mask, x) <==> (mask >> x) & 1 == 0) by (bit_vector);
}

pub(super) proof fn coverage_bit(cuts: Seq<VerticalCut>, count: int, row: int, x: u32)
    requires
        vertical_input(cuts),
        0 <= count <= cuts.len(),
        x < 128,
    ensures
        bit128(coverage(cuts, count, row), x) <==> active(cuts, count, row, x),
    decreases count,
{
    if count == 0 {
        assert(!bit128(0, x)) by (bit_vector);
    } else {
        coverage_bit(cuts, count - 1, row, x);
        let cut = cuts[count - 1];
        cover_bit(cut, row, x);
        let previous = coverage(cuts, count - 1, row);
        let addition = cover(cut, row);
        bit_zero(previous, x);
        bit_zero(addition, x);
        if cut.line == x && cut.start <= row < cut.end {
            if active(cuts, count - 1, row, x) {
                let i = choose|i: int|
                    0 <= i < count - 1 && #[trigger] cuts[i].line == x && cuts[i].start <= row
                        < cuts[i].end;
                assert(cuts[i].end < cut.start || cut.end < cuts[i].start);
            }
            assert(!bit128(previous, x));
            assert(bit128(previous ^ addition, x)) by (bit_vector)
                requires
                    (previous >> x) & 1 == 0,
                    (addition >> x) & 1 == 1,
            ;
            assert(active(cuts, count, row, x));
        } else {
            assert(bit128(previous ^ addition, x) == bit128(previous, x)) by (bit_vector)
                requires
                    (addition >> x) & 1 == 0,
            ;
            if active(cuts, count, row, x) {
                let i = choose|i: int|
                    0 <= i < count && #[trigger] cuts[i].line == x && cuts[i].start <= row
                        < cuts[i].end;
                assert(i < count - 1);
                assert(active(cuts, count - 1, row, x));
            }
        }
    }
}

pub(super) open spec fn vertical_marked(
    cuts: Seq<VerticalCut>,
    count: int,
    boundaries: u64,
) -> bool {
    forall|i: int|
        0 <= i < count ==> #[trigger] bit64(boundaries, cuts[i].start) && bit64(
            boundaries,
            cuts[i].end,
        )
}

pub(super) open spec fn vertical_events(
    cuts: Seq<VerticalCut>,
    count: int,
    masks: Seq<u128>,
    boundaries: u64,
) -> bool {
    vertical_input(cuts) && 0 <= count <= cuts.len() && masks.len() == 64 && vertical_marked(
        cuts,
        count,
        boundaries,
    ) && forall|row: int| 0 <= row < 64 ==> #[trigger] masks[row] == events(cuts, count, row)
}

pub(super) open spec fn inserted(masks: Seq<u128>, cut: VerticalCut) -> Seq<u128> {
    masks.update(cut.start as int, masks[cut.start as int] ^ cut_bit(cut)).update(
        cut.end as int,
        masks[cut.end as int] ^ cut_bit(cut),
    )
}

pub(super) proof fn marked(before: u64, after: u64, a: u8, b: u8)
    requires
        a < 64,
        b < 64,
        after == before | (1u64 << a) | (1u64 << b),
    ensures
        bit64(after, a),
        bit64(after, b),
        forall|p: u8| bit64(before, p) ==> #[trigger] bit64(after, p),
{
    assert(bit64(after, a) && bit64(after, b)) by (bit_vector)
        requires
            a < 64,
            b < 64,
            after == before | (1u64 << a) | (1u64 << b),
    ;
    assert forall|p: u8| bit64(before, p) implies #[trigger] bit64(after, p) by {
        assert(bit64(after, p)) by (bit_vector)
            requires
                (before >> p) & 1 == 1,
                after == before | (1u64 << a) | (1u64 << b),
        ;
    }
}

pub(super) proof fn vertical_started(cuts: Seq<VerticalCut>)
    requires
        vertical_input(cuts),
    ensures
        vertical_events(cuts, 0, Seq::new(64, |_: int| 0u128), 0),
{
}

pub(super) proof fn vertical_inserted(
    cuts: Seq<VerticalCut>,
    count: int,
    before: Seq<u128>,
    after: Seq<u128>,
    old_boundaries: u64,
    boundaries: u64,
)
    requires
        vertical_events(cuts, count, before, old_boundaries),
        count < cuts.len(),
        after == inserted(before, cuts[count]),
        boundaries == old_boundaries | (1u64 << cuts[count].start) | (1u64 << cuts[count].end),
    ensures
        vertical_events(cuts, count + 1, after, boundaries),
{
    let cut = cuts[count];
    assert(valid(cut));
    marked(old_boundaries, boundaries, cut.start, cut.end);
    assert forall|row: int| 0 <= row < 64 implies #[trigger] after[row] == events(
        cuts,
        count + 1,
        row,
    ) by {
        let previous = before[row];
        assert(previous ^ 0 == previous) by (bit_vector);
        if row == cut.start {
        } else if row == cut.end {
        } else {
        }
    }
}

pub(super) open spec fn vertical_prefix(
    cuts: Seq<VerticalCut>,
    masks: Seq<u128>,
    row: int,
    active: u128,
) -> bool {
    vertical_input(cuts) && masks.len() == 64 && 0 <= row <= 64 && active == if row == 0 {
        0
    } else {
        coverage(cuts, cuts.len() as int, row - 1)
    } && (forall|i: int|
        0 <= i < row ==> #[trigger] masks[i] == coverage(cuts, cuts.len() as int, i)) && (forall|
        i: int,
    |
        row <= i < 64 ==> #[trigger] masks[i] == events(cuts, cuts.len() as int, i))
}

pub(super) proof fn prefix_started(cuts: Seq<VerticalCut>, masks: Seq<u128>, boundaries: u64)
    requires
        vertical_events(cuts, cuts.len() as int, masks, boundaries),
    ensures
        vertical_prefix(cuts, masks, 0, 0),
        cuts.len() == 0 ==> vertical_prefix(cuts, masks, 64, 0),
{
}

pub(super) proof fn prefix_step(
    cuts: Seq<VerticalCut>,
    before: Seq<u128>,
    after: Seq<u128>,
    row: int,
    previous: u128,
    active: u128,
)
    requires
        vertical_prefix(cuts, before, row, previous),
        row < 64,
        active == previous ^ before[row],
        after == before.update(row, active),
    ensures
        vertical_prefix(cuts, after, row + 1, active),
{
    coverage_transition(cuts, cuts.len() as int, row);
    if row == 0 {
        before_zero(cuts, cuts.len() as int);
    }
    assert(active == coverage(cuts, cuts.len() as int, row));
}

pub(super) open spec fn horizontal_active(
    cuts: Seq<HorizontalCut>,
    count: int,
    row: int,
    x: u8,
) -> bool {
    exists|i: int|
        0 <= i < count && #[trigger] cuts[i].line == row && cuts[i].start <= x < cuts[i].end
}

pub(super) open spec fn horizontal_marked(
    cuts: Seq<HorizontalCut>,
    count: int,
    boundaries: u64,
) -> bool {
    forall|i: int| 0 <= i < count ==> #[trigger] bit64(boundaries, cuts[i].line)
}

pub(super) open spec fn horizontal_progress(
    cuts: Seq<HorizontalCut>,
    count: int,
    masks: Seq<u64>,
    boundaries: u64,
) -> bool {
    input(cuts) && 0 <= count <= cuts.len() && masks.len() == 64 && horizontal_marked(
        cuts,
        count,
        boundaries,
    ) && forall|row: int, x: u8|
        0 <= row < 64 && x < 64 ==> (#[trigger] bit64(masks[row], x) <==> horizontal_active(
            cuts,
            count,
            row,
            x,
        ))
}

pub(super) open spec fn built(
    horizontal: Seq<HorizontalCut>,
    vertical: Seq<VerticalCut>,
    horizontal_masks: Seq<u64>,
    vertical_masks: Seq<u128>,
    boundaries: u64,
) -> bool {
    horizontal_progress(horizontal, horizontal.len() as int, horizontal_masks, boundaries)
        && vertical_input(vertical) && vertical_masks.len() == 64 && vertical_marked(
        vertical,
        vertical.len() as int,
        boundaries,
    ) && forall|row: int|
        0 <= row < 64 ==> #[trigger] vertical_masks[row] == coverage(
            vertical,
            vertical.len() as int,
            row,
        )
}

pub(super) proof fn horizontal_started(cuts: Seq<HorizontalCut>, boundaries: u64)
    requires
        input(cuts),
    ensures
        horizontal_progress(cuts, 0, Seq::new(64, |_: int| 0u64), boundaries),
{
    assert forall|x: u8| x < 64 implies (!#[trigger] bit64(0, x)) by {
        assert((0u64 >> x) & 1 == 0) by (bit_vector);
    }
}

pub(super) proof fn horizontal_step(
    cuts: Seq<HorizontalCut>,
    count: int,
    before: Seq<u64>,
    after: Seq<u64>,
    old_boundaries: u64,
    boundaries: u64,
    range: u64,
)
    requires
        horizontal_progress(cuts, count, before, old_boundaries),
        count < cuts.len(),
        valid(cuts[count]),
        crate::geometry::cell_bits(cuts[count].start, cuts[count].end, range),
        after == before.update(cuts[count].line as int, before[cuts[count].line as int] | range),
        boundaries == old_boundaries | (1u64 << cuts[count].line),
    ensures
        horizontal_progress(cuts, count + 1, after, boundaries),
        forall|p: u8| bit64(old_boundaries, p) ==> #[trigger] bit64(boundaries, p),
{
    let cut = cuts[count];
    assert(valid(cut));
    let y = cut.line;
    assert(boundaries == old_boundaries | (1u64 << y) | (1u64 << y)) by (bit_vector)
        requires
            boundaries == old_boundaries | (1u64 << y),
    ;
    marked(old_boundaries, boundaries, cut.line, cut.line);
    assert forall|row: int, x: u8| 0 <= row < 64 && x < 64 implies (#[trigger] bit64(after[row], x)
        <==> horizontal_active(cuts, count + 1, row, x)) by {
        let previous = before[row];
        if row == cut.line {
            assert(bit64(previous | range, x) <==> bit64(previous, x) || bit64(range, x))
                by (bit_vector);
        }
        if horizontal_active(cuts, count + 1, row, x) {
            let i = choose|i: int|
                0 <= i < count + 1 && #[trigger] cuts[i].line == row && cuts[i].start <= x
                    < cuts[i].end;
            if i < count {
                assert(horizontal_active(cuts, count, row, x));
            }
        }
        if horizontal_active(cuts, count, row, x) {
            let i = choose|i: int|
                0 <= i < count && #[trigger] cuts[i].line == row && cuts[i].start <= x
                    < cuts[i].end;
            assert(horizontal_active(cuts, count + 1, row, x));
        }
        if row == cut.line && cut.start <= x < cut.end {
            assert(horizontal_active(cuts, count + 1, row, x));
        }
    }
}

pub(super) proof fn vertical_marks_preserved(
    cuts: Seq<VerticalCut>,
    count: int,
    before: u64,
    after: u64,
)
    requires
        0 <= count <= cuts.len(),
        vertical_marked(cuts, count, before),
        forall|p: u8| bit64(before, p) ==> #[trigger] bit64(after, p),
    ensures
        vertical_marked(cuts, count, after),
{
    assert forall|i: int| 0 <= i < count implies #[trigger] bit64(after, cuts[i].start) && bit64(
        after,
        cuts[i].end,
    ) by {
        assert(bit64(before, cuts[i].start));
        assert(bit64(before, cuts[i].end));
    }
}

} // verus!
}

#[cfg(verus_only)]
mod proof {
    //! 轴区间有效范围、像素展开及构建阶段共用关系。

    use super::{AxisIntervals, Interval, IntervalBucket, LineRange, QuadLeaf64, SparseQuadError};
    use vstd::prelude::*;

    verus! {

pub(super) open spec fn leaf_valid(leaf: QuadLeaf64) -> bool {
    let size = crate::geometry::side(leaf.lod);
    leaf.lod <= 6 && leaf.u % size == 0 && leaf.v % size == 0 && leaf.u as int + size <= 64
        && leaf.v as int + size <= 64
}

pub(super) open spec fn leaf_checked(
    leaf: QuadLeaf64,
    result: Result<u8, SparseQuadError>,
) -> bool {
    let size = crate::geometry::side(leaf.lod);
    let aligned = leaf.u % size == 0 && leaf.v % size == 0;
    let inside = leaf.u as int + size <= 64 && leaf.v as int + size <= 64;
    match result {
        Ok(actual) => leaf_valid(leaf) && actual == size,
        Err(SparseQuadError::LodOutOfRange) => leaf.lod > 6,
        Err(SparseQuadError::Misaligned) => leaf.lod <= 6 && !aligned,
        Err(SparseQuadError::OutOfBounds) => leaf.lod <= 6 && aligned && !inside,
        _ => false,
    }
}

pub(super) open spec fn interval_valid(interval: Interval) -> bool {
    interval.value != 0 && interval.start < interval.end <= 64
}

pub(super) open spec fn bit(mask: u64, p: u64) -> bool {
    (mask >> p) & 1 == 1
}

impl IntervalBucket {
    pub(super) open spec fn valid(&self) -> bool {
        forall|p: u64|
            p < 64 && #[trigger] bit(self.starts, p) ==> self.items@[p as int].start == p
                && interval_valid(self.items@[p as int])
    }

    pub(super) open spec fn disjoint(&self) -> bool {
        self.valid() && forall|p: u64, q: u64|
            p < q < 64 && #[trigger] bit(self.starts, p) && #[trigger] bit(self.starts, q)
                ==> self.items@[p as int].end <= q
    }
}

pub(super) open spec fn masked_value(items: Seq<Interval>, mask: u64, position: int) -> u16 {
    if exists|p: u64|
        p < 64 && #[trigger] bit(mask, p) && items[p as int].start <= position
            < items[p as int].end {
        let p = choose|p: u64|
            p < 64 && #[trigger] bit(mask, p) && items[p as int].start <= position
                < items[p as int].end;
        items[p as int].value
    } else {
        0
    }
}

pub(super) open spec fn bucket_value(bucket: &IntervalBucket, position: int) -> u16 {
    masked_value(bucket.items@, bucket.starts, position)
}

pub(super) proof fn masked_at(bucket: &IntervalBucket, mask: u64, p: u64, position: int)
    requires
        bucket.disjoint(),
        mask & !bucket.starts == 0,
        p < 64,
        bit(mask, p),
        bucket.items@[p as int].start <= position < bucket.items@[p as int].end,
    ensures
        masked_value(bucket.items@, mask, position) == bucket.items@[p as int].value,
{
    let original = bucket.starts;
    assert(bit(original, p)) by (bit_vector)
        requires
            mask & !original == 0,
            (mask >> p) & 1 == 1,
    ;
    let q = choose|q: u64|
        q < 64 && #[trigger] bit(mask, q) && bucket.items@[q as int].start <= position
            < bucket.items@[q as int].end;
    assert(bit(original, q)) by (bit_vector)
        requires
            mask & !original == 0,
            (mask >> q) & 1 == 1,
    ;
    if p < q {
        assert(bucket.items@[p as int].end <= q);
    } else if q < p {
        assert(bucket.items@[q as int].end <= p);
    }
    assert(p == q);
}

pub(super) proof fn masked_insert(bucket: &IntervalBucket, mask: u64, p: u64, position: int)
    requires
        bucket.disjoint(),
        mask & !bucket.starts == 0,
        p < 64,
        bit(bucket.starts, p),
    ensures
        masked_value(bucket.items@, mask | (1u64 << p), position)
            == if bucket.items@[p as int].start <= position < bucket.items@[p as int].end {
            bucket.items@[p as int].value
        } else {
            masked_value(bucket.items@, mask, position)
        },
{
    let next = mask | (1u64 << p);
    let original = bucket.starts;
    assert(next & !original == 0) by (bit_vector)
        requires
            mask & !original == 0,
            (original >> p) & 1 == 1,
            p < 64,
            next == mask | (1u64 << p),
    ;
    assert(bit(next, p)) by (bit_vector)
        requires
            p < 64,
            next == mask | (1u64 << p),
    ;
    if bucket.items@[p as int].start <= position < bucket.items@[p as int].end {
        masked_at(bucket, next, p, position);
    } else if exists|q: u64|
        q < 64 && #[trigger] bit(mask, q) && bucket.items@[q as int].start <= position
            < bucket.items@[q as int].end {
        let q = choose|q: u64|
            q < 64 && #[trigger] bit(mask, q) && bucket.items@[q as int].start <= position
                < bucket.items@[q as int].end;
        assert(bit(next, q)) by (bit_vector)
            requires
                (mask >> q) & 1 == 1,
                next == mask | (1u64 << p),
        ;
        masked_at(bucket, mask, q, position);
        masked_at(bucket, next, q, position);
    } else {
        assert forall|q: u64| q < 64 && #[trigger] bit(next, q) implies !(
        bucket.items@[q as int].start <= position < bucket.items@[q as int].end) by {
            assert(bit(mask, q) || q == p) by (bit_vector)
                requires
                    (next >> q) & 1 == 1,
                    next == mask | (1u64 << p),
                    q < 64,
                    p < 64,
            ;
        }
    }
}

pub(super) proof fn lowest(mask: u64)
    ensures
        vstd::std_specs::bits::u64_trailing_zeros(mask) <= 64,
        mask != 0 ==> vstd::std_specs::bits::u64_trailing_zeros(mask) < 64,
{
    vstd::std_specs::bits::axiom_u64_trailing_zeros(mask);
}

pub(super) proof fn cleared_lowest(mask: u64, slot: u64, next: u64)
    requires
        mask != 0,
        slot == vstd::std_specs::bits::u64_trailing_zeros(mask),
        next == mask & ((mask - 1) as u64),
    ensures
        next < mask,
        slot < 64,
        bit(mask, slot),
        forall|p: u64| p < 64 ==> (#[trigger] bit(next, p) <==> bit(mask, p) && p != slot),
        forall|p: u64| p < 64 && #[trigger] bit(next, p) ==> slot < p,
{
    vstd::std_specs::bits::axiom_u64_trailing_zeros(mask);
    assert(next < mask) by (bit_vector)
        requires
            mask != 0,
            next == mask & ((mask - 1) as u64),
    ;
    assert forall|p: u64| p < 64 implies #[trigger] bit(next, p) <==> bit(mask, p) && p != slot by {
        if p < slot {
            assert(!bit(mask, p));
            assert(!bit(next, p)) by (bit_vector)
                requires
                    next == mask & ((mask - 1) as u64),
                    (mask >> p) & 1 == 0,
            ;
        } else {
            assert(bit(next, p) <==> bit(mask, p) && p != slot) by (bit_vector)
                requires
                    next == mask & ((mask - 1) as u64),
                    slot <= p < 64,
                    (mask >> slot) & 1 == 1,
                    mask << ((64 - slot) as u64) == 0,
            ;
        }
    }
    assert forall|p: u64| p < 64 && #[trigger] bit(next, p) implies slot < p by {
        if p < slot {
            assert(!bit(mask, p));
        }
    }
}

pub(super) open spec fn bucket_progress(
    bucket: &IntervalBucket,
    line: Seq<Interval>,
    remaining: u64,
) -> bool {
    bucket.disjoint() && remaining & !bucket.starts == 0 && line_valid(line) && line.len()
        <= vstd::std_specs::bits::u64_trailing_zeros(remaining) && (forall|q: u64, i: int|
        q < 64 && #[trigger] bit(remaining, q) && 0 <= i < line.len() ==> #[trigger] line[i].end
            <= q) && (forall|p: int|
        0 <= p < 64 ==> #[trigger] line_value(line, p) == masked_value(
            bucket.items@,
            bucket.starts & !remaining,
            p,
        ))
}

pub(super) proof fn bucket_started(bucket: &IntervalBucket)
    requires
        bucket.disjoint(),
    ensures
        bucket_progress(bucket, Seq::empty(), bucket.starts),
{
    lowest(bucket.starts);
    let starts = bucket.starts;
    assert(starts & !starts == 0) by (bit_vector);
    assert forall|p: int| 0 <= p < 64 implies #[trigger] line_value(Seq::empty(), p)
        == masked_value(bucket.items@, 0, p) by {
        assert forall|q: u64| q < 64 implies !#[trigger] bit(0, q) by {
            assert((0u64 >> q) & 1 == 0) by (bit_vector);
        }
    }
}

pub(super) proof fn bucket_next(
    bucket: &IntervalBucket,
    line: Seq<Interval>,
    remaining: u64,
    slot: u64,
    next: u64,
)
    requires
        bucket_progress(bucket, line, remaining),
        remaining != 0,
        slot == vstd::std_specs::bits::u64_trailing_zeros(remaining),
        next == remaining & ((remaining - 1) as u64),
    ensures
        appendable(line, bucket.items@[slot as int]),
        bucket_progress(bucket, merged(line, bucket.items@[slot as int]), next),
        merged(line, bucket.items@[slot as int]).len() <= line.len() + 1,
        next < remaining,
{
    cleared_lowest(remaining, slot, next);
    lowest(next);
    let original = bucket.starts;
    assert(bit(original, slot)) by (bit_vector)
        requires
            remaining & !original == 0,
            (remaining >> slot) & 1 == 1,
    ;
    assert(appendable(line, bucket.items@[slot as int]));
    let interval = bucket.items@[slot as int];
    merge_properties(line, interval);
    let result = merged(line, interval);
    if next != 0 {
        vstd::std_specs::bits::axiom_u64_trailing_zeros(next);
        let q = vstd::std_specs::bits::u64_trailing_zeros(next) as u64;
        assert(bit(next, q));
        assert(slot < q);
    }
    assert(result.len() <= vstd::std_specs::bits::u64_trailing_zeros(next));
    assert(next & !original == 0) by (bit_vector)
        requires
            remaining & !original == 0,
            next == remaining & ((remaining - 1) as u64),
    ;
    assert forall|q: u64, i: int|
        q < 64 && #[trigger] bit(next, q) && 0 <= i < result.len() implies #[trigger] result[i].end
        <= q by {
        assert(slot < q);
        assert(bit(original, q)) by (bit_vector)
            requires
                next & !original == 0,
                (next >> q) & 1 == 1,
        ;
        assert(interval.end <= q);
    }
    let seen = original & !remaining;
    assert(seen & !original == 0) by (bit_vector)
        requires
            seen == original & !remaining,
    ;
    assert(original & !next == seen | (1u64 << slot)) by (bit_vector)
        requires
            remaining & !original == 0,
            next == remaining & ((remaining - 1) as u64),
            slot < 64,
            (remaining >> slot) & 1 == 1,
            remaining << ((64 - slot) as u64) == 0,
            seen == original & !remaining,
    ;
    assert forall|p: int| 0 <= p < 64 implies #[trigger] line_value(result, p) == masked_value(
        bucket.items@,
        original & !next,
        p,
    ) by {
        masked_insert(bucket, seen, slot, p);
    }
}

pub(super) proof fn bucket_empty(bucket: &IntervalBucket)
    requires
        bucket.starts == 0,
    ensures
        bucket.valid(),
{
    assert forall|p: u64| p < 64 implies !#[trigger] bit(0, p) by {
        assert((0u64 >> p) & 1 == 0) by (bit_vector);
    }
}

pub(super) proof fn bucket_items_frame(
    before: Seq<IntervalBucket>,
    after: Seq<IntervalBucket>,
    index: usize,
)
    requires
        before.len() == 64,
        after.len() == 64,
        index < 64,
        after[index as int].items@ == before[index as int].items@,
        forall|i: int| 0 <= i < 64 && i != index ==> #[trigger] after[i] == before[i],
    ensures
        forall|i: int| 0 <= i < 64 ==> #[trigger] after[i].items@ == before[i].items@,
{
    assert forall|i: int| 0 <= i < 64 implies #[trigger] after[i].items@ == before[i].items@ by {
        if i != index {
            assert(after[i] == before[i]);
        }
    }
}

pub(super) proof fn bucket_insert(
    items: Seq<Interval>,
    starts: u64,
    interval: Interval,
    after: &IntervalBucket,
)
    requires
        items.len() == 64,
        interval_valid(interval),
        forall|p: u64|
            p < 64 && #[trigger] bit(starts, p) ==> items[p as int].start == p && interval_valid(
                items[p as int],
            ),
        after.items@ == items.update(interval.start as int, interval),
        after.starts == starts | (1u64 << interval.start as u64),
    ensures
        after.valid(),
{
    let slot = interval.start as u64;
    let next = after.starts;
    assert forall|p: u64|
        p < 64 && #[trigger] bit(after.starts, p) implies after.items@[p as int].start == p
        && interval_valid(after.items@[p as int]) by {
        assert(bit(next, p) <==> bit(starts, p) || p == slot) by (bit_vector)
            requires
                p < 64,
                slot < 64,
                next == starts | (1u64 << slot),
        ;
        if p != slot {
            assert(bit(starts, p));
            assert(after.items@[p as int] == items[p as int]);
        }
    }
}

pub(super) open spec fn line_valid(items: Seq<Interval>) -> bool {
    (forall|i: int| 0 <= i < items.len() ==> #[trigger] interval_valid(items[i])) && (forall|
        i: int,
        j: int,
    |
        0 <= i < j < items.len() ==> #[trigger] items[i].end <= #[trigger] items[j].start && (
        items[i].end == items[j].start ==> items[i].value != items[j].value))
}

pub(super) open spec fn appendable(items: Seq<Interval>, interval: Interval) -> bool {
    line_valid(items) && interval_valid(interval) && forall|i: int|
        0 <= i < items.len() ==> #[trigger] items[i].end <= interval.start
}

pub(super) open spec fn merged(items: Seq<Interval>, interval: Interval) -> Seq<Interval> {
    if items.len() > 0 && items.last().value == interval.value && items.last().end
        == interval.start {
        items.drop_last().push(
            Interval { start: items.last().start, end: interval.end, value: interval.value },
        )
    } else {
        items.push(interval)
    }
}

pub(super) proof fn merge_shape(items: Seq<Interval>, interval: Interval)
    requires
        appendable(items, interval),
    ensures
        line_valid(merged(items, interval)),
        items.len() <= merged(items, interval).len() <= items.len() + 1,
        forall|i: int|
            0 <= i < merged(items, interval).len() ==> #[trigger] merged(items, interval)[i].end
                <= interval.end,
{
    let result = merged(items, interval);
    let join = items.len() > 0 && items.last().value == interval.value && items.last().end
        == interval.start;
    if items.len() > 0 {
        assert(items.last() == items[items.len() - 1]);
        assert(interval_valid(items[items.len() - 1]));
    }
    let prefix = if join {
        items.drop_last()
    } else {
        items
    };
    let tail = if join {
        Interval { start: items.last().start, end: interval.end, value: interval.value }
    } else {
        interval
    };
    assert(result == prefix.push(tail));
    assert forall|i: int| 0 <= i < result.len() implies #[trigger] interval_valid(result[i]) by {
        if i < prefix.len() {
            assert(result[i] == items[i]);
        }
    }
    assert forall|i: int, j: int| 0 <= i < j < result.len() implies #[trigger] result[i].end
        <= #[trigger] result[j].start && (result[i].end == result[j].start ==> result[i].value
        != result[j].value) by {
        if j < prefix.len() {
            assert(result[j] == items[j]);
        } else if join {
            assert(j == items.len() - 1);
        } else if items[i].end == interval.start && items[i].value == interval.value {
            if i < items.len() - 1 {
                assert(items[i].end <= items[items.len() - 1].start);
                assert(items[i].end <= items.last().start < items.last().end <= interval.start);
            }
        }
    }
    assert(line_valid(result));
    assert forall|i: int| 0 <= i < result.len() implies #[trigger] result[i].end
        <= interval.end by {
        if i < prefix.len() {
            assert(result[i] == items[i]);
        }
    }
}

pub(super) proof fn merge_value(items: Seq<Interval>, interval: Interval, p: int)
    requires
        appendable(items, interval),
        0 <= p < 64,
    ensures
        line_value(merged(items, interval), p) == if interval.start <= p < interval.end {
            interval.value
        } else {
            line_value(items, p)
        },
{
    merge_shape(items, interval);
    let result = merged(items, interval);
    let join = items.len() > 0 && items.last().value == interval.value && items.last().end
        == interval.start;
    let prefix = if join {
        items.drop_last()
    } else {
        items
    };
    let tail = if join {
        Interval { start: items.last().start, end: interval.end, value: interval.value }
    } else {
        interval
    };
    assert(result == prefix.push(tail));
    if join {
        assert(interval_valid(items[items.len() - 1]));
    }
    assert(tail.start <= interval.start);

    if tail.start <= p < tail.end {
        value_at(result, p, result.len() - 1);
        if !(interval.start <= p < interval.end) {
            assert(join);
            value_at(items, p, items.len() - 1);
        }
        assert(line_value(result, p) == if interval.start <= p < interval.end {
            interval.value
        } else {
            line_value(items, p)
        });
    } else if exists|i: int| 0 <= i < items.len() && #[trigger] items[i].start <= p < items[i].end {
        let i = choose|i: int|
            0 <= i < items.len() && #[trigger] items[i].start <= p < items[i].end;
        assert(i < prefix.len());
        assert(result[i] == items[i]);
        value_at(items, p, i);
        value_at(result, p, i);
        assert(p < interval.start);
        assert(line_value(result, p) == line_value(items, p));
    } else {
        assert forall|i: int| 0 <= i < result.len() implies !(#[trigger] result[i].start <= p
            < result[i].end) by {
            if i < prefix.len() {
                assert(result[i] == items[i]);
            }
        }
        assert(!(interval.start <= p < interval.end));
        assert(line_value(items, p) == 0);
        assert(line_value(result, p) == 0);
    }
}

pub(super) proof fn merge_properties(items: Seq<Interval>, interval: Interval)
    requires
        appendable(items, interval),
    ensures
        line_valid(merged(items, interval)),
        items.len() <= merged(items, interval).len() <= items.len() + 1,
        forall|p: int|
            0 <= p < 64 ==> #[trigger] line_value(merged(items, interval), p) == if interval.start
                <= p < interval.end {
                interval.value
            } else {
                line_value(items, p)
            },
        forall|i: int|
            0 <= i < merged(items, interval).len() ==> #[trigger] merged(items, interval)[i].end
                <= interval.end,
{
    merge_shape(items, interval);
    assert forall|p: int| 0 <= p < 64 implies #[trigger] line_value(merged(items, interval), p)
        == if interval.start <= p < interval.end {
        interval.value
    } else {
        line_value(items, p)
    } by {
        merge_value(items, interval, p);
    }
}

pub(super) open spec fn line_value(items: Seq<Interval>, position: int) -> u16 {
    if exists|i: int| 0 <= i < items.len() && #[trigger] items[i].start <= position < items[i].end {
        let i = choose|i: int|
            0 <= i < items.len() && #[trigger] items[i].start <= position < items[i].end;
        items[i].value
    } else {
        0
    }
}

impl AxisIntervals {
    #[verifier::type_invariant]
    pub(super) open spec fn type_invariant(&self) -> bool {
        self.valid()
    }

    pub(super) proof fn establish(tracked value: &Self)
        ensures
            value.valid(),
    {
        use_type_invariant(value);
    }

    pub(super) open spec fn valid(&self) -> bool {
        self.lines.valid() && self.intervals.valid() && self.lines@.len() <= 64 && (forall|i: int|
            0 <= i < self.lines@.len() ==> self.range_valid(#[trigger] self.lines@[i]))
    }

    pub(super) open spec fn range_valid(&self, range: LineRange) -> bool {
        range.start <= range.end <= self.intervals@.len() && line_valid(
            self.intervals@.subrange(range.start as int, range.end as int),
        )
    }

    pub(super) open spec fn line_spec(&self, line: int) -> Seq<Interval> {
        self.intervals@.subrange(self.lines@[line].start as int, self.lines@[line].end as int)
    }

    pub(super) open spec fn boundaries_complete(&self) -> bool {
        forall|line: u64|
            0 < line < 64 && !#[trigger] bit(self.boundaries, line) ==> self.line_spec(line as int)
                == self.line_spec(line as int - 1)
    }

    pub(super) open spec fn labels(&self) -> Seq<u16> {
        Seq::new(4096, |p: int| line_value(self.line_spec(p / 64), p % 64))
    }

    /// 所有线引用最大非零 runs，且展开等于同一行主序像素视图。
    pub(super) open spec fn represents(&self, labels: Seq<u16>, columns: bool) -> bool {
        self.valid() && labels.len() == 4096 && self.lines@.len() == 64 && (forall|
            line: int,
            p: int,
        |
            0 <= line < 64 && 0 <= p < 64 ==> #[trigger] line_value(self.line_spec(line), p)
                == labels[if columns {
                p * 64 + line
            } else {
                line * 64 + p
            }])
    }
}

pub(super) proof fn prefix_ranges(
    lines: Seq<LineRange>,
    before: Seq<Interval>,
    after: Seq<Interval>,
)
    requires
        before.len() <= after.len(),
        after.take(before.len() as int) == before,
        forall|i: int|
            0 <= i < lines.len() ==> #[trigger] lines[i].start <= lines[i].end <= before.len()
                && line_valid(before.subrange(lines[i].start as int, lines[i].end as int)),
    ensures
        forall|i: int|
            0 <= i < lines.len() ==> #[trigger] line_valid(
                after.subrange(lines[i].start as int, lines[i].end as int),
            ),
        forall|i: int|
            0 <= i < lines.len() ==> #[trigger] after.subrange(
                lines[i].start as int,
                lines[i].end as int,
            ) == before.subrange(lines[i].start as int, lines[i].end as int),
{
    assert forall|i: int| 0 <= i < lines.len() implies #[trigger] line_valid(
        after.subrange(lines[i].start as int, lines[i].end as int),
    ) by {
        assert(after.subrange(lines[i].start as int, lines[i].end as int) =~= before.subrange(
            lines[i].start as int,
            lines[i].end as int,
        ));
    }
}

pub(super) proof fn keep_published(axis: &AxisIntervals, before: &AxisIntervals)
    requires
        before.valid(),
        axis.lines.valid(),
        axis.intervals.valid(),
        axis.lines@ == before.lines@,
        before.intervals@.len() <= axis.intervals@.len(),
        axis.intervals@.take(before.intervals@.len() as int) == before.intervals@,
    ensures
        axis.valid(),
{
    prefix_ranges(before.lines@, before.intervals@, axis.intervals@);
    assert forall|i: int| 0 <= i < axis.lines@.len() implies axis.range_valid(
        #[trigger] axis.lines@[i],
    ) by {
        let range = axis.lines@[i];
        assert(before.range_valid(range));
    }
}

pub(super) proof fn keep_prefix(axis: &AxisIntervals, before: &AxisIntervals, prefix: usize)
    requires
        before.valid(),
        axis.lines.valid(),
        axis.intervals.valid(),
        axis.lines@ == before.lines@,
        prefix <= before.intervals@.len(),
        prefix <= axis.intervals@.len(),
        axis.intervals@.take(prefix as int) == before.intervals@.take(prefix as int),
        forall|i: int| 0 <= i < before.lines@.len() ==> #[trigger] before.lines@[i].end <= prefix,
    ensures
        axis.valid(),
{
    assert forall|i: int| 0 <= i < axis.lines@.len() implies axis.range_valid(
        #[trigger] axis.lines@[i],
    ) by {
        let range = axis.lines@[i];
        assert(before.range_valid(range));
        assert(before.lines@[i].end <= prefix);
        assert forall|p: int| range.start <= p < range.end implies #[trigger] axis.intervals@[p]
            == before.intervals@[p] by {
            assert(axis.intervals@.take(prefix as int)[p] == axis.intervals@[p]);
            assert(before.intervals@.take(prefix as int)[p] == before.intervals@[p]);
        }
        assert(axis.intervals@.subrange(range.start as int, range.end as int)
            =~= before.intervals@.subrange(range.start as int, range.end as int));
    }
}

pub(super) proof fn prefix_preserves_owner(before: &AxisIntervals, prefix: usize)
    requires
        before.valid(),
        prefix <= before.intervals@.len(),
        forall|i: int| 0 <= i < before.lines@.len() ==> #[trigger] before.lines@[i].end <= prefix,
    ensures
        forall|after: AxisIntervals|
            #![trigger after.valid()]
            after.lines == before.lines && after.intervals.valid() && prefix
                <= after.intervals@.len() && after.intervals@.take(prefix as int)
                == before.intervals@.take(prefix as int) ==> after.valid(),
        forall|after: Seq<Interval>, i: int|
            #![trigger line_valid(after.subrange(before.lines@[i].start as int, before.lines@[i].end as int))]
            prefix <= after.len() && after.take(prefix as int) == before.intervals@.take(
                prefix as int,
            ) && 0 <= i < before.lines@.len() ==> line_valid(
                after.subrange(before.lines@[i].start as int, before.lines@[i].end as int),
            ),
{
    assert forall|after: AxisIntervals|
        #![trigger after.valid()]
        after.lines == before.lines && after.intervals.valid() && prefix <= after.intervals@.len()
            && after.intervals@.take(prefix as int) == before.intervals@.take(
            prefix as int,
        ) implies after.valid() by {
        keep_prefix(&after, before, prefix);
    }
    assert forall|after: Seq<Interval>, i: int|
        #![trigger line_valid(after.subrange(before.lines@[i].start as int, before.lines@[i].end as int))]
        prefix <= after.len() && after.take(prefix as int) == before.intervals@.take(prefix as int)
            && 0 <= i < before.lines@.len() implies line_valid(
        after.subrange(before.lines@[i].start as int, before.lines@[i].end as int),
    ) by {
        let range = before.lines@[i];
        assert(before.range_valid(range));
        assert(before.lines@[i].end <= prefix);
        assert forall|p: int| range.start <= p < range.end implies #[trigger] after[p]
            == before.intervals@[p] by {
            assert(after.take(prefix as int)[p] == after[p]);
            assert(before.intervals@.take(prefix as int)[p] == before.intervals@[p]);
        }
        assert(after.subrange(range.start as int, range.end as int) =~= before.intervals@.subrange(
            range.start as int,
            range.end as int,
        ));
    }
}

pub(super) proof fn publication_preserves_owner(
    before: &AxisIntervals,
    index: usize,
    range: LineRange,
)
    requires
        before.valid(),
        index < before.lines@.len(),
        before.range_valid(range),
    ensures
        forall|after: AxisIntervals|
            #![trigger after.valid()]
            after.lines.valid() && after.lines@ == before.lines@.update(index as int, range)
                && after.intervals == before.intervals ==> after.valid(),
        forall|lines: Seq<LineRange>, i: int|
            #![trigger line_valid(before.intervals@.subrange(lines[i].start as int, lines[i].end as int))]
            lines == before.lines@.update(index as int, range) && 0 <= i < lines.len()
                ==> line_valid(
                before.intervals@.subrange(lines[i].start as int, lines[i].end as int),
            ),
{
    assert forall|after: AxisIntervals|
        #![trigger after.valid()]
        after.lines.valid() && after.lines@ == before.lines@.update(index as int, range)
            && after.intervals == before.intervals implies after.valid() by {
        assert forall|i: int| 0 <= i < after.lines@.len() implies after.range_valid(
            #[trigger] after.lines@[i],
        ) by {
            if i != index {
                assert(after.lines@[i] == before.lines@[i]);
                assert(before.range_valid(before.lines@[i]));
            }
        }
    }
    assert forall|lines: Seq<LineRange>, i: int|
        #![trigger line_valid(before.intervals@.subrange(lines[i].start as int, lines[i].end as int))]
        lines == before.lines@.update(index as int, range) && 0 <= i
            < lines.len() implies line_valid(
        before.intervals@.subrange(lines[i].start as int, lines[i].end as int),
    ) by {
        if i == index {
            assert(lines[i] == range);
        } else {
            assert(lines[i] == before.lines@[i]);
            assert(before.range_valid(before.lines@[i]));
        }
    }
}

pub(super) proof fn append_preserves_owner(before: &AxisIntervals, interval: Interval)
    requires
        before.valid(),
    ensures
        forall|after: AxisIntervals|
            #![trigger after.valid()]
            after.lines == before.lines && after.intervals.valid() && after.intervals@
                == before.intervals@.push(interval) ==> after.valid(),
        forall|after: Seq<Interval>, i: int|
            #![trigger line_valid(after.subrange(before.lines@[i].start as int, before.lines@[i].end as int))]
            after == before.intervals@.push(interval) && 0 <= i < before.lines@.len()
                ==> line_valid(
                after.subrange(before.lines@[i].start as int, before.lines@[i].end as int),
            ),
{
    assert forall|after: AxisIntervals|
        #![trigger after.valid()]
        after.lines == before.lines && after.intervals.valid() && after.intervals@
            == before.intervals@.push(interval) implies after.valid() by {
        assert(after.intervals@.take(before.intervals@.len() as int) =~= before.intervals@);
        keep_published(&after, before);
    }
    assert forall|after: Seq<Interval>, i: int|
        #![trigger line_valid(after.subrange(before.lines@[i].start as int, before.lines@[i].end as int))]
        after == before.intervals@.push(interval) && 0 <= i
            < before.lines@.len() implies line_valid(
        after.subrange(before.lines@[i].start as int, before.lines@[i].end as int),
    ) by {
        let range = before.lines@[i];
        assert(before.range_valid(range));
        assert(after.subrange(range.start as int, range.end as int) =~= before.intervals@.subrange(
            range.start as int,
            range.end as int,
        ));
    }
}

pub(super) proof fn slot_preserves_owner(before: &AxisIntervals, index: usize)
    requires
        before.valid(),
        index < before.intervals@.len(),
        forall|i: int| 0 <= i < before.lines@.len() ==> #[trigger] before.lines@[i].end <= index,
    ensures
        forall|after: AxisIntervals|
            #![trigger after.valid()]
            after.lines == before.lines && after.intervals.valid() && index < after.intervals@.len()
                && after.intervals@ == before.intervals@.update(
                index as int,
                after.intervals@[index as int],
            ) ==> after.valid(),
        forall|after: Seq<Interval>, i: int|
            #![trigger line_valid(after.subrange(before.lines@[i].start as int, before.lines@[i].end as int))]
            index < after.len() && after == before.intervals@.update(
                index as int,
                after[index as int],
            ) && 0 <= i < before.lines@.len() ==> line_valid(
                after.subrange(before.lines@[i].start as int, before.lines@[i].end as int),
            ),
{
    assert forall|after: AxisIntervals|
        #![trigger after.valid()]
        after.lines == before.lines && after.intervals.valid() && index < after.intervals@.len()
            && after.intervals@ == before.intervals@.update(
            index as int,
            after.intervals@[index as int],
        ) implies after.valid() by {
        assert(after.intervals@.take(index as int) =~= before.intervals@.take(index as int));
        keep_prefix(&after, before, index);
    }
    assert forall|after: Seq<Interval>, i: int|
        #![trigger line_valid(after.subrange(before.lines@[i].start as int, before.lines@[i].end as int))]
        index < after.len() && after == before.intervals@.update(index as int, after[index as int])
            && 0 <= i < before.lines@.len() implies line_valid(
        after.subrange(before.lines@[i].start as int, before.lines@[i].end as int),
    ) by {
        let range = before.lines@[i];
        assert(before.range_valid(range));
        assert(before.lines@[i].end <= index);
        assert(after.subrange(range.start as int, range.end as int) =~= before.intervals@.subrange(
            range.start as int,
            range.end as int,
        ));
    }
}

pub(super) proof fn complete_step_finished(
    buckets: Seq<IntervalBucket>,
    before: &AxisIntervals,
    after: &AxisIntervals,
    line: usize,
    range: LineRange,
    previous: LineRange,
    new_line: Seq<Interval>,
)
    requires
        complete_progress(buckets, before, line as int),
        line < 64,
        after.valid(),
        after.lines@.len() == 64,
        before.intervals@.len() <= after.intervals@.len() <= before.intervals@.len() + 64,
        after.intervals@.take(before.intervals@.len() as int) == before.intervals@,
        after.lines@ == before.lines@.update(line as int, range),
        after.line_spec(line as int) == new_line,
        forall|p: int|
            0 <= p < 64 ==> #[trigger] line_value(new_line, p) == bucket_value(
                &buckets[line as int],
                p,
            ),
        after.boundaries == before.boundaries || after.boundaries == before.boundaries | (1u64
            << line),
        !bit(after.boundaries, line as u64) ==> range == previous,
        line > 0 ==> previous == before.lines@[line as int - 1],
    ensures
        complete_progress(buckets, after, line as int + 1),
{
    prefix_ranges(before.lines@, before.intervals@, after.intervals@);
    assert forall|i: int, p: int| 0 <= i <= line && 0 <= p < 64 implies #[trigger] line_value(
        after.line_spec(i),
        p,
    ) == bucket_value(&buckets[i], p) by {
        if i == line {
            assert(after.line_spec(i) == new_line);
        } else {
            let old_range = before.lines@[i];
            assert(after.lines@[i] == old_range);
            assert(after.line_spec(i) == before.line_spec(i));
        }
    }
    boundary_kept(before.boundaries, after.boundaries, line as u64);
    assert forall|i: u64|
        0 < i <= line && !#[trigger] bit(after.boundaries, i) implies after.line_spec(i as int)
        == after.line_spec(i as int - 1) by {
        if i == line {
            assert(range == previous);
            assert(after.line_spec(i as int - 1) == before.line_spec(i as int - 1));
        } else {
            assert(!bit(before.boundaries, i));
            assert(after.line_spec(i as int) == before.line_spec(i as int));
            assert(after.line_spec(i as int - 1) == before.line_spec(i as int - 1));
        }
    }
}

pub(super) open spec fn complete_progress(
    buckets: Seq<IntervalBucket>,
    axis: &AxisIntervals,
    line: int,
) -> bool {
    buckets.len() == 64 && 0 <= line <= 64 && axis.valid() && axis.lines@.len() == 64
        && axis.intervals@.len() <= line * 64 && (forall|i: int, p: int|
        0 <= i < line && 0 <= p < 64 ==> #[trigger] line_value(axis.line_spec(i), p)
            == bucket_value(&buckets[i], p)) && (forall|i: u64|
        0 < i < line && !#[trigger] bit(axis.boundaries, i) ==> axis.line_spec(i as int)
            == axis.line_spec(i as int - 1))
}

pub(super) proof fn complete_started(buckets: Seq<IntervalBucket>, axis: &AxisIntervals)
    requires
        buckets.len() == 64,
        axis.valid(),
        axis.lines@.len() == 64,
        axis.intervals@.len() == 0,
    ensures
        complete_progress(buckets, axis, 0),
{
}

pub(super) proof fn boundary_kept(before: u64, after: u64, line: u64)
    requires
        line < 64,
        after == before || after == before | (1u64 << line),
    ensures
        forall|i: u64| i < line ==> (#[trigger] bit(before, i) <==> bit(after, i)),
        after == before | (1u64 << line) ==> bit(after, line),
{
    assert(after == before | (1u64 << line) ==> bit(after, line)) by (bit_vector)
        requires
            line < 64,
    ;
    assert forall|i: u64| i < line implies (#[trigger] bit(before, i) <==> bit(after, i)) by {
        assert(bit(before, i) <==> bit(after, i)) by (bit_vector)
            requires
                i < line < 64,
                after == before || after == before | (1u64 << line),
        ;
    }
}

pub(super) proof fn empty_line()
    ensures
        line_valid(Seq::<Interval>::empty()),
{
}

pub(super) proof fn empty_axis(axis: &AxisIntervals)
    requires
        axis.lines.valid(),
        axis.intervals.valid(),
        axis.lines@.len() == 0,
    ensures
        axis.valid(),
{
}

pub(super) proof fn cleared_axis(axis: &AxisIntervals)
    requires
        axis.lines.valid(),
        axis.intervals.valid(),
        axis.intervals@.len() == 0,
        axis.lines@ == Seq::new(64, |_: int| LineRange { start: 0, end: 0 }),
    ensures
        axis.valid(),
        axis.lines@.len() == 64,
{
    empty_line();
    assert forall|i: int| 0 <= i < axis.lines@.len() implies axis.range_valid(
        #[trigger] axis.lines@[i],
    ) by {
        assert(axis.intervals@.subrange(0, 0) =~= Seq::<Interval>::empty());
    }
}

pub(super) proof fn unique_interval(items: Seq<Interval>, position: int, i: int, j: int)
    requires
        line_valid(items),
        0 <= i < items.len(),
        0 <= j < items.len(),
        items[i].start <= position < items[i].end,
        items[j].start <= position < items[j].end,
    ensures
        i == j,
{
}

pub(super) proof fn value_at(items: Seq<Interval>, position: int, i: int)
    requires
        line_valid(items),
        0 <= i < items.len(),
        items[i].start <= position < items[i].end,
    ensures
        line_value(items, position) == items[i].value,
{
    let j = choose|j: int|
        0 <= j < items.len() && #[trigger] items[j].start <= position < items[j].end;
    unique_interval(items, position, i, j);
}

} // verus!
}

#[cfg(verus_only)]
pub(super) mod scan_proof {
    //! 实际区间/位掩码到有序行 runs；证明前缀只借用本次有效输出。

    use super::{Interval, proof as axis};
    use crate::optimal::types::{ActiveRect, Run};
    use vstd::prelude::*;

    verus! {

pub(super) open spec fn bit128(mask: u128, p: u32) -> bool {
    (mask >> p) & 1 == 1
}

pub(super) open spec fn bit64(mask: u64, p: u8) -> bool {
    (mask >> p) & 1 == 1
}

pub(super) open spec fn valid(run: Run) -> bool {
    run.value != 0 && run.x_start < run.x_end <= 64
}

pub(super) open spec fn ordered(runs: Seq<Run>) -> bool {
    (forall|i: int| 0 <= i < runs.len() ==> #[trigger] valid(runs[i])) && (forall|i: int, j: int|
        0 <= i < j < runs.len() ==> #[trigger] runs[i].x_end <= #[trigger] runs[j].x_start)
}

pub(super) open spec fn covers(run: Run, p: int) -> bool {
    run.x_start <= p < run.x_end
}

pub(super) open spec fn raw_run(line: Seq<Interval>, mask: u128, run: Run) -> bool {
    valid(run) && (axis::line_value(line, run.x_start as int - 1) != run.value || bit128(
        mask,
        run.x_start as u32,
    )) && (axis::line_value(line, run.x_end as int) != run.value || bit128(mask, run.x_end as u32))
        && (forall|p: int| covers(run, p) ==> #[trigger] axis::line_value(line, p) == run.value)
        && (forall|p: u32| run.x_start < p < run.x_end ==> !#[trigger] bit128(mask, p))
}

pub(super) open spec fn progress(
    line: Seq<Interval>,
    mask: u128,
    runs: Seq<Run>,
    end: int,
) -> bool {
    ordered(runs) && 0 <= end <= 64 && runs.len() <= end && (forall|i: int|
        0 <= i < runs.len() ==> #[trigger] raw_run(line, mask, runs[i]) && runs[i].x_end <= end)
        && (forall|p: int|
        0 <= p < end ==> (#[trigger] axis::line_value(line, p) != 0 <==> exists|i: int|
            0 <= i < runs.len() && #[trigger] covers(runs[i], p)))
}

pub(super) open spec fn remaining(original: u128, mask: u64, start: int, end: int) -> bool {
    forall|p: u64|
        p < 64 ==> (#[trigger] axis::bit(mask, p) <==> bit128(original, p as u32) && start < p
            < end)
}

pub(super) proof fn key_equal(active: ActiveRect, run: Run)
    ensures
        ((active.value as u32) | ((active.x_start as u32) << 16) | ((active.x_end as u32) << 24))
            == ((run.value as u32) | ((run.x_start as u32) << 16) | ((run.x_end as u32) << 24))
            <==> active.value == run.value && active.x_start == run.x_start && active.x_end
            == run.x_end,
{
    let av = active.value;
    let ax = active.x_start;
    let ae = active.x_end;
    let rv = run.value;
    let rx = run.x_start;
    let re = run.x_end;
    assert(((av as u32) | ((ax as u32) << 16) | ((ae as u32) << 24)) == ((rv as u32) | ((rx as u32)
        << 16) | ((re as u32) << 24)) <==> av == rv && ax == rx && ae == re) by (bit_vector);
}

pub(super) proof fn interval_boundaries(line: Seq<Interval>, i: int)
    requires
        axis::line_valid(line),
        0 <= i < line.len(),
    ensures
        axis::line_value(line, line[i].start as int - 1) != line[i].value,
        axis::line_value(line, line[i].end as int) != line[i].value,
{
    let interval = line[i];
    assert(axis::interval_valid(interval));
    if exists|j: int|
        0 <= j < line.len() && #[trigger] line[j].start <= interval.start as int - 1 < line[j].end {
        let j = choose|j: int|
            0 <= j < line.len() && #[trigger] line[j].start <= interval.start as int - 1
                < line[j].end;
        assert(axis::interval_valid(line[j]));
        axis::value_at(line, interval.start as int - 1, j);
        assert(j < i);
        assert(line[j].end == interval.start);
    }
    if exists|j: int|
        0 <= j < line.len() && #[trigger] line[j].start <= (interval.end as int) < line[j].end {
        let j = choose|j: int|
            0 <= j < line.len() && #[trigger] line[j].start <= (interval.end as int) < line[j].end;
        assert(axis::interval_valid(line[j]));
        axis::value_at(line, interval.end as int, j);
        assert(i < j);
        assert(line[j].start == interval.end);
    }
}

pub(super) proof fn piece(line: Seq<Interval>, mask: u128, i: int, start: u8, end: u8)
    requires
        axis::line_valid(line),
        0 <= i < line.len(),
        line[i].start <= start < end <= line[i].end,
        start == line[i].start || bit128(mask, start as u32),
        end == line[i].end || bit128(mask, end as u32),
        forall|p: u32| start < p < end ==> !#[trigger] bit128(mask, p),
    ensures
        raw_run(line, mask, Run { value: line[i].value, x_start: start, x_end: end }),
{
    assert(axis::interval_valid(line[i]));
    interval_boundaries(line, i);
    assert forall|p: int| start <= p < end implies #[trigger] axis::line_value(line, p)
        == line[i].value by {
        axis::value_at(line, p, i);
    }
}

pub(super) proof fn started(line: Seq<Interval>, mask: u128)
    ensures
        progress(line, mask, Seq::empty(), 0),
{
}

pub(super) proof fn advance_gap(line: Seq<Interval>, mask: u128, runs: Seq<Run>, i: int)
    requires
        axis::line_valid(line),
        0 <= i < line.len(),
        progress(
            line,
            mask,
            runs,
            if i == 0 {
                0
            } else {
                line[i - 1].end as int
            },
        ),
    ensures
        progress(line, mask, runs, line[i].start as int),
{
    let end = if i == 0 {
        0
    } else {
        line[i - 1].end as int
    };
    let start = line[i].start as int;
    assert(axis::interval_valid(line[i]));
    if i > 0 {
        assert(axis::interval_valid(line[i - 1]));
    }
    assert(end <= start);
    assert(progress(line, mask, runs, end));
    assert(0 <= start <= 64 && runs.len() <= start && ordered(runs));
    assert forall|p: int| end <= p < start implies #[trigger] axis::line_value(line, p) == 0 by {
        if exists|j: int| 0 <= j < line.len() && #[trigger] line[j].start <= p < line[j].end {
            let j = choose|j: int|
                0 <= j < line.len() && #[trigger] line[j].start <= p < line[j].end;
            assert(axis::interval_valid(line[j]));
            if j < i {
                assert(line[j].end <= end);
            } else {
                assert(start <= line[j].start);
            }
        }
    }
    assert forall|p: int| 0 <= p < start implies (#[trigger] axis::line_value(line, p) != 0
        <==> exists|j: int| 0 <= j < runs.len() && #[trigger] covers(runs[j], p)) by {
        if p >= end {
            assert(axis::line_value(line, p) == 0);
            if exists|j: int| 0 <= j < runs.len() && #[trigger] covers(runs[j], p) {
                let j = choose|j: int| 0 <= j < runs.len() && #[trigger] covers(runs[j], p);
                assert(raw_run(line, mask, runs[j]));
                assert(runs[j].x_end <= end);
            }
        }
    }
    assert forall|j: int| 0 <= j < runs.len() implies #[trigger] raw_run(line, mask, runs[j])
        && runs[j].x_end <= start by {
        assert(raw_run(line, mask, runs[j]));
        assert(runs[j].x_end <= end);
    }
    assert(progress(line, mask, runs, start));
}

pub(super) proof fn append_piece(
    line: Seq<Interval>,
    mask: u128,
    runs: Seq<Run>,
    i: int,
    start: u8,
    end: u8,
)
    requires
        axis::line_valid(line),
        0 <= i < line.len(),
        progress(line, mask, runs, start as int),
        line[i].start <= start < end <= line[i].end,
        raw_run(line, mask, Run { value: line[i].value, x_start: start, x_end: end }),
    ensures
        progress(
            line,
            mask,
            runs.push(Run { value: line[i].value, x_start: start, x_end: end }),
            end as int,
        ),
{
    let item = Run { value: line[i].value, x_start: start, x_end: end };
    let result = runs.push(item);
    assert(valid(item));
    assert(ordered(result)) by {
        assert forall|j: int| 0 <= j < result.len() implies #[trigger] valid(result[j]) by {
            if j < runs.len() {
                assert(valid(runs[j]));
            }
        }
        assert forall|a: int, b: int| 0 <= a < b < result.len() implies #[trigger] result[a].x_end
            <= #[trigger] result[b].x_start by {
            if b == runs.len() {
                assert(raw_run(line, mask, runs[a]));
                assert(runs[a].x_end <= start);
            }
        }
    }
    assert forall|j: int| 0 <= j < result.len() implies #[trigger] raw_run(line, mask, result[j])
        && result[j].x_end <= end by {
        if j < runs.len() {
            assert(raw_run(line, mask, runs[j]));
        }
    }
    assert forall|p: int| 0 <= p < end implies (#[trigger] axis::line_value(line, p) != 0
        <==> exists|j: int| 0 <= j < result.len() && #[trigger] covers(result[j], p)) by {
        if p < start {
            if axis::line_value(line, p) != 0 {
                let j = choose|j: int| 0 <= j < runs.len() && #[trigger] covers(runs[j], p);
                assert(covers(result[j], p));
            }
        } else {
            axis::value_at(line, p, i);
            assert(covers(item, p));
            assert(covers(result[runs.len() as int], p));
        }
    }
}

/// 每个互不重叠的非空区间至少占一格，整行至多 64 段。
pub(super) proof fn line_count_bound(line: Seq<Interval>, count: nat)
    requires
        axis::line_valid(line),
        count <= line.len(),
    ensures
        count <= 64,
        count > 0 ==> count <= line[count as int - 1].end,
    decreases count,
{
    if count > 0 {
        line_count_bound(line, (count - 1) as nat);
        assert(axis::interval_valid(line[count as int - 1]));
        if count > 1 {
            assert(line[count as int - 2].end <= line[count as int - 1].start);
        }
    }
}

pub(super) proof fn append_unsplit(line: Seq<Interval>, runs: Seq<Run>, i: int)
    requires
        axis::line_valid(line),
        0 <= i < line.len(),
        progress(line, 0, runs, line[i].start as int),
    ensures
        progress(
            line,
            0,
            runs.push(Run { value: line[i].value, x_start: line[i].start, x_end: line[i].end }),
            line[i].end as int,
        ),
{
    let item = line[i];
    assert(axis::interval_valid(item));
    assert forall|p: u32| item.start < p < item.end implies !#[trigger] bit128(0, p) by {
        assert((0u128 >> p) & 1 == 0) by (bit_vector);
    }
    piece(line, 0, i, item.start, item.end);
    append_piece(line, 0, runs, i, item.start, item.end);
}

pub(super) proof fn mask_started(original: u128, coordinates: u128, start: u8, end: u8, mask: u64)
    requires
        start < end <= 64,
        crate::geometry::coord_bits((start + 1) as u8, (end - 1) as u8, coordinates),
        mask == (original & coordinates) as u64,
    ensures
        remaining(original, mask, start as int, end as int),
{
    assert forall|p: u64| p < 64 implies (#[trigger] axis::bit(mask, p) <==> bit128(
        original,
        p as u32,
    ) && start < p < end) by {
        let q = p as u8;
        assert(((coordinates >> q) & 1) == if start < p < end {
            1u128
        } else {
            0u128
        });
        assert(((mask >> p) & 1) == if ((original >> (p as u32)) & 1) == 1 && start < p < end {
            1u64
        } else {
            0u64
        }) by (bit_vector)
            requires
                p < 64,
                mask == (original & coordinates) as u64,
                ((coordinates >> (p as u8)) & 1) == if start < p < end {
                    1u128
                } else {
                    0u128
                },
        ;
    }
}

proof fn prefix_span(mask: u64, len: nat, start: int, end: int)
    requires
        len <= 64,
        0 <= start < end <= 64,
        forall|p: u64| p < 64 && #[trigger] axis::bit(mask, p) ==> start < p < end,
    ensures
        verus_std_ext::bit_count::prefix(mask as u128, len) <= if len <= start + 1 {
            0
        } else if len >= end {
            end - start - 1
        } else {
            len - start - 1
        },
    decreases len,
{
    if len > 0 {
        prefix_span(mask, (len - 1) as nat, start, end);
        let p = (len - 1) as u32;
        if ((mask as u128) >> p) & 1 == 1 {
            assert(axis::bit(mask, p as u64)) by (bit_vector)
                requires
                    p < 64,
                    ((mask as u128) >> p) & 1 == 1,
            ;
            assert(start < p < end);
        }
    }
}

pub(super) proof fn split_capacity(original: u128, mask: u64, start: int, end: int)
    requires
        remaining(original, mask, start, end),
        0 <= start < end <= 64,
    ensures
        verus_std_ext::u64_ones(mask) <= end - start - 1,
{
    prefix_span(mask, 64, start, end);
}

pub(super) proof fn next_split(original: u128, mask: u64, start: int, end: int)
    requires
        remaining(original, mask, start, end),
        mask != 0,
        0 <= start < end <= 64,
    ensures
        start < vstd::std_specs::bits::u64_trailing_zeros(mask) < end,
        bit128(original, vstd::std_specs::bits::u64_trailing_zeros(mask)),
        remaining(
            original,
            mask & ((mask - 1) as u64),
            vstd::std_specs::bits::u64_trailing_zeros(mask) as int,
            end,
        ),
        mask & ((mask - 1) as u64) < mask,
        forall|p: u32|
            start < p < vstd::std_specs::bits::u64_trailing_zeros(mask) ==> !#[trigger] bit128(
                original,
                p,
            ),
{
    let split = vstd::std_specs::bits::u64_trailing_zeros(mask) as u64;
    let next = mask & ((mask - 1) as u64);
    axis::cleared_lowest(mask, split, next);
    assert(start < split < end);
    assert forall|p: u64| p < 64 implies (#[trigger] axis::bit(next, p) <==> bit128(
        original,
        p as u32,
    ) && split < p < end) by {
        if p < split {
            assert(!axis::bit(mask, p));
        }
    }
    assert forall|p: u32| start < p < split implies !#[trigger] bit128(original, p) by {
        assert(!axis::bit(mask, p as u64));
    }
}

pub(super) proof fn no_split(original: u128, start: int, end: int)
    requires
        remaining(original, 0, start, end),
        0 <= start < end <= 64,
    ensures
        forall|p: u32| start < p < end ==> !#[trigger] bit128(original, p),
{
    assert forall|p: u32| start < p < end implies !#[trigger] bit128(original, p) by {
        assert(!axis::bit(0, p as u64)) by (bit_vector);
    }
}

pub(super) proof fn finished(line: Seq<Interval>, mask: u128, runs: Seq<Run>)
    requires
        axis::line_valid(line),
        progress(
            line,
            mask,
            runs,
            if line.len() == 0 {
                0
            } else {
                line.last().end as int
            },
        ),
    ensures
        progress(line, mask, runs, 64),
{
    let end = if line.len() == 0 {
        0
    } else {
        line.last().end as int
    };
    if line.len() > 0 {
        assert(axis::interval_valid(line.last()));
    }
    assert(ordered(runs) && runs.len() <= 64);
    assert forall|p: int| end <= p < 64 implies #[trigger] axis::line_value(line, p) == 0 by {
        if exists|j: int| 0 <= j < line.len() && #[trigger] line[j].start <= p < line[j].end {
            let j = choose|j: int|
                0 <= j < line.len() && #[trigger] line[j].start <= p < line[j].end;
            assert(axis::interval_valid(line[j]));
            if j < line.len() - 1 {
                assert(line[j].end <= line.last().start);
            }
        }
    }
    assert forall|p: int| 0 <= p < 64 implies (#[trigger] axis::line_value(line, p) != 0
        <==> exists|j: int| 0 <= j < runs.len() && #[trigger] covers(runs[j], p)) by {
        if p >= end {
            assert(axis::line_value(line, p) == 0);
            if exists|j: int| 0 <= j < runs.len() && #[trigger] covers(runs[j], p) {
                let j = choose|j: int| 0 <= j < runs.len() && #[trigger] covers(runs[j], p);
                assert(raw_run(line, mask, runs[j]));
                assert(runs[j].x_end <= end);
            }
        }
    }
    assert forall|j: int| 0 <= j < runs.len() implies #[trigger] raw_run(line, mask, runs[j])
        && runs[j].x_end <= 64 by {
        assert(raw_run(line, mask, runs[j]));
    }
}

pub(super) open spec fn overlaps(mask: u64, start: u8, end: u8) -> bool {
    exists|p: u8| p < 64 && start <= p < end && #[trigger] bit64(mask, p)
}

pub(super) proof fn overlap_mask(mask: u64, start: u8, end: u8, range: u64)
    requires
        start <= 64,
        end <= 64,
        crate::geometry::cell_bits(start, end, range),
    ensures
        mask & range != 0 <==> overlaps(mask, start, end),
{
    let both = mask & range;
    if both != 0 {
        vstd::std_specs::bits::axiom_u64_trailing_zeros(both);
        let p = vstd::std_specs::bits::u64_trailing_zeros(both) as u8;
        assert(p < 64 && bit64(both, p));
        assert(bit64(mask, p) && bit64(range, p)) by (bit_vector)
            requires
                both == mask & range,
                (both >> p) & 1 == 1,
        ;
        assert(start <= p < end);
        assert(exists|p: u8| p < 64 && start <= p < end && #[trigger] bit64(mask, p));
    }
    if overlaps(mask, start, end) {
        let p = choose|p: u8| p < 64 && start <= p < end && #[trigger] bit64(mask, p);
        assert(bit64(range, p));
        assert(both != 0) by (bit_vector)
            requires
                both == mask & range,
                (mask >> p) & 1 == 1,
                (range >> p) & 1 == 1,
        ;
    }
}

pub(super) proof fn empty_overlap(start: u8, end: u8)
    ensures
        !overlaps(0, start, end),
{
    if overlaps(0, start, end) {
        let p = choose|p: u8| p < 64 && start <= p < end && #[trigger] bit64(0, p);
        assert((0u64 >> p) & 1 == 0) by (bit_vector);
    }
}

} // verus!
}

#[cfg(verus_only)]
mod scratch_proof {
    //! 跨调用只保留物理 owner 条件；事件和当前图的语义由每次构建阶段建立。

    use super::{SparseOptimalScratch64, cut_proof, mask_proof, scan};
    use vstd::prelude::*;

    verus! {

impl SparseOptimalScratch64 {
    pub open(in crate::optimal::sparse) spec fn valid(&self) -> bool {
        self.rows.valid() && self.columns.valid() && self.chord_groups.horizontal.valid()
            && self.chord_groups.vertical.valid() && self.matching.selection_ready()
            && self.horizontal_cuts.valid() && self.vertical_cuts.valid()
            && self.horizontal_cut_masks.valid() && self.vertical_cut_masks.valid()
            && self.partition.runs.valid() && self.partition.active.valid()
            && self.partition.next_active.valid() && self.rectangles.valid()
    }

    pub closed spec fn initialized(&self) -> bool {
        self.valid() && self.dense_labels@ == Seq::new(4096, |_: int| 0u16)
            && self.rows.lines@.len() == 0 && self.columns.lines@.len() == 0
            && self.chord_groups.horizontal@.len() == 0 && self.chord_groups.vertical@.len() == 0
            && self.matching.selected_horizontal_view().len() == 0
            && self.matching.selected_vertical_view().len() == 0 && self.horizontal_cuts@.len() == 0
            && self.vertical_cuts@.len() == 0 && self.horizontal_cut_masks@.len() == 0
            && self.vertical_cut_masks@.len() == 0 && self.partition.runs@.len() == 0
            && self.partition.active@.len() == 0 && self.partition.next_active@.len() == 0
            && self.rectangles@.len() == 0
    }

    pub(in crate::optimal::sparse) open spec fn canonical(&self) -> Seq<crate::optimal::Rectangle> {
        crate::partition::scan_model::canonical(
            self.rows.labels(),
            scan::proof::selection(self.rows.labels(), self.vertical_cut_masks@),
            scan::proof::block_fn(self.horizontal_cut_masks@),
        )
    }

    pub(in crate::optimal::sparse) open spec fn axes_ready(&self) -> bool {
        self.valid() && self.rows.lines@.len() == 64 && self.rows.boundaries_complete()
            && self.columns.represents(self.rows.labels(), true)
            && self.columns.boundaries_complete()
    }

    #[verifier::opaque]
    pub open(in crate::optimal::sparse) spec fn produced(
        &self,
        labels: Seq<u16>,
        rectangles: Seq<crate::optimal::Rectangle>,
    ) -> bool {
        self.valid() && self.rows.lines@.len() == 64 && self.rows.labels() == labels && rectangles
            == self.canonical() && crate::partition::optimal(labels, rectangles) && rectangles
            == crate::partition::optimality::result_for(labels)
    }

    #[verifier::opaque]
    pub open(in crate::optimal::sparse) spec fn sparse_borrowed(
        &self,
        leaves: Seq<super::QuadLeaf64>,
        result: Result<&[crate::optimal::Rectangle], super::SparseQuadError>,
    ) -> bool {
        self.valid() && result.is_ok() == super::input_proof::valid(leaves) && match result {
            Ok(rectangles) => rectangles@ == self.rectangles@ && self.produced(
                super::input_proof::labels(leaves),
                rectangles@,
            ),
            Err(error) => super::input_proof::checked(leaves, Err(error))
                && super::failure_proof::failure_for(leaves) == Some(error),
        }
    }

    #[verifier::opaque]
    pub open(in crate::optimal::sparse) spec fn sparse_packed(
        &self,
        leaves: Seq<super::QuadLeaf64>,
        output: &crate::optimal::PackedRectangles64,
        result: Result<usize, super::SparseQuadError>,
    ) -> bool {
        self.valid() && output.valid() && result.is_ok() == super::input_proof::valid(leaves)
            && match result {
            Ok(count) => count == output@.len() && self.produced(
                super::input_proof::labels(leaves),
                output@,
            ),
            Err(error) => super::input_proof::checked(leaves, Err(error)) && output@ == Seq::empty()
                && super::failure_proof::failure_for(leaves) == Some(error),
        }
    }

    #[verifier::opaque]
    pub open(in crate::optimal::sparse) spec fn dense_borrowed(
        &self,
        labels: Seq<u16>,
        result: Result<&[crate::optimal::Rectangle], super::SparseQuadError>,
    ) -> bool {
        self.valid() && match result {
            Ok(rectangles) => rectangles@ == self.rectangles@ && self.produced(labels, rectangles@),
            Err(_) => false,
        }
    }

    #[verifier::opaque]
    pub open(in crate::optimal::sparse) spec fn dense_packed(
        &self,
        labels: Seq<u16>,
        output: &crate::optimal::PackedRectangles64,
        result: Result<usize, super::SparseQuadError>,
    ) -> bool {
        self.valid() && output.valid() && match result {
            Ok(count) => count == output@.len() && self.produced(labels, output@),
            Err(_) => false,
        }
    }
}

pub(super) proof fn new_owner(scratch: &SparseOptimalScratch64)
    requires
        scratch.rows.valid(),
        scratch.columns.valid(),
        scratch.chord_groups.horizontal.valid(),
        scratch.chord_groups.horizontal@.len() == 0,
        scratch.chord_groups.vertical.valid(),
        scratch.chord_groups.vertical@.len() == 0,
        scratch.matching.selection_ready(),
        scratch.matching.selected_horizontal_view().len() == 0,
        scratch.matching.selected_vertical_view().len() == 0,
        scratch.horizontal_cuts.valid(),
        scratch.horizontal_cuts@.len() == 0,
        scratch.vertical_cuts.valid(),
        scratch.vertical_cuts@.len() == 0,
        scratch.horizontal_cut_masks.valid(),
        scratch.horizontal_cut_masks@.len() == 0,
        scratch.vertical_cut_masks.valid(),
        scratch.vertical_cut_masks@.len() == 0,
        scratch.partition.runs.valid(),
        scratch.partition.runs@.len() == 0,
        scratch.partition.active.valid(),
        scratch.partition.active@.len() == 0,
        scratch.partition.next_active.valid(),
        scratch.partition.next_active@.len() == 0,
        scratch.rectangles.valid(),
        scratch.rectangles@.len() == 0,
        scratch.rows.lines@.len() == 0,
        scratch.columns.lines@.len() == 0,
        scratch.dense_labels@ == Seq::new(4096, |_: int| 0u16),
    ensures
        scratch.valid(),
        scratch.initialized(),
{
    reveal(SparseOptimalScratch64::initialized);
}

pub(super) proof fn establish(tracked scratch: &SparseOptimalScratch64)
    ensures
        scratch.valid(),
{
    super::AxisIntervals::establish(&scratch.rows);
    super::AxisIntervals::establish(&scratch.columns);
    crate::optimal::fixed::FixedVec::establish(&scratch.chord_groups.horizontal);
    crate::optimal::fixed::FixedVec::establish(&scratch.chord_groups.vertical);
    crate::optimal::matching::MatchingScratch::establish(&scratch.matching);
    crate::optimal::fixed::FixedVec::establish(&scratch.horizontal_cuts);
    crate::optimal::fixed::FixedVec::establish(&scratch.vertical_cuts);
    crate::optimal::fixed::FixedVec::establish(&scratch.horizontal_cut_masks);
    crate::optimal::fixed::FixedVec::establish(&scratch.vertical_cut_masks);
    crate::optimal::fixed::FixedVec::establish(&scratch.partition.runs);
    crate::optimal::fixed::FixedVec::establish(&scratch.partition.active);
    crate::optimal::fixed::FixedVec::establish(&scratch.partition.next_active);
    crate::optimal::fixed::FixedVec::establish(&scratch.rectangles);
}

pub(super) proof fn prepare_output(scratch: &SparseOptimalScratch64, boundaries: u64)
    requires
        scratch.valid(),
        scratch.rows.lines@.len() == 64,
        scratch.rows.boundaries_complete(),
        scratch.cuts_ready(),
        mask_proof::built(
            scratch.horizontal_cuts@,
            scratch.vertical_cuts@,
            scratch.horizontal_cut_masks@,
            scratch.vertical_cut_masks@,
            boundaries,
        ),
    ensures
        scan::proof::ready(
            &scratch.rows,
            scratch.horizontal_cut_masks@,
            scratch.vertical_cut_masks@,
            boundaries,
        ),
        crate::partition::optimal(scratch.rows.labels(), scratch.canonical()),
        scratch.canonical() == crate::partition::optimality::result_for(scratch.rows.labels()),
{
    cut_proof::prepared_optimal(
        &scratch.rows,
        scratch.chosen(),
        scratch.horizontal_cuts@,
        scratch.vertical_cuts@,
        scratch.horizontal_cut_masks@,
        scratch.vertical_cut_masks@,
        boundaries,
    );
    super::history_proof::prepared(
        &scratch.rows,
        scratch.chosen(),
        scratch.horizontal_cuts@,
        scratch.vertical_cuts@,
        scratch.horizontal_cut_masks@,
        scratch.vertical_cut_masks@,
        boundaries,
    );
}

pub(super) proof fn represented_rows(rows: &super::AxisIntervals, labels: Seq<u16>)
    requires
        rows.represents(labels, false),
    ensures
        rows.labels() == labels,
{
    assert forall|p: int| 0 <= p < 4096 implies #[trigger] rows.labels()[p] == labels[p] by {
        assert(super::proof::line_value(rows.line_spec(p / 64), p % 64) == labels[p / 64 * 64 + p
            % 64]);
    }
    assert(rows.labels() =~= labels);
}

fn occupancy_phase_owner() -> (result: SparseOptimalScratch64)
    ensures
        result.valid(),
        !result.row_buckets@[0].valid(),
{
    let mut scratch = SparseOptimalScratch64::new();
    scratch.row_buckets[0].items[0] = super::Interval { start: 0, end: 0, value: 0 };
    scratch.row_buckets[0].starts = 1;
    assert(scratch.valid());
    let ghost word = scratch.row_buckets@[0].starts;
    assert(word == 1);
    assert((word >> 0u64) & 1 == 1) by (bit_vector)
        requires
            word == 1,
    ;
    assert(super::proof::bit(word, 0));
    scratch
}

#[cfg(reject_scratch_event_phase)]
fn reject_scratch_event_phase() {
    let scratch = occupancy_phase_owner();
    assert(scratch.row_buckets@[0].valid());
}

#[cfg(reject_scratch_initial_output)]
fn reject_scratch_initial_output() {
    let scratch = SparseOptimalScratch64::default();
    reveal(SparseOptimalScratch64::initialized);
    assert(scratch.rectangles@.len() != 0);
}

} // verus!
}

#[cfg(verus_only)]
mod selection_proof {
    //! 原生 chord 索引、good 最大独立集与 raw cut 字段的连接。

    use super::{
        Cut, HorizontalCut, SparseOptimalScratch64, ValuedChord, VerticalCut,
        chord_proof as chords, cut_proof, mask_proof,
    };
    use crate::optimal::{graph::proof as graph, matching::proof as matching};
    use crate::partition::{good, optimality};
    use vstd::prelude::*;

    verus! {

pub(super) open spec fn image(chords: Seq<ValuedChord>, indices: Set<int>) -> Set<int> {
    indices.map(|i: int| chords[i].id())
}

pub(super) open spec fn selected(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    left: Seq<u16>,
    right: Seq<u16>,
) -> Set<int> {
    image(horizontal, matching::index_set(left)).union(image(vertical, matching::index_set(right)))
}

pub(super) open spec fn bounded(chords: Seq<ValuedChord>, indices: Set<int>) -> bool {
    forall|i: int| #[trigger] indices.contains(i) ==> 0 <= i < chords.len()
}

pub(super) open spec fn complete(
    labels: Seq<u16>,
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
) -> bool {
    chords::all_good(labels, false, horizontal) && chords::all_good(labels, true, vertical)
        && chords::ids(horizontal).no_duplicates() && chords::ids(vertical).no_duplicates()
        && chords::ids(horizontal).to_set() == good::chords(labels, false) && chords::ids(
        vertical,
    ).to_set() == good::chords(labels, true)
}

impl SparseOptimalScratch64 {
    pub(super) open spec fn chosen(&self) -> Set<int> {
        cut_proof::cut_ids(self.horizontal_cuts@).union(cut_proof::cut_ids(self.vertical_cuts@))
    }

    pub(super) open spec fn cuts_ready(&self) -> bool {
        self.horizontal_cuts.valid() && self.vertical_cuts.valid()
            && self.matching.selection_ready() && mask_proof::input(self.horizontal_cuts@)
            && mask_proof::vertical_input(self.vertical_cuts@) && cut_proof::selected_cuts(
            self.chosen(),
            self.horizontal_cuts@,
            self.vertical_cuts@,
        ) && good::maximum_independent(self.rows.labels(), self.chosen())
            && optimality::canonical_choice(self.rows.labels(), self.chosen())
    }
}

pub(super) open spec fn frame(
    before: &SparseOptimalScratch64,
    after: &SparseOptimalScratch64,
) -> bool {
    before.row_buckets == after.row_buckets && before.column_buckets == after.column_buckets
        && before.rows == after.rows && before.columns == after.columns && before.dense_labels
        == after.dense_labels && before.chord_groups == after.chord_groups
        && before.horizontal_cut_masks == after.horizontal_cut_masks && before.vertical_cut_masks
        == after.vertical_cut_masks && before.partition == after.partition && before.rectangles
        == after.rectangles
}

proof fn image_size(chords: Seq<ValuedChord>, indices: Set<int>)
    requires
        chords::ids(chords).no_duplicates(),
        bounded(chords, indices),
    ensures
        image(chords, indices).len() == indices.len(),
{
    let f = |i: int| chords[i].id();
    assert(indices.injective_on(f)) by {
        assert forall|a: int, b: int|
            indices.contains(a) && indices.contains(b) && #[trigger] f(a) == #[trigger] f(
                b,
            ) implies a == b by {
            assert(chords::ids(chords)[a] == chords::ids(chords)[b]);
        }
    }
    vstd::set_lib::lemma_map_size(indices, image(chords, indices), f);
}

proof fn image_good(labels: Seq<u16>, vertical: bool, chords: Seq<ValuedChord>, indices: Set<int>)
    requires
        chords::all_good(labels, vertical, chords),
        bounded(chords, indices),
    ensures
        image(chords, indices).subset_of(good::chords(labels, vertical)),
{
    broadcast use vstd::set_lib::group_set_properties;
    broadcast use Set::lemma_map_contains;

    assert forall|id: int| #[trigger] image(chords, indices).contains(id) implies good::chords(
        labels,
        vertical,
    ).contains(id) by {
        let i = choose|i: int| indices.contains(i) && #[trigger] chords[i].id() == id;
        chords::native_id(labels, vertical, chords[i]);
    }
}

proof fn conflict(labels: Seq<u16>, horizontal: ValuedChord, vertical: ValuedChord)
    requires
        chords::native_good(labels, false, horizontal),
        chords::native_good(labels, true, vertical),
    ensures
        graph::closed_conflict(horizontal, vertical) <==> good::intersects(
            horizontal.id(),
            vertical.id(),
        ),
{
    chords::native_id(labels, false, horizontal);
    chords::native_id(labels, true, vertical);
}

proof fn image_parts(
    labels: Seq<u16>,
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    left: Set<int>,
    right: Set<int>,
)
    requires
        chords::all_good(labels, false, horizontal),
        chords::all_good(labels, true, vertical),
        bounded(horizontal, left),
        bounded(vertical, right),
    ensures
        optimality::horizontal_part(image(horizontal, left).union(image(vertical, right))) == image(
            horizontal,
            left,
        ),
        optimality::vertical_part(image(horizontal, left).union(image(vertical, right))) == image(
            vertical,
            right,
        ),
        image(horizontal, left).union(image(vertical, right)).len() == image(horizontal, left).len()
            + image(vertical, right).len(),
{
    broadcast use vstd::set_lib::group_set_properties;

    image_good(labels, false, horizontal, left);
    image_good(labels, true, vertical, right);
    let hs = image(horizontal, left);
    let vs = image(vertical, right);
    let result = hs.union(vs);
    assert(optimality::horizontal_part(result) =~= hs);
    assert(optimality::vertical_part(result) =~= vs);
    assert(hs.intersect(vs) =~= Set::<int>::empty());
    vstd::set_lib::lemma_set_intersect_union_lens(hs, vs);
}

proof fn image_independent(
    labels: Seq<u16>,
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    left: Set<int>,
    right: Set<int>,
)
    requires
        chords::all_good(labels, false, horizontal),
        chords::all_good(labels, true, vertical),
        matching::index_independent(horizontal, vertical, left, right),
    ensures
        good::independent(labels, image(horizontal, left).union(image(vertical, right))),
{
    broadcast use vstd::set_lib::group_set_properties;
    broadcast use Set::lemma_map_contains;

    let hs = image(horizontal, left);
    let vs = image(vertical, right);
    let result = hs.union(vs);
    image_good(labels, false, horizontal, left);
    image_good(labels, true, vertical, right);
    assert forall|h: int, v: int| #[trigger]
        result.contains(h) && #[trigger] result.contains(v) && !good::vertical(h) && good::vertical(
            v,
        ) implies !good::intersects(h, v) by {
        assert(hs.contains(h) && vs.contains(v));
        let hi = choose|i: int| left.contains(i) && #[trigger] horizontal[i].id() == h;
        let vi = choose|i: int| right.contains(i) && #[trigger] vertical[i].id() == v;
        conflict(labels, horizontal[hi], vertical[vi]);
    }
}

pub(super) open spec fn preimage(chords: Seq<ValuedChord>, ids: Set<int>) -> Set<int> {
    Set::<int>::range(0, chords.len() as int).filter(|i: int| ids.contains(chords[i].id()))
}

proof fn preimage_exact(chords: Seq<ValuedChord>, ids: Set<int>)
    requires
        chords::ids(chords).no_duplicates(),
        ids.subset_of(chords::ids(chords).to_set()),
    ensures
        bounded(chords, preimage(chords, ids)),
        image(chords, preimage(chords, ids)) == ids,
        preimage(chords, ids).len() == ids.len(),
{
    broadcast use vstd::set_lib::group_set_properties;
    broadcast use vstd::seq_lib::group_seq_properties;
    broadcast use Set::lemma_map_contains;

    let indices = preimage(chords, ids);
    assert(bounded(chords, indices));
    assert forall|id: int| #[trigger] ids.contains(id) implies image(chords, indices).contains(
        id,
    ) by {
        assert(chords::ids(chords).contains(id));
        let i = choose|i: int| 0 <= i < chords.len() && #[trigger] chords::ids(chords)[i] == id;
        assert(indices.contains(i));
    }
    assert(image(chords, indices) =~= ids);
    image_size(chords, indices);
}

proof fn preimage_independent(
    labels: Seq<u16>,
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    ids: Set<int>,
)
    requires
        complete(labels, horizontal, vertical),
        good::independent(labels, ids),
    ensures
        matching::index_independent(
            horizontal,
            vertical,
            preimage(horizontal, optimality::horizontal_part(ids)),
            preimage(vertical, optimality::vertical_part(ids)),
        ),
{
    broadcast use vstd::set_lib::group_set_properties;

    let left = preimage(horizontal, optimality::horizontal_part(ids));
    let right = preimage(vertical, optimality::vertical_part(ids));
    assert forall|h: int, v: int|
        left.contains(h) && right.contains(v) implies !graph::closed_conflict(
        horizontal[h],
        vertical[v],
    ) by {
        conflict(labels, horizontal[h], vertical[v]);
        assert(ids.contains(horizontal[h].id()) && ids.contains(vertical[v].id()));
    }
}

/// 任意竞争 good 集完整还原为两向有界索引，故原生最大性保留到唯一像素模型。
pub(super) proof fn maximum(
    labels: Seq<u16>,
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    left: Seq<u16>,
    right: Seq<u16>,
)
    requires
        complete(labels, horizontal, vertical),
        matching::maximum_selection(horizontal, vertical, left, right),
    ensures
        good::maximum_independent(labels, selected(horizontal, vertical, left, right)),
        selected(horizontal, vertical, left, right).len() == left.len() + right.len(),
        image(horizontal, matching::index_set(left)) == optimality::horizontal_part(
            selected(horizontal, vertical, left, right),
        ),
        image(vertical, matching::index_set(right)) == optimality::vertical_part(
            selected(horizontal, vertical, left, right),
        ),
{
    broadcast use vstd::set_lib::group_set_properties;

    let lhs = matching::index_set(left);
    let rhs = matching::index_set(right);
    matching::index_set_view(left);
    matching::index_set_view(right);
    image_size(horizontal, lhs);
    image_size(vertical, rhs);
    image_parts(labels, horizontal, vertical, lhs, rhs);
    image_independent(labels, horizontal, vertical, lhs, rhs);
    let result = selected(horizontal, vertical, left, right);
    assert forall|other: Set<int>| #[trigger] good::independent(labels, other) implies other.len()
        <= result.len() by {
        let hs = optimality::horizontal_part(other);
        let vs = optimality::vertical_part(other);
        assert(hs.subset_of(chords::ids(horizontal).to_set()));
        assert(vs.subset_of(chords::ids(vertical).to_set()));
        preimage_exact(horizontal, hs);
        preimage_exact(vertical, vs);
        preimage_independent(labels, horizontal, vertical, other);
        assert(preimage(horizontal, hs).len() + preimage(vertical, vs).len() <= left.len()
            + right.len());
        assert(other =~= hs.union(vs));
        assert(hs.intersect(vs) =~= Set::<int>::empty());
        vstd::set_lib::lemma_set_intersect_union_lens(hs, vs);
    }
}

proof fn image_maximum(
    labels: Seq<u16>,
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    left: Set<int>,
    right: Set<int>,
)
    requires
        complete(labels, horizontal, vertical),
        matching::index_maximum(horizontal, vertical, left, right),
    ensures
        good::maximum_independent(labels, image(horizontal, left).union(image(vertical, right))),
{
    broadcast use vstd::set_lib::group_set_properties;

    image_size(horizontal, left);
    image_size(vertical, right);
    image_parts(labels, horizontal, vertical, left, right);
    image_independent(labels, horizontal, vertical, left, right);
    let result = image(horizontal, left).union(image(vertical, right));
    assert forall|other: Set<int>| #[trigger] good::independent(labels, other) implies other.len()
        <= result.len() by {
        let hs = optimality::horizontal_part(other);
        let vs = optimality::vertical_part(other);
        assert(hs.subset_of(chords::ids(horizontal).to_set()));
        assert(vs.subset_of(chords::ids(vertical).to_set()));
        preimage_exact(horizontal, hs);
        preimage_exact(vertical, vs);
        preimage_independent(labels, horizontal, vertical, other);
        assert(preimage(horizontal, hs).len() + preimage(vertical, vs).len() <= left.len()
            + right.len());
        assert(other =~= hs.union(vs));
        assert(hs.intersect(vs) =~= Set::<int>::empty());
        vstd::set_lib::lemma_set_intersect_union_lens(hs, vs);
    }
}

proof fn preimage_maximum(
    labels: Seq<u16>,
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    selected: Set<int>,
)
    requires
        complete(labels, horizontal, vertical),
        good::maximum_independent(labels, selected),
    ensures
        matching::index_maximum(
            horizontal,
            vertical,
            preimage(horizontal, optimality::horizontal_part(selected)),
            preimage(vertical, optimality::vertical_part(selected)),
        ),
{
    broadcast use vstd::set_lib::group_set_properties;

    let hs = optimality::horizontal_part(selected);
    let vs = optimality::vertical_part(selected);
    assert(hs.subset_of(chords::ids(horizontal).to_set()));
    assert(vs.subset_of(chords::ids(vertical).to_set()));
    preimage_exact(horizontal, hs);
    preimage_exact(vertical, vs);
    preimage_independent(labels, horizontal, vertical, selected);
    assert(selected =~= hs.union(vs));
    assert(hs.intersect(vs) =~= Set::<int>::empty());
    vstd::set_lib::lemma_set_intersect_union_lens(hs, vs);
    assert forall|left: Set<int>, right: Set<int>| #[trigger]
        matching::index_independent(horizontal, vertical, left, right) implies left.len()
        + right.len() <= preimage(horizontal, hs).len() + preimage(vertical, vs).len() by {
        image_size(horizontal, left);
        image_size(vertical, right);
        image_parts(labels, horizontal, vertical, left, right);
        image_independent(labels, horizontal, vertical, left, right);
    }
}

proof fn all_vertical(labels: Seq<u16>, horizontal: Seq<ValuedChord>, vertical: Seq<ValuedChord>)
    requires
        complete(labels, horizontal, vertical),
    ensures
        preimage(horizontal, optimality::horizontal_part(good::chords(labels, true))) == Set::<
            int,
        >::empty(),
        preimage(vertical, optimality::vertical_part(good::chords(labels, true)))
            == matching::index_domain(vertical.len()),
        image(horizontal, Set::<int>::empty()).union(
            image(vertical, matching::index_domain(vertical.len())),
        ) == good::chords(labels, true),
{
    broadcast use vstd::set_lib::group_set_properties;
    broadcast use vstd::seq_lib::group_seq_properties;

    let domain = matching::index_domain(vertical.len());
    let sequence = Seq::new(vertical.len(), |i: int| i);
    assert forall|i: int| #[trigger] domain.contains(i) <==> 0 <= i < vertical.len() by {
        if domain.contains(i) {
            let j = choose|j: int| 0 <= j < sequence.len() && #[trigger] sequence[j] == i;
        }
        if 0 <= i < vertical.len() {
            assert(sequence[i] == i);
        }
    }
    assert(preimage(horizontal, optimality::horizontal_part(good::chords(labels, true))) =~= Set::<
        int,
    >::empty());
    assert forall|i: int| 0 <= i < vertical.len() implies optimality::vertical_part(
        good::chords(labels, true),
    ).contains((#[trigger] vertical[i]).id()) by {
        chords::native_id(labels, true, vertical[i]);
    }
    assert(preimage(vertical, optimality::vertical_part(good::chords(labels, true))) =~= domain);
    preimage_exact(vertical, good::chords(labels, true));
    assert(preimage(vertical, good::chords(labels, true)) =~= domain);
    assert(image(horizontal, Set::<int>::empty()) =~= Set::<int>::empty());
}

/// Kőnig 极值选择经完整 chord 双射映射为同一标签图的唯一规范选线。
pub(super) proof fn canonical(
    labels: Seq<u16>,
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    left: Seq<u16>,
    right: Seq<u16>,
)
    requires
        complete(labels, horizontal, vertical),
        matching::canonical_selection(horizontal, vertical, left, right),
    ensures
        good::maximum_independent(labels, selected(horizontal, vertical, left, right)),
        optimality::canonical_choice(labels, selected(horizontal, vertical, left, right)),
{
    broadcast use vstd::set_lib::group_set_properties;
    broadcast use Set::lemma_map_contains;

    maximum(labels, horizontal, vertical, left, right);
    all_vertical(labels, horizontal, vertical);
    let result = selected(horizontal, vertical, left, right);
    let all = good::chords(labels, true);
    if good::maximum_independent(labels, all) {
        preimage_maximum(labels, horizontal, vertical, all);
        assert(matching::index_maximum(
            horizontal,
            vertical,
            Set::empty(),
            matching::index_domain(vertical.len()),
        ));
        assert(matching::index_set(left) =~= Set::<int>::empty());
        assert(result == all);
    } else {
        if matching::index_maximum(
            horizontal,
            vertical,
            Set::empty(),
            matching::index_domain(vertical.len()),
        ) {
            image_maximum(
                labels,
                horizontal,
                vertical,
                Set::empty(),
                matching::index_domain(vertical.len()),
            );
        }
        assert forall|other: Set<int>| #[trigger]
            good::maximum_independent(labels, other) implies optimality::vertical_part(
            result,
        ).subset_of(optimality::vertical_part(other)) by {
            preimage_maximum(labels, horizontal, vertical, other);
            let vs = optimality::vertical_part(other);
            let indices = preimage(vertical, vs);
            assert(matching::index_set(right).subset_of(indices));
            assert forall|id: int| #[trigger]
                optimality::vertical_part(result).contains(id) implies vs.contains(id) by {
                let i = choose|i: int|
                    matching::index_set(right).contains(i) && #[trigger] vertical[i].id() == id;
                assert(indices.contains(i));
            }
        }
    }
}

pub(super) open spec fn cut<const VERTICAL: bool>(chord: ValuedChord) -> Cut<VERTICAL> {
    if VERTICAL {
        Cut { line: chord.chord.x1, start: chord.chord.y1, end: chord.chord.y2 }
    } else {
        Cut { line: chord.chord.y1, start: chord.chord.x1, end: chord.chord.x2 }
    }
}

pub(super) open spec fn projected<const VERTICAL: bool>(
    chords: Seq<ValuedChord>,
    indices: Seq<u16>,
) -> Seq<Cut<VERTICAL>> {
    indices.map_values(|i: u16| cut::<VERTICAL>(chords[i as int]))
}

pub(super) proof fn project_step<T>(indices: Seq<u16>, end: int, project: spec_fn(u16) -> T)
    requires
        0 <= end < indices.len(),
    ensures
        indices.take(end + 1).map_values(project) == indices.take(end).map_values(project).push(
            project(indices[end]),
        ),
{
    assert(indices.take(end + 1).map_values(project) =~= indices.take(end).map_values(project).push(
        project(indices[end]),
    ));
}

proof fn projected_coordinates<const VERTICAL: bool>(chord: ValuedChord)
    requires
        chord.well_formed(VERTICAL),
    ensures
        mask_proof::valid(cut::<VERTICAL>(chord)),
        cut_proof::cut_id(cut::<VERTICAL>(chord)) == chord.id(),
{
}

proof fn projected_ids<T>(
    chords: Seq<ValuedChord>,
    indices: Seq<u16>,
    cuts: Seq<T>,
    id: spec_fn(T) -> int,
)
    requires
        cuts.len() == indices.len(),
        forall|p: int|
            0 <= p < indices.len() ==> #[trigger] id(cuts[p]) == chords[indices[p] as int].id(),
    ensures
        Set::<int>::range(0, cuts.len() as int).map(|p: int| id(cuts[p])) == image(
            chords,
            matching::index_set(indices),
        ),
{
    broadcast use vstd::set_lib::group_set_properties;
    broadcast use Set::lemma_map_contains;

    matching::index_set_view(indices);
    let positions = Set::<int>::range(0, cuts.len() as int);
    let actual = positions.map(|p: int| id(cuts[p]));
    let chosen = matching::index_set(indices);
    assert forall|key: int| #[trigger] actual.contains(key) implies image(chords, chosen).contains(
        key,
    ) by {
        let p = choose|p: int| positions.contains(p) && id(cuts[p]) == key;
        let i = indices[p] as int;
        assert(chosen.contains(i) && chords[i].id() == key);
    }
    assert forall|key: int| #[trigger] image(chords, chosen).contains(key) implies actual.contains(
        key,
    ) by {
        let i = choose|i: int| chosen.contains(i) && chords[i].id() == key;
        let p = choose|p: int| 0 <= p < indices.len() && indices[p] as int == i;
        assert(positions.contains(p) && id(cuts[p]) == key);
    }
}

proof fn projection<const VERTICAL: bool>(
    labels: Seq<u16>,
    chords: Seq<ValuedChord>,
    indices: Seq<u16>,
)
    requires
        chords::all_good(labels, VERTICAL, chords),
        matching::valid_indices(indices, chords.len()),
    ensures
        mask_proof::input(projected::<VERTICAL>(chords, indices)),
        cut_proof::cut_ids(projected::<VERTICAL>(chords, indices)) == image(
            chords,
            matching::index_set(indices),
        ),
{
    let cuts = projected::<VERTICAL>(chords, indices);
    let id = |cut: Cut<VERTICAL>| cut_proof::cut_id(cut);
    assert forall|p: int| 0 <= p < cuts.len() implies mask_proof::valid(#[trigger] cuts[p]) && id(
        cuts[p],
    ) == chords[indices[p] as int].id() by {
        assert(chords::native_good(labels, VERTICAL, chords[indices[p] as int]));
        projected_coordinates::<VERTICAL>(chords[indices[p] as int]);
    }
    projected_ids(chords, indices, cuts, id);
    assert(cut_proof::cut_ids(cuts) =~= Set::<int>::range(0, cuts.len() as int).map(
        |p: int| id(cuts[p]),
    ));
}

proof fn vertical_projection(labels: Seq<u16>, chords: Seq<ValuedChord>, indices: Seq<u16>)
    requires
        chords::all_good(labels, true, chords),
        chords::ids(chords).no_duplicates(),
        matching::valid_indices(indices, chords.len()),
    ensures
        mask_proof::vertical_input(projected::<true>(chords, indices)),
        cut_proof::cut_ids(projected::<true>(chords, indices)) == image(
            chords,
            matching::index_set(indices),
        ),
{
    projection::<true>(labels, chords, indices);
    chords::graph_domain(labels, true, chords);
    let cuts = projected::<true>(chords, indices);
    assert forall|p: int, q: int|
        0 <= p < q < cuts.len() && cuts[p].line == cuts[q].line implies #[trigger] cuts[p].end
        < #[trigger] cuts[q].start || cuts[q].end < cuts[p].start by {
        let i = indices[p] as int;
        let j = indices[q] as int;
        assert(i != j);
        assert(chords[i].line() == chords[j].line());
        if i < j {
        } else {
            assert(j < i);
        }
    }
}

pub(super) proof fn canonical_cuts(
    labels: Seq<u16>,
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    left: Seq<u16>,
    right: Seq<u16>,
)
    requires
        complete(labels, horizontal, vertical),
        matching::canonical_selection(horizontal, vertical, left, right),
    ensures
        optimality::canonical_choice(
            labels,
            cut_proof::cut_ids(projected::<false>(horizontal, left)).union(
                cut_proof::cut_ids(projected::<true>(vertical, right)),
            ),
        ),
        mask_proof::input(projected::<false>(horizontal, left)),
        mask_proof::vertical_input(projected::<true>(vertical, right)),
        cut_proof::selected_cuts(
            cut_proof::cut_ids(projected::<false>(horizontal, left)).union(
                cut_proof::cut_ids(projected::<true>(vertical, right)),
            ),
            projected::<false>(horizontal, left),
            projected::<true>(vertical, right),
        ),
        good::maximum_independent(
            labels,
            cut_proof::cut_ids(projected::<false>(horizontal, left)).union(
                cut_proof::cut_ids(projected::<true>(vertical, right)),
            ),
        ),
{
    canonical(labels, horizontal, vertical, left, right);
    projection::<false>(labels, horizontal, left);
    vertical_projection(labels, vertical, right);
    let horizontal_cuts = projected::<false>(horizontal, left);
    let vertical_cuts = projected::<true>(vertical, right);
    raw_parts(horizontal_cuts, vertical_cuts);
    assert(cut_proof::cut_ids(horizontal_cuts).union(cut_proof::cut_ids(vertical_cuts)) == selected(
        horizontal,
        vertical,
        left,
        right,
    ));
}

pub(super) proof fn selected_union(
    ids: Set<int>,
    horizontal: Seq<HorizontalCut>,
    vertical: Seq<VerticalCut>,
)
    requires
        cut_proof::selected_cuts(ids, horizontal, vertical),
    ensures
        cut_proof::cut_ids(horizontal).union(cut_proof::cut_ids(vertical)) == ids,
{
    broadcast use vstd::set_lib::group_set_properties;

    assert(cut_proof::cut_ids(horizontal).union(cut_proof::cut_ids(vertical)) =~= ids);
}

pub(super) proof fn raw_parts(horizontal: Seq<HorizontalCut>, vertical: Seq<VerticalCut>)
    requires
        mask_proof::input(horizontal),
        mask_proof::vertical_input(vertical),
    ensures
        cut_proof::selected_cuts(
            cut_proof::cut_ids(horizontal).union(cut_proof::cut_ids(vertical)),
            horizontal,
            vertical,
        ),
{
    broadcast use vstd::set_lib::group_set_properties;
    broadcast use Set::lemma_map_contains;

    let hs = cut_proof::cut_ids(horizontal);
    let vs = cut_proof::cut_ids(vertical);
    let ids = hs.union(vs);
    assert forall|id: int| #[trigger] hs.contains(id) implies !good::vertical(id) by {
        let i = choose|i: int|
            Set::<int>::range(0, horizontal.len() as int).contains(i)
                && #[trigger] cut_proof::cut_id(horizontal[i]) == id;
        cut_proof::coordinates(horizontal[i]);
    }
    assert forall|id: int| #[trigger] vs.contains(id) implies good::vertical(id) by {
        let i = choose|i: int|
            Set::<int>::range(0, vertical.len() as int).contains(i) && #[trigger] cut_proof::cut_id(
                vertical[i],
            ) == id;
        cut_proof::coordinates(vertical[i]);
    }
    assert(optimality::horizontal_part(ids) =~= hs);
    assert(optimality::vertical_part(ids) =~= vs);
}

pub(super) proof fn empty(
    labels: Seq<u16>,
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
)
    requires
        complete(labels, horizontal, vertical),
        horizontal.len() == 0,
        vertical.len() == 0,
    ensures
        good::maximum_independent(labels, Set::<int>::empty()),
        optimality::canonical_choice(labels, Set::<int>::empty()),
        mask_proof::input(Seq::<HorizontalCut>::empty()),
        mask_proof::vertical_input(Seq::<VerticalCut>::empty()),
        cut_proof::selected_cuts(
            Set::<int>::empty(),
            Seq::<HorizontalCut>::empty(),
            Seq::<VerticalCut>::empty(),
        ),
{
    broadcast use vstd::set_lib::group_set_properties;

    assert(chords::ids(horizontal) =~= Seq::<int>::empty());
    assert(chords::ids(vertical) =~= Seq::<int>::empty());
    assert(good::chords(labels, false) =~= Set::<int>::empty());
    assert(good::chords(labels, true) =~= Set::<int>::empty());
    assert forall|other: Set<int>| #[trigger] good::independent(labels, other) implies other.len()
        == 0 by {
        assert forall|id: int| #[trigger] other.contains(id) implies false by {
            assert(good::good(labels, id));
            assert(good::chords(labels, good::vertical(id)).contains(id));
        }
        assert(other =~= Set::<int>::empty());
    }
    assert(cut_proof::cut_ids(Seq::<HorizontalCut>::empty()) =~= Set::<int>::empty());
    assert(cut_proof::cut_ids(Seq::<VerticalCut>::empty()) =~= Set::<int>::empty());
    assert(optimality::horizontal_part(Set::<int>::empty()) =~= Set::<int>::empty());
    assert(optimality::vertical_part(Set::<int>::empty()) =~= Set::<int>::empty());
}

#[cfg(reject_selection_lost_chord)]
proof fn reject_lost_chord(
    labels: Seq<u16>,
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    left: Seq<u16>,
    right: Seq<u16>,
)
    requires
        complete(labels, horizontal, vertical),
        matching::maximum_selection(horizontal, vertical, left, right),
{
    maximum(labels, horizontal, vertical, left, right);
    assert(selected(horizontal, vertical, left, right).len() < left.len() + right.len());
}

#[cfg(reject_selection_vertical_field)]
proof fn reject_vertical_field(chord: ValuedChord)
    requires
        chord.well_formed(true),
        chord.chord.x1 != chord.chord.y1,
{
    assert(cut::<true>(chord).start == chord.chord.x1);
}

#[cfg(reject_select_horizontal_order)]
fn reject_horizontal_order() {
    let chords = [
        ValuedChord::on_axis::<true>(3, 1, 2, 7),
        ValuedChord::on_axis::<true>(4, 1, 2, 7),
    ];
    let indices = [1u16, 0u16];
    let mut output = crate::optimal::matching::ChordBuffer::<HorizontalCut>::new(
        HorizontalCut { line: 0, start: 0, end: 0 },
    );
    let result = super::select::fill_cuts(&chords, &indices, &mut output);
    assert(result.is_ok());
    assert(output@[0].line == 3);
}

#[cfg(reject_select_vertical_projection)]
fn reject_vertical_projection() {
    let chords = [ValuedChord::on_axis::<false>(2, 1, 3, 7)];
    let indices = [0u16];
    let mut output = crate::optimal::matching::ChordBuffer::<VerticalCut>::new(
        VerticalCut { line: 0, start: 0, end: 0 },
    );
    let result = super::select::fill_cuts(&chords, &indices, &mut output);
    assert(result.is_ok());
    assert(output@[0].start == 2);
}

} // verus!
}

#[cfg(verus_only)]
mod event_proof {
    //! 原点事件表的生存期、到期位和逐线非重叠关系；全部取自真实 bucket 存储。

    use super::{
        AxisEventSweep, AxisIntervals, Interval, IntervalBucket, LineRange, proof as axis,
    };
    use vstd::prelude::*;

    verus! {

pub(super) proof fn union_empty(a: u64, b: u64)
    ensures
        a | b == 0 ==> a == 0 && b == 0,
{
    assert(a | b == 0 ==> a == 0 && b == 0) by (bit_vector);
}

pub(super) open spec fn present(buckets: Seq<IntervalBucket>, id: int) -> bool {
    0 <= id < 4096 && axis::bit(buckets[id / 64].starts, (id % 64) as u64)
}

pub(super) open spec fn end_line(buckets: Seq<IntervalBucket>, id: int) -> int {
    id / 64 + buckets[id / 64].items@[id % 64].end - buckets[id / 64].items@[id % 64].start
}

pub(super) open spec fn domain(buckets: Seq<IntervalBucket>) -> bool {
    buckets.len() == 64 && (forall|line: int| 0 <= line < 64 ==> #[trigger] buckets[line].valid())
        && (forall|id: int| #[trigger] present(buckets, id) ==> end_line(buckets, id) <= 64)
}

pub(super) open spec fn covers(buckets: Seq<IntervalBucket>, id: int, line: int, pos: int) -> bool {
    present(buckets, id) && id / 64 <= line < end_line(buckets, id) && buckets[id / 64].items@[id
        % 64].start <= pos < buckets[id / 64].items@[id % 64].end
}

pub(super) open spec fn overlap(buckets: Seq<IntervalBucket>) -> bool {
    exists|e: int, f: int, line: int, pos: int|
        e != f && #[trigger] covers(buckets, e, line, pos) && #[trigger] covers(
            buckets,
            f,
            line,
            pos,
        )
}

pub(super) open spec fn processed(
    buckets: Seq<IntervalBucket>,
    id: int,
    line: int,
    remaining: u64,
) -> bool {
    present(buckets, id) && (id / 64 < line || id / 64 == line && !axis::bit(
        remaining,
        (id % 64) as u64,
    ))
}

pub(super) open spec fn live(
    buckets: Seq<IntervalBucket>,
    id: int,
    line: int,
    remaining: u64,
) -> bool {
    processed(buckets, id, line, remaining) && line < end_line(buckets, id)
}

pub(super) open spec fn model(
    buckets: Seq<IntervalBucket>,
    state: &AxisEventSweep,
    line: int,
    remaining: u64,
) -> bool {
    domain(buckets) && -1 <= line < 64 && state.active.valid() && (if line < 0 {
        remaining == 0
    } else {
        remaining & !buckets[line].starts == 0
    }) && (forall|slot: u64|
        slot < 64 ==> #[trigger] axis::bit(state.active.starts, slot) == exists|id: int| #[trigger]
            live(buckets, id, line, remaining) && id % 64 == slot) && (forall|id: int| #[trigger]
        live(buckets, id, line, remaining) ==> state.active.items@[id % 64] == buckets[id
            / 64].items@[id % 64]) && (forall|e: int, f: int| #[trigger]
        live(buckets, e, line, remaining) && #[trigger] live(buckets, f, line, remaining) && e % 64
            == f % 64 ==> e == f) && (forall|end: int, slot: u64|
        0 <= end < 64 && slot < 64 ==> #[trigger] axis::bit(state.end_masks@[end], slot) == exists|
            id: int,
        | #[trigger]
            processed(buckets, id, line, remaining) && end_line(buckets, id) == end && id % 64
                == slot)
}

pub(super) proof fn started(buckets: Seq<IntervalBucket>, state: &AxisEventSweep)
    requires
        domain(buckets),
        state.active.valid(),
        state.active.starts == 0,
        forall|line: int| 0 <= line < 64 ==> #[trigger] state.end_masks@[line] == 0,
    ensures
        model(buckets, state, -1, 0),
{
    assert forall|slot: u64| slot < 64 implies !#[trigger] axis::bit(state.active.starts, slot) by {
        assert((0u64 >> slot) & 1 == 0) by (bit_vector)
            requires
                slot < 64,
        ;
    }
    assert forall|end: int, slot: u64| 0 <= end < 64 && slot < 64 implies !#[trigger] axis::bit(
        state.end_masks@[end],
        slot,
    ) by {
        assert(state.end_masks@[end] == 0);
        assert((0u64 >> slot) & 1 == 0) by (bit_vector)
            requires
                slot < 64,
        ;
    }
}

pub(super) proof fn event_bounds(buckets: Seq<IntervalBucket>, id: int)
    requires
        domain(buckets),
        present(buckets, id),
    ensures
        0 <= id / 64 < 64,
        0 <= id % 64 < 64,
        axis::interval_valid(buckets[id / 64].items@[id % 64]),
        buckets[id / 64].items@[id % 64].start == id % 64,
        id / 64 < end_line(buckets, id) <= 64,
{
    assert(buckets[id / 64].valid());
}

pub(super) proof fn expired(
    buckets: Seq<IntervalBucket>,
    before: &AxisEventSweep,
    after: &AxisEventSweep,
    line: usize,
)
    requires
        line < 64,
        model(buckets, before, line as int - 1, 0),
        after.active.items@ == before.active.items@,
        after.end_masks@ == before.end_masks@,
        after.active.starts == before.active.starts & !before.end_masks@[line as int],
    ensures
        model(buckets, after, line as int, buckets[line as int].starts),
{
    let pending = buckets[line as int].starts;
    let previous = before.active.starts;
    let expires = before.end_masks@[line as int];
    let next = after.active.starts;
    assert(pending & !pending == 0) by (bit_vector);
    assert forall|id: int| #[trigger]
        processed(buckets, id, line as int, pending) <==> processed(
            buckets,
            id,
            line as int - 1,
            0,
        ) by {
        if id / 64 == line {
            assert(axis::bit(pending, (id % 64) as u64) == present(buckets, id));
        } else if present(buckets, id) {
            let slot = (id % 64) as u64;
            assert(!axis::bit(0, slot)) by (bit_vector);
        }
    }
    assert forall|slot: u64| slot < 64 implies #[trigger] axis::bit(next, slot) == exists|id: int|
     #[trigger]
        live(buckets, id, line as int, pending) && id % 64 == slot by {
        assert(axis::bit(next, slot) == (axis::bit(previous, slot) && !axis::bit(expires, slot)))
            by (bit_vector)
            requires
                slot < 64,
                next == previous & !expires,
        ;
        if axis::bit(next, slot) {
            let id = choose|id: int| #[trigger]
                live(buckets, id, line as int - 1, 0) && id % 64 == slot;
            if end_line(buckets, id) == line {
                assert(axis::bit(expires, slot));
            }
            assert(live(buckets, id, line as int, pending));
        }
        if exists|id: int| #[trigger] live(buckets, id, line as int, pending) && id % 64 == slot {
            let id = choose|id: int| #[trigger]
                live(buckets, id, line as int, pending) && id % 64 == slot;
            assert(live(buckets, id, line as int - 1, 0));
            assert(axis::bit(previous, slot));
            if axis::bit(expires, slot) {
                let prior = choose|prior: int| #[trigger]
                    processed(buckets, prior, line as int - 1, 0) && end_line(buckets, prior)
                        == line && prior % 64 == slot;
                assert(live(buckets, prior, line as int - 1, 0));
                assert(prior == id);
            }
        }
    }
    assert forall|slot: u64|
        slot < 64 && #[trigger] axis::bit(next, slot) implies after.active.items@[slot as int].start
        == slot && axis::interval_valid(after.active.items@[slot as int]) by {
        assert(axis::bit(previous, slot)) by (bit_vector)
            requires
                next == previous & !expires,
                (next >> slot) & 1 == 1,
        ;
    }
    assert forall|id: int| #[trigger]
        live(buckets, id, line as int, pending) implies after.active.items@[id % 64] == buckets[id
        / 64].items@[id % 64] by {
        assert(live(buckets, id, line as int - 1, 0));
    }
    assert(after.active.valid());
    assert forall|e: int, f: int| #[trigger]
        live(buckets, e, line as int, pending) && #[trigger] live(buckets, f, line as int, pending)
            && e % 64 == f % 64 implies e == f by {
        assert(live(buckets, e, line as int - 1, 0));
        assert(live(buckets, f, line as int - 1, 0));
    }
    assert forall|end: int, slot: u64| 0 <= end < 64 && slot < 64 implies #[trigger] axis::bit(
        after.end_masks@[end],
        slot,
    ) == exists|id: int| #[trigger]
        processed(buckets, id, line as int, pending) && end_line(buckets, id) == end && id % 64
            == slot by {
        if axis::bit(after.end_masks@[end], slot) {
            let id = choose|id: int| #[trigger]
                processed(buckets, id, line as int - 1, 0) && end_line(buckets, id) == end && id
                    % 64 == slot;
            assert(processed(buckets, id, line as int, pending));
        }
        if exists|id: int| #[trigger]
            processed(buckets, id, line as int, pending) && end_line(buckets, id) == end && id % 64
                == slot {
            let id = choose|id: int| #[trigger]
                processed(buckets, id, line as int, pending) && end_line(buckets, id) == end && id
                    % 64 == slot;
            assert(processed(buckets, id, line as int - 1, 0));
        }
    }
}

pub(super) proof fn collision(
    buckets: Seq<IntervalBucket>,
    state: &AxisEventSweep,
    line: usize,
    remaining: u64,
    slot: u64,
)
    requires
        line < 64,
        model(buckets, state, line as int, remaining),
        slot < 64,
        axis::bit(remaining, slot),
        axis::bit(state.active.starts, slot),
    ensures
        overlap(buckets),
{
    let prior = choose|id: int| #[trigger]
        live(buckets, id, line as int, remaining) && id % 64 == slot;
    let id = line as int * 64 + slot;
    assert(id / 64 == line && id % 64 == slot) by (nonlinear_arith)
        requires
            line < 64,
            slot < 64,
            id == line as int * 64 + slot,
    ;
    let mask = buckets[line as int].starts;
    assert(axis::bit(mask, slot)) by (bit_vector)
        requires
            slot < 64,
            (remaining >> slot) & 1 == 1,
            remaining & !mask == 0,
    ;
    event_bounds(buckets, id);
    event_bounds(buckets, prior);
    assert(id != prior);
    assert(covers(buckets, id, line as int, slot as int));
    assert(covers(buckets, prior, line as int, slot as int));
}

pub(super) proof fn selected(
    buckets: Seq<IntervalBucket>,
    state: &AxisEventSweep,
    line: usize,
    remaining: u64,
    slot: u64,
)
    requires
        line < 64,
        model(buckets, state, line as int, remaining),
        remaining != 0,
        slot == vstd::std_specs::bits::u64_trailing_zeros(remaining),
    ensures
        slot < 64,
        axis::bit(remaining, slot),
        present(buckets, line as int * 64 + slot),
        buckets[line as int].items@[slot as int].start == slot,
        axis::interval_valid(buckets[line as int].items@[slot as int]),
        line < end_line(buckets, line as int * 64 + slot) <= 64,
{
    vstd::std_specs::bits::axiom_u64_trailing_zeros(remaining);
    assert(axis::bit(remaining, slot));
    let mask = buckets[line as int].starts;
    assert(axis::bit(mask, slot)) by (bit_vector)
        requires
            slot < 64,
            (remaining >> slot) & 1 == 1,
            remaining & !mask == 0,
    ;
    let id = line as int * 64 + slot;
    assert(id / 64 == line && id % 64 == slot) by (nonlinear_arith)
        requires
            line < 64,
            slot < 64,
            id == line as int * 64 + slot,
    ;
    event_bounds(buckets, id);
}

pub(super) proof fn inserted(
    buckets: Seq<IntervalBucket>,
    before: &AxisEventSweep,
    after: &AxisEventSweep,
    line: usize,
    remaining: u64,
    next: u64,
    slot: u64,
)
    requires
        line < 64,
        model(buckets, before, line as int, remaining),
        remaining != 0,
        slot == vstd::std_specs::bits::u64_trailing_zeros(remaining),
        next == remaining & ((remaining - 1) as u64),
        !axis::bit(before.active.starts, slot),
        after.active.valid(),
        after.active.starts == before.active.starts | (1u64 << slot),
        after.active.items@ == before.active.items@.update(
            slot as int,
            buckets[line as int].items@[slot as int],
        ),
        after.end_masks@ == if end_line(buckets, line as int * 64 + slot) < 64 {
            before.end_masks@.update(
                end_line(buckets, line as int * 64 + slot),
                before.end_masks@[end_line(buckets, line as int * 64 + slot)] | (1u64 << slot),
            )
        } else {
            before.end_masks@
        },
    ensures
        model(buckets, after, line as int, next),
        next < remaining,
{
    selected(buckets, before, line, remaining, slot);
    axis::cleared_lowest(remaining, slot, next);
    let id = line as int * 64 + slot;
    assert(id / 64 == line && id % 64 == slot) by (nonlinear_arith)
        requires
            line < 64,
            slot < 64,
            id == line as int * 64 + slot,
    ;
    let raw = buckets[line as int].starts;
    assert(next & !raw == 0) by (bit_vector)
        requires
            remaining & !raw == 0,
            next == remaining & ((remaining - 1) as u64),
    ;
    assert forall|e: int| #[trigger]
        processed(buckets, e, line as int, next) <==> processed(buckets, e, line as int, remaining)
            || e == id by {
        if present(buckets, e) && e / 64 == line {
            assert(e == e / 64 * 64 + e % 64);
            assert(axis::bit(next, (e % 64) as u64) <==> axis::bit(remaining, (e % 64) as u64) && e
                % 64 != slot);
        }
    }
    assert forall|e: int| #[trigger]
        live(buckets, e, line as int, next) <==> live(buckets, e, line as int, remaining) || e
            == id by {
        assert(processed(buckets, e, line as int, next) <==> processed(
            buckets,
            e,
            line as int,
            remaining,
        ) || e == id);
    }
    let mask = before.active.starts;
    let updated = after.active.starts;
    assert forall|p: u64| p < 64 implies #[trigger] axis::bit(updated, p) == exists|e: int|
     #[trigger]
        live(buckets, e, line as int, next) && e % 64 == p by {
        assert(axis::bit(updated, p) == (axis::bit(mask, p) || p == slot)) by (bit_vector)
            requires
                p < 64,
                slot < 64,
                updated == mask | (1u64 << slot),
        ;
        if axis::bit(mask, p) {
            let e = choose|e: int| #[trigger]
                live(buckets, e, line as int, remaining) && e % 64 == p;
            assert(live(buckets, e, line as int, next));
        }
        if p == slot {
            assert(live(buckets, id, line as int, next));
        }
        if exists|e: int| #[trigger] live(buckets, e, line as int, next) && e % 64 == p {
            let e = choose|e: int| #[trigger] live(buckets, e, line as int, next) && e % 64 == p;
            if e != id {
                assert(live(buckets, e, line as int, remaining));
                assert(axis::bit(mask, p));
            }
        }
    }
    assert forall|e: int| #[trigger]
        live(buckets, e, line as int, next) implies after.active.items@[e % 64] == buckets[e
        / 64].items@[e % 64] by {
        if e != id {
            assert(live(buckets, e, line as int, remaining));
            assert(axis::bit(before.active.starts, (e % 64) as u64));
            assert(e % 64 != slot);
        }
    }
    assert forall|e: int, f: int| #[trigger]
        live(buckets, e, line as int, next) && #[trigger] live(buckets, f, line as int, next) && e
            % 64 == f % 64 implies e == f by {
        if e != id && f != id {
            assert(live(buckets, e, line as int, remaining));
            assert(live(buckets, f, line as int, remaining));
        } else if e != f {
            let old = if e == id {
                f
            } else {
                e
            };
            assert(live(buckets, old, line as int, remaining));
            assert(axis::bit(before.active.starts, slot));
        }
    }
    let end_at = end_line(buckets, id);
    assert forall|end: int, p: u64| 0 <= end < 64 && p < 64 implies #[trigger] axis::bit(
        after.end_masks@[end],
        p,
    ) == exists|e: int| #[trigger]
        processed(buckets, e, line as int, next) && end_line(buckets, e) == end && e % 64 == p by {
        if end == end_at {
            let old = before.end_masks@[end];
            let updated = after.end_masks@[end];
            assert(axis::bit(updated, p) == (axis::bit(old, p) || p == slot)) by (bit_vector)
                requires
                    p < 64,
                    slot < 64,
                    updated == old | (1u64 << slot),
            ;
        }
        if axis::bit(before.end_masks@[end], p) {
            let e = choose|e: int| #[trigger]
                processed(buckets, e, line as int, remaining) && end_line(buckets, e) == end && e
                    % 64 == p;
            assert(processed(buckets, e, line as int, next));
        }
        if end == end_at && p == slot {
            assert(processed(buckets, id, line as int, next));
        }
        if exists|e: int| #[trigger]
            processed(buckets, e, line as int, next) && end_line(buckets, e) == end && e % 64 == p {
            let e = choose|e: int| #[trigger]
                processed(buckets, e, line as int, next) && end_line(buckets, e) == end && e % 64
                    == p;
            if e != id {
                assert(processed(buckets, e, line as int, remaining));
                assert(axis::bit(before.end_masks@[end], p));
            }
        }
    }
}

pub(super) open spec fn masked(bucket: &IntervalBucket, mask: u64) -> IntervalBucket {
    IntervalBucket { items: bucket.items, starts: mask }
}

pub(super) open spec fn ordered_prefix(
    bucket: &IntervalBucket,
    output: Seq<Interval>,
    remaining: u64,
    previous_end: u8,
) -> bool {
    bucket.valid() && remaining & !bucket.starts == 0 && axis::line_valid(output) && output.len()
        <= vstd::std_specs::bits::u64_trailing_zeros(remaining) && masked(
        bucket,
        bucket.starts & !remaining,
    ).disjoint() && (forall|p: u64, q: u64|
        p < 64 && q < 64 && #[trigger] axis::bit(bucket.starts & !remaining, p)
            && #[trigger] axis::bit(remaining, q) ==> p < q) && (forall|p: u64|
        p < 64 && #[trigger] axis::bit(bucket.starts & !remaining, p)
            ==> bucket.items@[p as int].end <= previous_end) && (previous_end == 0 || exists|p: u64|

        p < 64 && #[trigger] axis::bit(bucket.starts & !remaining, p) && bucket.items@[p as int].end
            == previous_end) && (forall|pos: int|
        0 <= pos < 64 ==> #[trigger] axis::line_value(output, pos) == axis::masked_value(
            bucket.items@,
            bucket.starts & !remaining,
            pos,
        ))
}

pub(super) proof fn ordered_started(bucket: &IntervalBucket)
    requires
        bucket.valid(),
    ensures
        ordered_prefix(bucket, Seq::empty(), bucket.starts, 0),
{
    axis::lowest(bucket.starts);
    let raw = bucket.starts;
    assert(raw & !raw == 0) by (bit_vector);
    assert forall|p: u64| p < 64 implies !#[trigger] axis::bit(0, p) by {
        assert((0u64 >> p) & 1 == 0) by (bit_vector);
    }
}

pub(super) proof fn ordered_selected(
    bucket: &IntervalBucket,
    output: Seq<Interval>,
    remaining: u64,
    previous_end: u8,
    slot: u64,
)
    requires
        ordered_prefix(bucket, output, remaining, previous_end),
        remaining != 0,
        slot == vstd::std_specs::bits::u64_trailing_zeros(remaining),
    ensures
        slot < 64,
        axis::bit(bucket.starts, slot),
        bucket.items@[slot as int].start == slot,
        axis::interval_valid(bucket.items@[slot as int]),
        previous_end > bucket.items@[slot as int].start ==> !bucket.disjoint(),
        bucket.disjoint() ==> previous_end <= bucket.items@[slot as int].start,
        previous_end <= bucket.items@[slot as int].start ==> axis::appendable(
            output,
            bucket.items@[slot as int],
        ),
{
    vstd::std_specs::bits::axiom_u64_trailing_zeros(remaining);
    assert(axis::bit(remaining, slot));
    let raw = bucket.starts;
    assert(axis::bit(raw, slot)) by (bit_vector)
        requires
            slot < 64,
            (remaining >> slot) & 1 == 1,
            remaining & !raw == 0,
    ;
    if previous_end > bucket.items@[slot as int].start {
        let p = choose|p: u64|
            p < 64 && #[trigger] axis::bit(raw & !remaining, p) && bucket.items@[p as int].end
                == previous_end;
        assert(p < slot);
        assert(axis::bit(raw, p)) by (bit_vector)
            requires
                (raw & !remaining) >> p & 1 == 1,
        ;
    }
    if previous_end <= bucket.items@[slot as int].start {
        assert forall|i: int| 0 <= i < output.len() implies #[trigger] output[i].end
            <= bucket.items@[slot as int].start by {
            assert(axis::interval_valid(output[i]));
            let pos = output[i].end as int - 1;
            axis::value_at(output, pos, i);
            assert(axis::masked_value(bucket.items@, raw & !remaining, pos) != 0);
            let p = choose|p: u64|
                p < 64 && #[trigger] axis::bit(raw & !remaining, p) && bucket.items@[p as int].start
                    <= pos < bucket.items@[p as int].end;
            assert(output[i].end <= previous_end);
        }
    }
}

pub(super) proof fn ordered_advanced(
    bucket: &IntervalBucket,
    before: Seq<Interval>,
    after: Seq<Interval>,
    remaining: u64,
    next: u64,
    previous_end: u8,
    slot: u64,
)
    requires
        ordered_prefix(bucket, before, remaining, previous_end),
        remaining != 0,
        slot == vstd::std_specs::bits::u64_trailing_zeros(remaining),
        next == remaining & ((remaining - 1) as u64),
        previous_end <= bucket.items@[slot as int].start,
        after == axis::merged(before, bucket.items@[slot as int]),
    ensures
        ordered_prefix(bucket, after, next, bucket.items@[slot as int].end),
        next < remaining,
{
    ordered_selected(bucket, before, remaining, previous_end, slot);
    axis::cleared_lowest(remaining, slot, next);
    let raw = bucket.starts;
    let old_done = raw & !remaining;
    let done = raw & !next;
    assert(raw & (1u64 << slot) != 0) by (bit_vector)
        requires
            slot < 64,
            (raw >> slot) & 1 == 1,
    ;
    assert(done == old_done | (1u64 << slot)) by (bit_vector)
        requires
            slot < 64,
            (remaining >> slot) & 1 == 1,
            raw & (1u64 << slot) != 0,
            done == raw & !next,
            old_done == raw & !remaining,
            next == remaining & ((remaining - 1) as u64),
            remaining << ((64 - slot) as u64) == 0,
    ;
    assert(next & !raw == 0) by (bit_vector)
        requires
            remaining & !raw == 0,
            next == remaining & ((remaining - 1) as u64),
    ;
    assert forall|p: u64| p < 64 implies #[trigger] axis::bit(done, p) == (axis::bit(old_done, p)
        || p == slot) by {
        assert(((done >> p) & 1 == 1) == (((old_done >> p) & 1 == 1) || p == slot)) by (bit_vector)
            requires
                p < 64,
                slot < 64,
                done == old_done | (1u64 << slot),
        ;
    }
    assert forall|p: u64, q: u64|
        p < q < 64 && #[trigger] axis::bit(done, p) && #[trigger] axis::bit(
            done,
            q,
        ) implies bucket.items@[p as int].end <= q by {
        if p != slot && q != slot {
            assert(axis::bit(old_done, p));
            assert(axis::bit(old_done, q));
            assert(masked(bucket, old_done).disjoint());
            disjoint_at(&masked(bucket, old_done), p, q);
        } else if q == slot {
            assert(axis::bit(old_done, p));
            assert(bucket.items@[p as int].end <= previous_end);
        } else {
            assert(axis::bit(old_done, q));
            assert(axis::bit(remaining, slot));
            assert(q < slot);
        }
    }
    assert forall|p: u64|
        p < 64 && #[trigger] axis::bit(done, p) implies bucket.items@[p as int].start == p
        && axis::interval_valid(bucket.items@[p as int]) by {
        assert(axis::bit(raw, p)) by (bit_vector)
            requires
                done == raw & !next,
                (done >> p) & 1 == 1,
        ;
    }
    assert(masked(bucket, done).disjoint());
    assert forall|p: u64, q: u64|
        p < 64 && q < 64 && #[trigger] axis::bit(done, p) && #[trigger] axis::bit(next, q) implies p
        < q by {
        assert(axis::bit(remaining, q));
        if p == slot {
            assert(slot < q);
        } else {
            assert(axis::bit(old_done, p));
        }
    }
    axis::merge_properties(before, bucket.items@[slot as int]);
    assert(after.len() <= slot + 1);
    vstd::std_specs::bits::axiom_u64_trailing_zeros(next);
    if next != 0 {
        assert(axis::bit(next, vstd::std_specs::bits::u64_trailing_zeros(next) as u64));
    }
    assert(slot < vstd::std_specs::bits::u64_trailing_zeros(next));
    assert forall|p: u64|
        p < 64 && #[trigger] axis::bit(done, p) implies bucket.items@[p as int].end
        <= bucket.items@[slot as int].end by {
        if p != slot {
            assert(bucket.items@[p as int].end <= previous_end);
        }
    }
    assert(axis::bit(done, slot));
    assert forall|pos: int| 0 <= pos < 64 implies #[trigger] axis::line_value(after, pos)
        == axis::masked_value(bucket.items@, done, pos) by {
        assert(old_done & !done == 0) by (bit_vector)
            requires
                done == old_done | (1u64 << slot),
        ;
        axis::masked_insert(&masked(bucket, done), old_done, slot, pos);
    }
}

proof fn disjoint_at(bucket: &IntervalBucket, p: u64, q: u64)
    requires
        bucket.disjoint(),
        p < q < 64,
        axis::bit(bucket.starts, p),
        axis::bit(bucket.starts, q),
    ensures
        bucket.items@[p as int].end <= q,
{
}

pub(super) proof fn ordered_complete(
    bucket: &IntervalBucket,
    output: Seq<Interval>,
    previous_end: u8,
)
    requires
        ordered_prefix(bucket, output, 0, previous_end),
    ensures
        bucket.disjoint(),
        axis::line_valid(output),
        output.len() <= 64,
        forall|pos: int|
            0 <= pos < 64 ==> #[trigger] axis::line_value(output, pos) == axis::bucket_value(
                bucket,
                pos,
            ),
{
    let raw = bucket.starts;
    assert(raw & !0u64 == raw) by (bit_vector);
    assert(masked(bucket, raw) == *bucket);
}

pub(super) open spec fn line_disjoint(buckets: Seq<IntervalBucket>, line: int) -> bool {
    forall|e: int, f: int, pos: int| #[trigger]
        covers(buckets, e, line, pos) && #[trigger] covers(buckets, f, line, pos) ==> e == f
}

pub(super) open spec fn value_at(buckets: Seq<IntervalBucket>, line: int, pos: int) -> u16 {
    if exists|id: int| #[trigger] covers(buckets, id, line, pos) {
        let id = choose|id: int| #[trigger] covers(buckets, id, line, pos);
        buckets[id / 64].items@[id % 64].value
    } else {
        0
    }
}

pub(super) proof fn selected_value(buckets: Seq<IntervalBucket>, id: int, line: int, pos: int)
    requires
        !overlap(buckets),
        covers(buckets, id, line, pos),
    ensures
        value_at(buckets, line, pos) == buckets[id / 64].items@[id % 64].value,
{
    let other = choose|other: int| #[trigger] covers(buckets, other, line, pos);
    assert(other == id);
}

proof fn covered_is_live(buckets: Seq<IntervalBucket>, id: int, line: int, pos: int)
    requires
        covers(buckets, id, line, pos),
    ensures
        live(buckets, id, line, 0),
{
    let slot = (id % 64) as u64;
    assert((0u64 >> slot) & 1 == 0) by (bit_vector);
}

pub(super) proof fn active_overlap(buckets: Seq<IntervalBucket>, state: &AxisEventSweep, line: int)
    requires
        model(buckets, state, line, 0),
        0 <= line < 64,
        !state.active.disjoint(),
    ensures
        overlap(buckets),
{
    let (p, q) = choose|p: u64, q: u64|
        p < q < 64 && #[trigger] axis::bit(state.active.starts, p) && #[trigger] axis::bit(
            state.active.starts,
            q,
        ) && state.active.items@[p as int].end > q;
    let e = choose|e: int| #[trigger] live(buckets, e, line, 0) && e % 64 == p;
    let f = choose|f: int| #[trigger] live(buckets, f, line, 0) && f % 64 == q;
    assert(state.active.items@[p as int].start == p);
    assert(state.active.items@[q as int].start == q);
    assert(covers(buckets, e, line, q as int));
    assert(covers(buckets, f, line, q as int));
}

pub(super) proof fn active_disjoint(buckets: Seq<IntervalBucket>, state: &AxisEventSweep, line: int)
    requires
        model(buckets, state, line, 0),
        0 <= line < 64,
        !overlap(buckets),
    ensures
        state.active.disjoint(),
{
    if !state.active.disjoint() {
        active_overlap(buckets, state, line);
    }
}

pub(super) proof fn active_values(buckets: Seq<IntervalBucket>, state: &AxisEventSweep, line: int)
    requires
        model(buckets, state, line, 0),
        0 <= line < 64,
        state.active.disjoint(),
    ensures
        line_disjoint(buckets, line),
        forall|pos: int|
            0 <= pos < 64 ==> #[trigger] axis::bucket_value(&state.active, pos) == value_at(
                buckets,
                line,
                pos,
            ),
{
    let mask = state.active.starts;
    assert(mask & !mask == 0) by (bit_vector);
    assert forall|e: int, f: int, pos: int| #[trigger]
        covers(buckets, e, line, pos) && #[trigger] covers(buckets, f, line, pos) implies e
        == f by {
        covered_is_live(buckets, e, line, pos);
        covered_is_live(buckets, f, line, pos);
        let p = (e % 64) as u64;
        let q = (f % 64) as u64;
        assert(axis::bit(mask, p));
        assert(axis::bit(mask, q));
        if p < q {
            disjoint_at(&state.active, p, q);
        } else if q < p {
            disjoint_at(&state.active, q, p);
        }
        assert(p == q);
    }
    assert forall|pos: int| 0 <= pos < 64 implies #[trigger] axis::bucket_value(&state.active, pos)
        == value_at(buckets, line, pos) by {
        if exists|id: int| #[trigger] covers(buckets, id, line, pos) {
            let id = choose|id: int| #[trigger] covers(buckets, id, line, pos);
            covered_is_live(buckets, id, line, pos);
            let slot = (id % 64) as u64;
            assert(axis::bit(mask, slot));
            axis::masked_at(&state.active, mask, slot, pos);
        } else {
            assert forall|p: u64| p < 64 && #[trigger] axis::bit(mask, p) implies !(
            state.active.items@[p as int].start <= pos < state.active.items@[p as int].end) by {
                if state.active.items@[p as int].start <= pos < state.active.items@[p as int].end {
                    let id = choose|id: int| #[trigger] live(buckets, id, line, 0) && id % 64 == p;
                    assert(covers(buckets, id, line, pos));
                }
            }
        }
    }
}

pub(super) open spec fn progress(
    buckets: Seq<IntervalBucket>,
    state: &AxisEventSweep,
    output: &AxisIntervals,
    line: int,
    previous: LineRange,
) -> bool {
    domain(buckets) && 0 <= line <= 64 && model(buckets, state, line - 1, 0)
        && state.active.disjoint() && output.valid() && output.lines@.len() == 64
        && output.intervals@.len() <= line * 64 && output.range_valid(previous) && (if line == 0 {
        previous.start == 0 && previous.end == 0
    } else {
        previous == output.lines@[line - 1]
    }) && (forall|pos: int|
        0 <= pos < 64 ==> #[trigger] axis::line_value(
            output.intervals@.subrange(previous.start as int, previous.end as int),
            pos,
        ) == axis::bucket_value(&state.active, pos)) && (forall|i: int|
        0 <= i < line ==> #[trigger] line_disjoint(buckets, i)) && (forall|i: int, pos: int|
        0 <= i < line && 0 <= pos < 64 ==> #[trigger] axis::line_value(output.line_spec(i), pos)
            == value_at(buckets, i, pos)) && (forall|i: u64|
        0 < i < line && !#[trigger] axis::bit(output.boundaries, i) ==> output.line_spec(i as int)
            == output.line_spec(i as int - 1))
}

pub(super) proof fn progress_started(
    buckets: Seq<IntervalBucket>,
    state: &AxisEventSweep,
    output: &AxisIntervals,
)
    requires
        domain(buckets),
        model(buckets, state, -1, 0),
        state.active.starts == 0,
        output.valid(),
        output.lines@.len() == 64,
        output.intervals@.len() == 0,
        output.boundaries == 0,
    ensures
        progress(buckets, state, output, 0, LineRange { start: 0, end: 0 }),
{
    assert forall|slot: u64| slot < 64 implies !#[trigger] axis::bit(state.active.starts, slot) by {
        assert((0u64 >> slot) & 1 == 0) by (bit_vector);
    }
    assert(output.intervals@.subrange(0, 0) =~= Seq::<Interval>::empty());
}

pub(super) proof fn progress_completed(
    buckets: Seq<IntervalBucket>,
    state: &AxisEventSweep,
    output: &AxisIntervals,
    previous: LineRange,
)
    requires
        progress(buckets, state, output, 64, previous),
    ensures
        !overlap(buckets),
        output.valid(),
        output.lines@.len() == 64,
        output.boundaries_complete(),
        forall|line: int, pos: int|
            0 <= line < 64 && 0 <= pos < 64 ==> #[trigger] axis::line_value(
                output.line_spec(line),
                pos,
            ) == value_at(buckets, line, pos),
{
    if overlap(buckets) {
        let (e, f, line, pos) = choose|e: int, f: int, line: int, pos: int|
            e != f && #[trigger] covers(buckets, e, line, pos) && #[trigger] covers(
                buckets,
                f,
                line,
                pos,
            );
        event_bounds(buckets, e);
        event_bounds(buckets, f);
        assert(0 <= line < 64);
        assert(line_disjoint(buckets, line));
    }
}

pub(super) proof fn step_finished(
    buckets: Seq<IntervalBucket>,
    before: &AxisEventSweep,
    after: &AxisEventSweep,
    old_output: &AxisIntervals,
    output: &AxisIntervals,
    line: usize,
    previous: LineRange,
    range: LineRange,
)
    requires
        progress(buckets, before, old_output, line as int, previous),
        line < 64,
        model(buckets, after, line as int, 0),
        after.active.disjoint(),
        output.valid(),
        output.lines@.len() == 64,
        old_output.intervals@.len() <= output.intervals@.len() <= old_output.intervals@.len() + 64,
        output.intervals@.take(old_output.intervals@.len() as int) == old_output.intervals@,
        output.lines@ == old_output.lines@.update(line as int, range),
        forall|pos: int|
            0 <= pos < 64 ==> #[trigger] axis::line_value(output.line_spec(line as int), pos)
                == axis::bucket_value(&after.active, pos),
        output.boundaries == old_output.boundaries || output.boundaries == old_output.boundaries | (
        1u64 << line),
        !axis::bit(output.boundaries, line as u64) ==> range == previous,
    ensures
        progress(buckets, after, output, line as int + 1, range),
{
    active_values(buckets, after, line as int);
    axis::prefix_ranges(old_output.lines@, old_output.intervals@, output.intervals@);
    axis::boundary_kept(old_output.boundaries, output.boundaries, line as u64);
    assert(output.lines@[line as int] == range);
    assert(output.range_valid(output.lines@[line as int]));
    assert(output.range_valid(range));
    assert(output.line_spec(line as int) == output.intervals@.subrange(
        range.start as int,
        range.end as int,
    ));
    assert forall|pos: int| 0 <= pos < 64 implies #[trigger] axis::line_value(
        output.intervals@.subrange(range.start as int, range.end as int),
        pos,
    ) == axis::bucket_value(&after.active, pos) by {
        assert(axis::line_value(output.line_spec(line as int), pos) == axis::bucket_value(
            &after.active,
            pos,
        ));
    }
    assert forall|i: int, pos: int|
        0 <= i <= line && 0 <= pos < 64 implies #[trigger] axis::line_value(
        output.line_spec(i),
        pos,
    ) == value_at(buckets, i, pos) by {
        if i == line {
            assert(axis::bucket_value(&after.active, pos) == value_at(buckets, line as int, pos));
        } else {
            assert(output.lines@[i] == old_output.lines@[i]);
            assert(output.line_spec(i) == old_output.line_spec(i));
        }
    }
    assert forall|i: int| 0 <= i <= line implies #[trigger] line_disjoint(buckets, i) by {
        if i < line {
            assert(line_disjoint(buckets, i));
        }
    }
    assert forall|i: u64|
        0 < i <= line && !#[trigger] axis::bit(output.boundaries, i) implies output.line_spec(
        i as int,
    ) == output.line_spec(i as int - 1) by {
        if i == line {
            assert(output.lines@[line as int] == previous);
            assert(output.lines@[line as int - 1] == previous);
        } else {
            assert(!axis::bit(old_output.boundaries, i));
            assert(output.line_spec(i as int) == old_output.line_spec(i as int));
            assert(output.line_spec(i as int - 1) == old_output.line_spec(i as int - 1));
        }
    }
}

#[cfg(reject_events_expiry)]
fn reject_events_expiry(
    buckets: &[IntervalBucket; 64],
    state: &mut AxisEventSweep,
    line: usize,
    slot: u64,
)
    requires
        line < 64,
        slot < 64,
        model(buckets@, old(state), line as int - 1, 0),
        axis::bit(old(state).end_masks@[line as int], slot),
{
    let _ = state.expire_line(buckets, line);
    assert(axis::bit(state.active.starts, slot));
}

} // verus!
}

#[cfg(verus_only)]
mod failure_proof {
    //! 两种真实输入策略的首个失败位置与确定错误；不规定两种策略之间的优先级。

    use super::{QuadLeaf64, SparseQuadError, input_proof as input, proof as axis};
    use vstd::prelude::*;

    verus! {

pub(super) open spec fn raster_at(leaves: Seq<QuadLeaf64>, i: int, error: SparseQuadError) -> bool {
    0 <= i < leaves.len() && input::valid(leaves.take(i)) && input::checked(
        leaves.take(i + 1),
        Err(error),
    )
}

pub(super) open spec fn raster_error(leaves: Seq<QuadLeaf64>, error: SparseQuadError) -> bool {
    exists|i: int| #[trigger] raster_at(leaves, i, error)
}

pub(super) open spec fn seed_leaf(
    prefix: Seq<QuadLeaf64>,
    leaf: QuadLeaf64,
    error: SparseQuadError,
) -> bool {
    match error {
        SparseQuadError::LodOutOfRange
        | SparseQuadError::Misaligned
        | SparseQuadError::OutOfBounds => axis::leaf_checked(leaf, Err(error)),
        SparseQuadError::Overlap => axis::leaf_valid(leaf) && exists|i: int|
            0 <= i < prefix.len() && prefix[i].u == leaf.u && prefix[i].v == leaf.v,
        _ => false,
    }
}

pub(super) open spec fn seed_at(leaves: Seq<QuadLeaf64>, i: int, error: SparseQuadError) -> bool {
    0 <= i < leaves.len() && input::distinct_origins(leaves.take(i)) && seed_leaf(
        leaves.take(i),
        leaves[i],
        error,
    )
}

pub(super) open spec fn seed_error(leaves: Seq<QuadLeaf64>, error: SparseQuadError) -> bool {
    exists|i: int| #[trigger] seed_at(leaves, i, error)
}

pub(super) open spec fn failure_for(leaves: Seq<QuadLeaf64>) -> Option<SparseQuadError> {
    if leaves.len() >= super::dense::DENSE_LEAF_THRESHOLD {
        if exists|error: SparseQuadError| #[trigger] raster_error(leaves, error) {
            Some(choose|error: SparseQuadError| #[trigger] raster_error(leaves, error))
        } else {
            None
        }
    } else if exists|error: SparseQuadError| #[trigger] seed_error(leaves, error) {
        Some(choose|error: SparseQuadError| #[trigger] seed_error(leaves, error))
    } else if !input::valid(leaves) {
        Some(SparseQuadError::Overlap)
    } else {
        None
    }
}

pub(super) proof fn raster_failed(leaves: Seq<QuadLeaf64>, i: int, error: SparseQuadError)
    requires
        0 <= i < leaves.len(),
        input::valid(leaves.take(i)),
        input::checked(leaves.take(i + 1), Err(error)),
    ensures
        raster_error(leaves, error),
{
    assert(raster_at(leaves, i, error));
}

pub(super) proof fn seed_failed(leaves: Seq<QuadLeaf64>, i: int, error: SparseQuadError)
    requires
        0 <= i < leaves.len(),
        input::distinct_origins(leaves.take(i)),
        seed_leaf(leaves.take(i), leaves[i], error),
    ensures
        seed_error(leaves, error),
{
    assert(seed_at(leaves, i, error));
}

pub(super) proof fn origin_prefix(leaves: Seq<QuadLeaf64>, count: int)
    requires
        input::distinct_origins(leaves),
        0 <= count <= leaves.len(),
    ensures
        input::distinct_origins(leaves.take(count)),
{
    assert forall|i: int| 0 <= i < count implies #[trigger] axis::leaf_valid(
        leaves.take(count)[i],
    ) by {
        assert(leaves.take(count)[i] == leaves[i]);
    }
    assert forall|i: int, j: int| 0 <= i < j < count implies leaves.take(count)[i].u != leaves.take(
        count,
    )[j].u || leaves.take(count)[i].v != leaves.take(count)[j].v by {
        assert(leaves.take(count)[i] == leaves[i] && leaves.take(count)[j] == leaves[j]);
    }
}

pub(super) proof fn valid_origins(leaves: Seq<QuadLeaf64>)
    requires
        input::valid(leaves),
    ensures
        input::distinct_origins(leaves),
{
    assert forall|i: int, j: int| 0 <= i < j < leaves.len() implies leaves[i].u != leaves[j].u
        || leaves[i].v != leaves[j].v by {
        if leaves[i].u == leaves[j].u && leaves[i].v == leaves[j].v {
            assert(axis::leaf_valid(leaves[i]) && axis::leaf_valid(leaves[j]));
            let p = input::origin(leaves[i]);
            assert(input::covers(leaves[i], p) && input::covers(leaves[j], p));
        }
    }
}

pub(super) proof fn leaf_error_unique(
    leaf: QuadLeaf64,
    first: SparseQuadError,
    second: SparseQuadError,
)
    requires
        axis::leaf_checked(leaf, Err(first)),
        axis::leaf_checked(leaf, Err(second)),
    ensures
        first == second,
        !axis::leaf_valid(leaf),
{
    match first {
        SparseQuadError::LodOutOfRange => {},
        SparseQuadError::Misaligned => {},
        SparseQuadError::OutOfBounds => {},
        _ => {},
    }
}

spec fn compatible_leaf_error(leaf: QuadLeaf64, error: SparseQuadError) -> bool {
    if error == SparseQuadError::Overlap {
        axis::leaf_valid(leaf)
    } else {
        axis::leaf_checked(leaf, Err(error))
    }
}

proof fn compatible_error_unique(leaf: QuadLeaf64, first: SparseQuadError, second: SparseQuadError)
    requires
        compatible_leaf_error(leaf, first),
        compatible_leaf_error(leaf, second),
    ensures
        first == second,
{
    if first == SparseQuadError::Overlap {
        if second != SparseQuadError::Overlap {
            leaf_error_unique(leaf, second, second);
        }
    } else if second == SparseQuadError::Overlap {
        leaf_error_unique(leaf, first, first);
    } else {
        leaf_error_unique(leaf, first, second);
    }
}

/// 首个坏前缀的形状错误只能来自新叶子；覆盖冲突保证新叶子形状合法。
proof fn raster_leaf(leaves: Seq<QuadLeaf64>, i: int, error: SparseQuadError)
    requires
        raster_at(leaves, i, error),
    ensures
        compatible_leaf_error(leaves[i], error),
{
    let before = leaves.take(i);
    let after = leaves.take(i + 1);
    match error {
        SparseQuadError::LodOutOfRange
        | SparseQuadError::Misaligned
        | SparseQuadError::OutOfBounds => {
            let j = choose|j: int|
                0 <= j < after.len() && #[trigger] axis::leaf_checked(after[j], Err(error));
            if j < i {
                assert(after[j] == before[j]);
                assert(axis::leaf_valid(before[j]));
                leaf_error_unique(after[j], error, error);
            }
            assert(j == i && after[j] == leaves[i]);
        },
        SparseQuadError::Overlap => {
            let (a, b, p) = choose|a: int, b: int, p: int|
                0 <= a < b < after.len() && #[trigger] input::covers(after[a], p)
                    && #[trigger] input::covers(after[b], p);
            if b < i {
                assert(after[a] == before[a] && after[b] == before[b]);
            }
            assert(b == i && after[b] == leaves[i]);
        },
        _ => {},
    }
}

pub(super) proof fn raster_first(
    leaves: Seq<QuadLeaf64>,
    i: int,
    error: SparseQuadError,
    count: int,
)
    requires
        raster_at(leaves, i, error),
        i < count <= leaves.len(),
    ensures
        !input::valid(leaves.take(count)),
{
    input::checked_status(leaves.take(i + 1), Err(error));
    if input::valid(leaves.take(count)) {
        input::prefix_valid(leaves.take(count), i + 1);
        assert(leaves.take(count).take(i + 1) == leaves.take(i + 1));
    }
}

pub(super) proof fn raster_at_unique(
    leaves: Seq<QuadLeaf64>,
    i: int,
    first: SparseQuadError,
    j: int,
    second: SparseQuadError,
)
    requires
        raster_at(leaves, i, first),
        raster_at(leaves, j, second),
    ensures
        i == j,
        first == second,
{
    if i < j {
        raster_first(leaves, i, first, j);
    }
    if j < i {
        raster_first(leaves, j, second, i);
    }
    raster_leaf(leaves, i, first);
    raster_leaf(leaves, j, second);
    compatible_error_unique(leaves[i], first, second);
}

pub(super) proof fn raster_unique(
    leaves: Seq<QuadLeaf64>,
    first: SparseQuadError,
    second: SparseQuadError,
)
    requires
        raster_error(leaves, first),
        raster_error(leaves, second),
    ensures
        first == second,
{
    let i = choose|i: int| #[trigger] raster_at(leaves, i, first);
    let j = choose|j: int| #[trigger] raster_at(leaves, j, second);
    raster_at_unique(leaves, i, first, j, second);
}

proof fn shape_error(leaf: QuadLeaf64) -> (error: SparseQuadError)
    requires
        !axis::leaf_valid(leaf),
    ensures
        axis::leaf_checked(leaf, Err(error)),
{
    let size = crate::geometry::side(leaf.lod);
    if leaf.lod > 6 {
        SparseQuadError::LodOutOfRange
    } else if leaf.u % size != 0 || leaf.v % size != 0 {
        SparseQuadError::Misaligned
    } else {
        SparseQuadError::OutOfBounds
    }
}

pub(super) proof fn invalid_checked(leaves: Seq<QuadLeaf64>)
    requires
        !input::valid(leaves),
    ensures
        exists|error: SparseQuadError| #[trigger] input::checked(leaves, Err(error)),
{
    if forall|i: int| 0 <= i < leaves.len() ==> #[trigger] axis::leaf_valid(leaves[i]) {
        assert(input::checked(leaves, Err(SparseQuadError::Overlap)));
    } else {
        let i = choose|i: int| 0 <= i < leaves.len() && !#[trigger] axis::leaf_valid(leaves[i]);
        let error = shape_error(leaves[i]);
        assert(input::checked(leaves, Err(error)));
    }
}

spec fn valid_prefix(leaves: Seq<QuadLeaf64>, origins_only: bool) -> bool {
    if origins_only {
        input::distinct_origins(leaves)
    } else {
        input::valid(leaves)
    }
}

/// 两种输入策略共用前缀搜索，分别解释新叶子的失败原因。
proof fn first_bad_prefix(leaves: Seq<QuadLeaf64>, origins_only: bool) -> (i: int)
    requires
        !valid_prefix(leaves, origins_only),
    ensures
        0 <= i < leaves.len(),
        valid_prefix(leaves.take(i), origins_only),
        !valid_prefix(leaves.take(i + 1), origins_only),
    decreases leaves.len(),
{
    assert(leaves.len() > 0);
    let last = leaves.len() as int - 1;
    let prefix = leaves.take(last);
    if !valid_prefix(prefix, origins_only) {
        let i = first_bad_prefix(prefix, origins_only);
        assert(prefix.take(i) == leaves.take(i));
        assert(prefix.take(i + 1) == leaves.take(i + 1));
        i
    } else {
        assert(leaves.take(last + 1) == leaves);
        last
    }
}

pub(super) proof fn raster_complete(leaves: Seq<QuadLeaf64>)
    requires
        !input::valid(leaves),
    ensures
        exists|error: SparseQuadError| #[trigger] raster_error(leaves, error),
{
    let i = first_bad_prefix(leaves, false);
    let bad = leaves.take(i + 1);
    invalid_checked(bad);
    let error = choose|error: SparseQuadError| #[trigger] input::checked(bad, Err(error));
    raster_failed(leaves, i, error);
}

pub(super) proof fn seed_first(leaves: Seq<QuadLeaf64>, i: int, error: SparseQuadError, count: int)
    requires
        seed_at(leaves, i, error),
        i < count <= leaves.len(),
    ensures
        !input::distinct_origins(leaves.take(count)),
{
    let prefix = leaves.take(count);
    if input::distinct_origins(prefix) {
        assert(prefix[i] == leaves[i]);
        assert(axis::leaf_valid(leaves[i]));
        match error {
            SparseQuadError::Overlap => {
                let j = choose|j: int|
                    0 <= j < leaves.take(i).len() && leaves.take(i)[j].u == leaves[i].u
                        && leaves.take(i)[j].v == leaves[i].v;
                assert(prefix[j] == leaves.take(i)[j]);
            },
            _ => {
                leaf_error_unique(leaves[i], error, error);
            },
        }
    }
}

pub(super) proof fn seed_at_unique(
    leaves: Seq<QuadLeaf64>,
    i: int,
    first: SparseQuadError,
    j: int,
    second: SparseQuadError,
)
    requires
        seed_at(leaves, i, first),
        seed_at(leaves, j, second),
    ensures
        i == j,
        first == second,
{
    if i < j {
        seed_first(leaves, i, first, j);
    }
    if j < i {
        seed_first(leaves, j, second, i);
    }
    compatible_error_unique(leaves[i], first, second);
}

pub(super) proof fn seed_unique(
    leaves: Seq<QuadLeaf64>,
    first: SparseQuadError,
    second: SparseQuadError,
)
    requires
        seed_error(leaves, first),
        seed_error(leaves, second),
    ensures
        first == second,
{
    let i = choose|i: int| #[trigger] seed_at(leaves, i, first);
    let j = choose|j: int| #[trigger] seed_at(leaves, j, second);
    seed_at_unique(leaves, i, first, j, second);
}

pub(super) proof fn origins_no_seed(leaves: Seq<QuadLeaf64>)
    requires
        input::distinct_origins(leaves),
    ensures
        forall|error: SparseQuadError| !#[trigger] seed_error(leaves, error),
{
    assert forall|error: SparseQuadError| !#[trigger] seed_error(leaves, error) by {
        if seed_error(leaves, error) {
            let i = choose|i: int| #[trigger] seed_at(leaves, i, error);
            seed_first(leaves, i, error, leaves.len() as int);
            assert(leaves.take(leaves.len() as int) == leaves);
        }
    }
}

pub(super) proof fn seed_step(prefix: Seq<QuadLeaf64>, leaf: QuadLeaf64)
    requires
        input::distinct_origins(prefix),
        !input::distinct_origins(prefix.push(leaf)),
    ensures
        exists|error: SparseQuadError| #[trigger] seed_leaf(prefix, leaf, error),
{
    if !axis::leaf_valid(leaf) {
        let error = shape_error(leaf);
        assert(seed_leaf(prefix, leaf, error));
    } else {
        let after = prefix.push(leaf);
        assert forall|i: int| 0 <= i < after.len() implies #[trigger] axis::leaf_valid(
            after[i],
        ) by {
            if i < prefix.len() {
                assert(after[i] == prefix[i]);
            } else {
                assert(after[i] == leaf);
            }
        }
        let (i, j) = choose|i: int, j: int|
            0 <= i < j < after.len() && after[i].u == after[j].u && after[i].v == after[j].v;
        if j < prefix.len() {
            assert(after[i] == prefix[i] && after[j] == prefix[j]);
        }
        assert(j == prefix.len() && after[j] == leaf && after[i] == prefix[i]);
        assert(seed_leaf(prefix, leaf, SparseQuadError::Overlap));
    }
}

pub(super) proof fn seed_complete(leaves: Seq<QuadLeaf64>)
    requires
        !input::distinct_origins(leaves),
    ensures
        exists|error: SparseQuadError| #[trigger] seed_error(leaves, error),
{
    let i = first_bad_prefix(leaves, true);
    input::prefix_step(leaves, i);
    let prefix = leaves.take(i);
    seed_step(prefix, leaves[i]);
    let error = choose|error: SparseQuadError| #[trigger] seed_leaf(prefix, leaves[i], error);
    seed_failed(leaves, i, error);
}

pub(super) proof fn valid_result(leaves: Seq<QuadLeaf64>)
    requires
        input::valid(leaves),
    ensures
        failure_for(leaves).is_none(),
{
    valid_origins(leaves);
    origins_no_seed(leaves);
    assert forall|error: SparseQuadError| !#[trigger] raster_error(leaves, error) by {
        if raster_error(leaves, error) {
            let i = choose|i: int| #[trigger] raster_at(leaves, i, error);
            raster_first(leaves, i, error, leaves.len() as int);
            assert(leaves.take(leaves.len() as int) == leaves);
        }
    }
}

pub(super) proof fn raster_result(leaves: Seq<QuadLeaf64>, error: SparseQuadError)
    requires
        leaves.len() >= super::dense::DENSE_LEAF_THRESHOLD,
        raster_error(leaves, error),
    ensures
        failure_for(leaves) == Some(error),
{
    let selected = choose|selected: SparseQuadError| #[trigger] raster_error(leaves, selected);
    raster_unique(leaves, selected, error);
}

pub(super) proof fn seed_result(leaves: Seq<QuadLeaf64>, error: SparseQuadError)
    requires
        leaves.len() < super::dense::DENSE_LEAF_THRESHOLD,
        seed_error(leaves, error),
    ensures
        failure_for(leaves) == Some(error),
{
    let selected = choose|selected: SparseQuadError| #[trigger] seed_error(leaves, selected);
    seed_unique(leaves, selected, error);
}

pub(super) proof fn sweep_result(leaves: Seq<QuadLeaf64>)
    requires
        leaves.len() < super::dense::DENSE_LEAF_THRESHOLD,
        input::distinct_origins(leaves),
        !input::valid(leaves),
    ensures
        failure_for(leaves) == Some(SparseQuadError::Overlap),
{
    origins_no_seed(leaves);
}

pub(super) proof fn failure_status(leaves: Seq<QuadLeaf64>)
    ensures
        failure_for(leaves).is_none() == input::valid(leaves),
{
    if input::valid(leaves) {
        valid_result(leaves);
    } else if leaves.len() >= super::dense::DENSE_LEAF_THRESHOLD {
        raster_complete(leaves);
    }
}

} // verus!
}

#[cfg(verus_only)]
mod input_proof {
    //! 真实叶子列表的唯一像素覆盖；非法列表没有成功图像的语义承诺。

    use super::{
        Interval, IntervalBucket, QuadLeaf64, SparseQuadError, event_proof as events,
        failure_proof as failure, proof as axis,
    };
    use vstd::prelude::*;

    verus! {

pub(super) open spec fn covers(leaf: QuadLeaf64, p: int) -> bool {
    let side = crate::geometry::side(leaf.lod) as int;
    0 <= p < 4096 && axis::leaf_valid(leaf) && leaf.u <= p % 64 < leaf.u as int + side && leaf.v
        <= p / 64 < leaf.v as int + side
}

pub(super) open spec fn valid(leaves: Seq<QuadLeaf64>) -> bool {
    (forall|i: int| 0 <= i < leaves.len() ==> #[trigger] axis::leaf_valid(leaves[i])) && (forall|
        i: int,
        j: int,
        p: int,
    |
        0 <= i < j < leaves.len() && #[trigger] covers(leaves[i], p) ==> !#[trigger] covers(
            leaves[j],
            p,
        ))
}

pub(super) open spec fn value_at(leaves: Seq<QuadLeaf64>, p: int) -> u16 {
    if exists|i: int| 0 <= i < leaves.len() && #[trigger] covers(leaves[i], p) {
        let i = choose|i: int| 0 <= i < leaves.len() && #[trigger] covers(leaves[i], p);
        leaves[i].value@
    } else {
        0
    }
}

pub(super) open spec fn labels(leaves: Seq<QuadLeaf64>) -> Seq<u16> {
    Seq::new(4096, |p: int| value_at(leaves, p))
}

pub(super) open spec fn conflicts(leaves: Seq<QuadLeaf64>, leaf: QuadLeaf64) -> bool {
    exists|i: int, p: int|
        0 <= i < leaves.len() && #[trigger] covers(leaves[i], p) && #[trigger] covers(leaf, p)
}

pub(super) open spec fn checked(
    leaves: Seq<QuadLeaf64>,
    result: Result<(), SparseQuadError>,
) -> bool {
    match result {
        Ok(()) => valid(leaves),
        Err(
            error @ (SparseQuadError::LodOutOfRange
            | SparseQuadError::Misaligned
            | SparseQuadError::OutOfBounds),
        ) => exists|i: int|
            0 <= i < leaves.len() && #[trigger] axis::leaf_checked(leaves[i], Err(error)),
        Err(SparseQuadError::Overlap) => exists|i: int, j: int, p: int|
            0 <= i < j < leaves.len() && #[trigger] covers(leaves[i], p) && #[trigger] covers(
                leaves[j],
                p,
            ),
        _ => false,
    }
}

pub(super) proof fn prefix_valid(leaves: Seq<QuadLeaf64>, count: int)
    requires
        valid(leaves),
        0 <= count <= leaves.len(),
    ensures
        valid(leaves.take(count)),
{
    assert forall|i: int| 0 <= i < count implies #[trigger] axis::leaf_valid(
        leaves.take(count)[i],
    ) by {
        assert(leaves.take(count)[i] == leaves[i]);
    }
    assert forall|i: int, j: int, p: int|
        0 <= i < j < count && #[trigger] covers(
            leaves.take(count)[i],
            p,
        ) implies !#[trigger] covers(leaves.take(count)[j], p) by {
        assert(leaves.take(count)[i] == leaves[i] && leaves.take(count)[j] == leaves[j]);
    }
}

pub(super) proof fn invalid_prefix(leaves: Seq<QuadLeaf64>, count: int)
    requires
        0 <= count <= leaves.len(),
        !valid(leaves.take(count)),
    ensures
        !valid(leaves),
{
    if valid(leaves) {
        prefix_valid(leaves, count);
    }
}

pub(super) proof fn unique_cover(leaves: Seq<QuadLeaf64>, p: int, i: int, j: int)
    requires
        valid(leaves),
        0 <= i < leaves.len(),
        0 <= j < leaves.len(),
        covers(leaves[i], p),
        covers(leaves[j], p),
    ensures
        i == j,
{
}

pub(super) proof fn selected_value(leaves: Seq<QuadLeaf64>, p: int, i: int)
    requires
        valid(leaves),
        0 <= i < leaves.len(),
        covers(leaves[i], p),
    ensures
        value_at(leaves, p) == leaves[i].value@,
{
    let j = choose|j: int| 0 <= j < leaves.len() && #[trigger] covers(leaves[j], p);
    unique_cover(leaves, p, i, j);
}

pub(super) proof fn nonzero_covered(leaves: Seq<QuadLeaf64>, p: int)
    requires
        valid(leaves),
    ensures
        value_at(leaves, p) != 0 <==> exists|i: int|
            0 <= i < leaves.len() && #[trigger] covers(leaves[i], p),
{
    if exists|i: int| 0 <= i < leaves.len() && #[trigger] covers(leaves[i], p) {
        let i = choose|i: int| 0 <= i < leaves.len() && #[trigger] covers(leaves[i], p);
        selected_value(leaves, p, i);
        assert(leaves[i].value@ != 0);
    }
}

pub(super) proof fn append_valid(leaves: Seq<QuadLeaf64>, leaf: QuadLeaf64)
    requires
        valid(leaves),
        axis::leaf_valid(leaf),
        !conflicts(leaves, leaf),
    ensures
        valid(leaves.push(leaf)),
{
    let after = leaves.push(leaf);
    assert forall|i: int| 0 <= i < after.len() implies #[trigger] axis::leaf_valid(after[i]) by {
        if i < leaves.len() {
            assert(after[i] == leaves[i]);
        } else {
            assert(after[i] == leaf);
        }
    }
    assert forall|i: int, j: int, p: int|
        0 <= i < j < after.len() && #[trigger] covers(after[i], p) implies !#[trigger] covers(
        after[j],
        p,
    ) by {
        if j < leaves.len() {
            assert(after[i] == leaves[i] && after[j] == leaves[j]);
        } else {
            assert(i < leaves.len() && after[i] == leaves[i] && after[j] == leaf);
        }
    }
}

pub(super) proof fn append_value(leaves: Seq<QuadLeaf64>, leaf: QuadLeaf64, p: int)
    requires
        valid(leaves),
        axis::leaf_valid(leaf),
        !conflicts(leaves, leaf),
    ensures
        value_at(leaves.push(leaf), p) == if covers(leaf, p) {
            leaf.value@
        } else {
            value_at(leaves, p)
        },
{
    append_valid(leaves, leaf);
    let after = leaves.push(leaf);
    if covers(leaf, p) {
        selected_value(after, p, leaves.len() as int);
    } else if exists|i: int| 0 <= i < leaves.len() && #[trigger] covers(leaves[i], p) {
        let i = choose|i: int| 0 <= i < leaves.len() && #[trigger] covers(leaves[i], p);
        selected_value(leaves, p, i);
        selected_value(after, p, i);
    } else {
        assert forall|i: int| 0 <= i < after.len() implies !#[trigger] covers(after[i], p) by {
            if i < leaves.len() {
                assert(after[i] == leaves[i]);
            } else {
                assert(after[i] == leaf);
            }
        }
    }
}

pub(super) proof fn append_labels(leaves: Seq<QuadLeaf64>, leaf: QuadLeaf64)
    requires
        valid(leaves),
        axis::leaf_valid(leaf),
        !conflicts(leaves, leaf),
    ensures
        forall|p: int|
            0 <= p < 4096 ==> #[trigger] labels(leaves.push(leaf))[p] == if covers(leaf, p) {
                leaf.value@
            } else {
                labels(leaves)[p]
            },
{
    assert forall|p: int| 0 <= p < 4096 implies #[trigger] labels(leaves.push(leaf))[p]
        == if covers(leaf, p) {
        leaf.value@
    } else {
        labels(leaves)[p]
    } by {
        append_value(leaves, leaf, p);
    }
}

pub(super) proof fn empty_labels()
    ensures
        valid(Seq::empty()),
        labels(Seq::empty()) == Seq::new(4096, |_: int| 0u16),
{
    assert(labels(Seq::empty()) =~= Seq::new(4096, |_: int| 0u16));
}

pub(super) proof fn unit_bounds(leaf: QuadLeaf64)
    requires
        leaf.lod == 0,
    ensures
        axis::leaf_valid(leaf) <==> leaf.u < 64 && leaf.v < 64,
        ((leaf.u | leaf.v) < 64) <==> axis::leaf_valid(leaf),
{
    let u = leaf.u;
    let v = leaf.v;
    assert((u | v) < 64 <==> u < 64 && v < 64) by (bit_vector);
}

pub(super) open spec fn origin(leaf: QuadLeaf64) -> int {
    leaf.v as int * 64 + leaf.u
}

pub(super) proof fn unit_cover(leaf: QuadLeaf64, p: int)
    requires
        leaf.lod == 0,
        axis::leaf_valid(leaf),
    ensures
        0 <= origin(leaf) < 4096,
        covers(leaf, p) <==> p == origin(leaf),
{
    unit_bounds(leaf);
    assert(origin(leaf) / 64 == leaf.v as int && origin(leaf) % 64 == leaf.u as int)
        by (nonlinear_arith)
        requires
            leaf.u < 64,
            leaf.v < 64,
    ;
    if covers(leaf, p) {
        assert(p % 64 == leaf.u as int && p / 64 == leaf.v as int);
        assert(p == p / 64 * 64 + p % 64);
    }
}

pub(super) proof fn overlap_pixel(leaves: Seq<QuadLeaf64>, leaf: QuadLeaf64, p: int)
    requires
        valid(leaves),
        covers(leaf, p),
        value_at(leaves, p) != 0,
    ensures
        checked(leaves.push(leaf), Err(SparseQuadError::Overlap)),
{
    nonzero_covered(leaves, p);
    let i = choose|i: int| 0 <= i < leaves.len() && #[trigger] covers(leaves[i], p);
    assert(covers(leaves.push(leaf)[i], p));
    assert(covers(leaves.push(leaf)[leaves.len() as int], p));
}

pub(super) proof fn prefix_step(leaves: Seq<QuadLeaf64>, count: int)
    requires
        0 <= count < leaves.len(),
    ensures
        leaves.take(count + 1) == leaves.take(count).push(leaves[count]),
{
    assert(leaves.take(count + 1) =~= leaves.take(count).push(leaves[count]));
}

pub(super) proof fn error_prefix(leaves: Seq<QuadLeaf64>, count: int, error: SparseQuadError)
    requires
        0 <= count <= leaves.len(),
        checked(leaves.take(count), Err(error)),
    ensures
        checked(leaves, Err(error)),
{
    let prefix = leaves.take(count);
    match error {
        SparseQuadError::LodOutOfRange
        | SparseQuadError::Misaligned
        | SparseQuadError::OutOfBounds => {
            let i = choose|i: int|
                0 <= i < prefix.len() && #[trigger] axis::leaf_checked(prefix[i], Err(error));
            assert(prefix[i] == leaves[i]);
            assert(axis::leaf_checked(leaves[i], Err(error)));
        },
        SparseQuadError::Overlap => {
            let (i, j, p) = choose|i: int, j: int, p: int|
                0 <= i < j < prefix.len() && #[trigger] covers(prefix[i], p) && #[trigger] covers(
                    prefix[j],
                    p,
                );
            assert(prefix[i] == leaves[i] && prefix[j] == leaves[j]);
            assert(covers(leaves[i], p) && covers(leaves[j], p));
        },
        _ => {},
    }
}

pub(super) proof fn checked_status(leaves: Seq<QuadLeaf64>, result: Result<(), SparseQuadError>)
    requires
        checked(leaves, result),
    ensures
        result.is_ok() == valid(leaves),
{
    match result {
        Err(
            error @ (SparseQuadError::LodOutOfRange
            | SparseQuadError::Misaligned
            | SparseQuadError::OutOfBounds),
        ) => {
            let i = choose|i: int|
                0 <= i < leaves.len() && #[trigger] axis::leaf_checked(leaves[i], Err(error));
            assert(!axis::leaf_valid(leaves[i]));
        },
        Err(SparseQuadError::Overlap) => {
            let (i, j, p) = choose|i: int, j: int, p: int|
                0 <= i < j < leaves.len() && #[trigger] covers(leaves[i], p) && #[trigger] covers(
                    leaves[j],
                    p,
                );
        },
        _ => {},
    }
}

pub(super) open spec fn event_line(leaf: QuadLeaf64, columns: bool) -> int {
    if columns {
        leaf.u as int
    } else {
        leaf.v as int
    }
}

pub(super) open spec fn event_start(leaf: QuadLeaf64, columns: bool) -> int {
    if columns {
        leaf.v as int
    } else {
        leaf.u as int
    }
}

pub(super) open spec fn event_interval(leaf: QuadLeaf64, columns: bool) -> Interval {
    let start = event_start(leaf, columns);
    Interval {
        start: start as u8,
        end: (start + crate::geometry::side(leaf.lod)) as u8,
        value: leaf.value@,
    }
}

/// 事件表只在叶子原点占槽；不在这一阶段假定不同原点的叶子没有覆盖重叠。
pub(super) open spec fn distinct_origins(leaves: Seq<QuadLeaf64>) -> bool {
    (forall|i: int| 0 <= i < leaves.len() ==> #[trigger] axis::leaf_valid(leaves[i])) && (forall|
        i: int,
        j: int,
    |
        0 <= i < j < leaves.len() ==> leaves[i].u != leaves[j].u || leaves[i].v != leaves[j].v)
}

pub(super) open spec fn seeded(
    leaves: Seq<QuadLeaf64>,
    buckets: Seq<IntervalBucket>,
    columns: bool,
) -> bool {
    distinct_origins(leaves) && buckets.len() == 64 && (forall|line: int|
        0 <= line < 64 ==> #[trigger] buckets[line].valid()) && (forall|line: int, slot: u64|
        0 <= line < 64 && slot < 64 ==> #[trigger] axis::bit(buckets[line].starts, slot) == exists|
            i: int,
        |
            0 <= i < leaves.len() && event_line(leaves[i], columns) == line && event_start(
                leaves[i],
                columns,
            ) == slot) && (forall|i: int|
        0 <= i < leaves.len() ==> #[trigger] buckets[event_line(
            leaves[i],
            columns,
        )].items@[event_start(leaves[i], columns)] == event_interval(leaves[i], columns))
}

pub(super) proof fn seeded_empty(buckets: Seq<IntervalBucket>, columns: bool)
    requires
        buckets.len() == 64,
        forall|line: int|
            0 <= line < 64 ==> #[trigger] buckets[line].starts == 0 && buckets[line].valid(),
    ensures
        seeded(Seq::empty(), buckets, columns),
{
    assert forall|line: int, slot: u64| 0 <= line < 64 && slot < 64 implies !#[trigger] axis::bit(
        buckets[line].starts,
        slot,
    ) by {
        assert(buckets[line].starts == 0);
        assert((0u64 >> slot) & 1 == 0) by (bit_vector)
            requires
                slot < 64,
        ;
    }
}

pub(super) open spec fn bucket_insert(
    before: Seq<IntervalBucket>,
    after: Seq<IntervalBucket>,
    leaf: QuadLeaf64,
    columns: bool,
) -> bool {
    before.len() == 64 && after.len() == 64 && axis::leaf_valid(leaf) && after[event_line(
        leaf,
        columns,
    )].starts == before[event_line(leaf, columns)].starts | (1u64 << event_start(
        leaf,
        columns,
    ) as u64) && after[event_line(leaf, columns)].items@ == before[event_line(
        leaf,
        columns,
    )].items@.update(event_start(leaf, columns), event_interval(leaf, columns)) && (forall|
        line: int,
    |
        0 <= line < 64 && line != event_line(leaf, columns) ==> #[trigger] after[line]
            == before[line])
}

pub(super) open spec fn seed_write(
    row_before: Seq<IntervalBucket>,
    row_after: Seq<IntervalBucket>,
    col_before: Seq<IntervalBucket>,
    col_after: Seq<IntervalBucket>,
    leaf: QuadLeaf64,
    result: Result<(), SparseQuadError>,
) -> bool {
    match result {
        Ok(()) => axis::leaf_valid(leaf) && !axis::bit(
            row_before[leaf.v as int].starts,
            leaf.u as u64,
        ) && !axis::bit(col_before[leaf.u as int].starts, leaf.v as u64) && bucket_insert(
            row_before,
            row_after,
            leaf,
            false,
        ) && bucket_insert(col_before, col_after, leaf, true),
        Err(SparseQuadError::Overlap) => axis::leaf_valid(leaf) && (axis::bit(
            row_before[leaf.v as int].starts,
            leaf.u as u64,
        ) || axis::bit(col_before[leaf.u as int].starts, leaf.v as u64)),
        Err(error) => axis::leaf_checked(leaf, Err(error)) && row_after == row_before && col_after
            == col_before,
    }
}

pub(super) open spec fn origin_write(
    before: Seq<IntervalBucket>,
    after: Seq<IntervalBucket>,
    leaf: QuadLeaf64,
    columns: bool,
    result: Result<(), SparseQuadError>,
) -> bool {
    match result {
        Ok(()) => !axis::bit(
            before[event_line(leaf, columns)].starts,
            event_start(leaf, columns) as u64,
        ) && bucket_insert(before, after, leaf, columns),
        Err(SparseQuadError::Overlap) => axis::bit(
            before[event_line(leaf, columns)].starts,
            event_start(leaf, columns) as u64,
        ),
        _ => false,
    }
}

pub(super) proof fn origin_inserted(
    before: Seq<IntervalBucket>,
    after: Seq<IntervalBucket>,
    leaf: QuadLeaf64,
    columns: bool,
    result: Result<(), SparseQuadError>,
)
    requires
        before.len() == 64,
        after.len() == 64,
        axis::leaf_valid(leaf),
        forall|line: int| 0 <= line < 64 ==> #[trigger] before[line].valid(),
        after[event_line(leaf, columns)].valid(),
        forall|line: int|
            0 <= line < 64 && line != event_line(leaf, columns) ==> #[trigger] after[line]
                == before[line],
        match result {
            Ok(()) => !axis::bit(
                before[event_line(leaf, columns)].starts,
                event_start(leaf, columns) as u64,
            ) && after[event_line(leaf, columns)].starts == before[event_line(leaf, columns)].starts
                | (1u64 << event_start(leaf, columns) as u64) && after[event_line(
                leaf,
                columns,
            )].items@ == before[event_line(leaf, columns)].items@.update(
                event_start(leaf, columns),
                event_interval(leaf, columns),
            ),
            Err(SparseQuadError::Overlap) => axis::bit(
                before[event_line(leaf, columns)].starts,
                event_start(leaf, columns) as u64,
            ),
            _ => false,
        },
    ensures
        origin_write(before, after, leaf, columns, result),
        forall|line: int| 0 <= line < 64 ==> #[trigger] after[line].valid(),
{
    assert forall|line: int| 0 <= line < 64 implies #[trigger] after[line].valid() by {
        if line != event_line(leaf, columns) {
            assert(after[line] == before[line]);
        }
    }
}

pub(super) proof fn bit_test(mask: u64, slot: u8)
    requires
        slot < 64,
    ensures
        axis::bit(mask, slot as u64) == (mask & (1u64 << slot as u64) != 0),
{
    assert(((mask >> slot as u64) & 1 == 1) == (mask & (1u64 << slot as u64) != 0)) by (bit_vector)
        requires
            slot < 64,
    ;
}

proof fn insert_bit(before: u64, after: u64, at: u64, slot: u64)
    requires
        at < 64,
        slot < 64,
        after == before | (1u64 << at),
    ensures
        axis::bit(after, slot) == (axis::bit(before, slot) || slot == at),
{
    assert(((after >> slot) & 1 == 1) == (((before >> slot) & 1 == 1) || slot == at))
        by (bit_vector)
        requires
            at < 64,
            slot < 64,
            after == before | (1u64 << at),
    ;
}

proof fn origin_free(
    leaves: Seq<QuadLeaf64>,
    buckets: Seq<IntervalBucket>,
    leaf: QuadLeaf64,
    columns: bool,
)
    requires
        seeded(leaves, buckets, columns),
        axis::leaf_valid(leaf),
        !axis::bit(buckets[event_line(leaf, columns)].starts, event_start(leaf, columns) as u64),
    ensures
        distinct_origins(leaves.push(leaf)),
{
    assert forall|i: int| 0 <= i < leaves.len() implies leaves[i].u != leaf.u || leaves[i].v
        != leaf.v by {
        if leaves[i].u == leaf.u && leaves[i].v == leaf.v {
            assert(event_line(leaves[i], columns) == event_line(leaf, columns));
            assert(event_start(leaves[i], columns) == event_start(leaf, columns));
            assert(exists|i: int|
                0 <= i < leaves.len() && event_line(leaves[i], columns) == event_line(leaf, columns)
                    && event_start(leaves[i], columns) == event_start(leaf, columns));
        }
    }
}

proof fn seeded_insert(
    leaves: Seq<QuadLeaf64>,
    before: Seq<IntervalBucket>,
    after: Seq<IntervalBucket>,
    leaf: QuadLeaf64,
    columns: bool,
)
    requires
        seeded(leaves, before, columns),
        bucket_insert(before, after, leaf, columns),
        !axis::bit(before[event_line(leaf, columns)].starts, event_start(leaf, columns) as u64),
        forall|line: int| 0 <= line < 64 ==> #[trigger] after[line].valid(),
    ensures
        seeded(leaves.push(leaf), after, columns),
{
    origin_free(leaves, before, leaf, columns);
    assert forall|line: int, slot: u64| 0 <= line < 64 && slot < 64 implies #[trigger] axis::bit(
        after[line].starts,
        slot,
    ) == exists|i: int|
        0 <= i < leaves.push(leaf).len() && event_line(leaves.push(leaf)[i], columns) == line
            && event_start(leaves.push(leaf)[i], columns) == slot by {
        if line == event_line(leaf, columns) {
            insert_bit(
                before[line].starts,
                after[line].starts,
                event_start(leaf, columns) as u64,
                slot,
            );
        }
        if exists|i: int|
            0 <= i < leaves.len() && event_line(leaves[i], columns) == line && event_start(
                leaves[i],
                columns,
            ) == slot {
            let i = choose|i: int|
                0 <= i < leaves.len() && event_line(leaves[i], columns) == line && event_start(
                    leaves[i],
                    columns,
                ) == slot;
            assert(leaves.push(leaf)[i] == leaves[i]);
        }
        if line == event_line(leaf, columns) && slot == event_start(leaf, columns) {
            assert(leaves.push(leaf)[leaves.len() as int] == leaf);
        }
        if exists|i: int|
            0 <= i < leaves.push(leaf).len() && event_line(leaves.push(leaf)[i], columns) == line
                && event_start(leaves.push(leaf)[i], columns) == slot {
            let i = choose|i: int|
                0 <= i < leaves.push(leaf).len() && event_line(leaves.push(leaf)[i], columns)
                    == line && event_start(leaves.push(leaf)[i], columns) == slot;
            if i < leaves.len() {
                assert(leaves.push(leaf)[i] == leaves[i]);
                assert(axis::bit(before[line].starts, slot));
            }
        }
    }
    assert forall|i: int| 0 <= i < leaves.push(leaf).len() implies #[trigger] after[event_line(
        leaves.push(leaf)[i],
        columns,
    )].items@[event_start(leaves.push(leaf)[i], columns)] == event_interval(
        leaves.push(leaf)[i],
        columns,
    ) by {
        if i < leaves.len() {
            let old_leaf = leaves[i];
            assert(axis::leaf_valid(old_leaf));
            assert(before[event_line(old_leaf, columns)].items@[event_start(old_leaf, columns)]
                == event_interval(old_leaf, columns));
            assert(event_line(old_leaf, columns) != event_line(leaf, columns) || event_start(
                old_leaf,
                columns,
            ) != event_start(leaf, columns));
            if event_line(old_leaf, columns) != event_line(leaf, columns) {
                assert(after[event_line(old_leaf, columns)] == before[event_line(
                    old_leaf,
                    columns,
                )]);
            } else {
                assert(after[event_line(leaf, columns)].items@[event_start(old_leaf, columns)]
                    == before[event_line(leaf, columns)].items@[event_start(old_leaf, columns)]);
            }
        } else {
            assert(leaves.push(leaf)[i] == leaf);
            assert(after[event_line(leaf, columns)].items@[event_start(leaf, columns)]
                == event_interval(leaf, columns));
        }
    }
}

proof fn origin_overlap(
    leaves: Seq<QuadLeaf64>,
    buckets: Seq<IntervalBucket>,
    leaf: QuadLeaf64,
    columns: bool,
)
    requires
        seeded(leaves, buckets, columns),
        axis::leaf_valid(leaf),
        axis::bit(buckets[event_line(leaf, columns)].starts, event_start(leaf, columns) as u64),
    ensures
        checked(leaves.push(leaf), Err(SparseQuadError::Overlap)),
        failure::seed_leaf(leaves, leaf, SparseQuadError::Overlap),
{
    let i = choose|i: int|
        0 <= i < leaves.len() && event_line(leaves[i], columns) == event_line(leaf, columns)
            && event_start(leaves[i], columns) == event_start(leaf, columns);
    let p = origin(leaf);
    assert(covers(leaves.push(leaf)[i], p));
    assert(covers(leaves.push(leaf)[leaves.len() as int], p));
    assert(leaves[i].u == leaf.u && leaves[i].v == leaf.v);
}

pub(super) open spec fn seed_context(
    row_before: Seq<IntervalBucket>,
    row_after: Seq<IntervalBucket>,
    col_before: Seq<IntervalBucket>,
    col_after: Seq<IntervalBucket>,
    leaf: QuadLeaf64,
    result: Result<(), SparseQuadError>,
) -> bool {
    forall|prefix: Seq<QuadLeaf64>|
        #![trigger seeded(prefix, row_before, false), seeded(prefix, col_before, true)]
        seeded(prefix, row_before, false) && seeded(prefix, col_before, true) ==> match result {
            Ok(()) => seeded(prefix.push(leaf), row_after, false) && seeded(
                prefix.push(leaf),
                col_after,
                true,
            ),
            Err(error) => checked(prefix.push(leaf), Err(error)) && failure::seed_leaf(
                prefix,
                leaf,
                error,
            ),
        }
}

pub(super) proof fn seed_frontiers(
    row_before: Seq<IntervalBucket>,
    row_after: Seq<IntervalBucket>,
    col_before: Seq<IntervalBucket>,
    col_after: Seq<IntervalBucket>,
    leaf: QuadLeaf64,
    result: Result<(), SparseQuadError>,
)
    requires
        seed_write(row_before, row_after, col_before, col_after, leaf, result),
        row_after.len() == 64,
        col_after.len() == 64,
        forall|line: int| 0 <= line < 64 ==> #[trigger] row_after[line].valid(),
        forall|line: int| 0 <= line < 64 ==> #[trigger] col_after[line].valid(),
    ensures
        seed_context(row_before, row_after, col_before, col_after, leaf, result),
{
    assert forall|prefix: Seq<QuadLeaf64>|
        #![trigger seeded(prefix, row_before, false), seeded(prefix, col_before, true)]
        seeded(prefix, row_before, false) && seeded(prefix, col_before, true) implies match result {
        Ok(()) => seeded(prefix.push(leaf), row_after, false) && seeded(
            prefix.push(leaf),
            col_after,
            true,
        ),
        Err(error) => checked(prefix.push(leaf), Err(error)) && failure::seed_leaf(
            prefix,
            leaf,
            error,
        ),
    } by {
        match result {
            Ok(()) => {
                seeded_insert(prefix, row_before, row_after, leaf, false);
                seeded_insert(prefix, col_before, col_after, leaf, true);
            },
            Err(SparseQuadError::Overlap) => {
                if axis::bit(row_before[leaf.v as int].starts, leaf.u as u64) {
                    origin_overlap(prefix, row_before, leaf, false);
                } else {
                    origin_overlap(prefix, col_before, leaf, true);
                }
            },
            Err(error) => {
                assert(axis::leaf_checked(prefix.push(leaf)[prefix.len() as int], Err(error)));
            },
        }
    }
}

pub(super) proof fn unit_origins_valid(leaves: Seq<QuadLeaf64>)
    requires
        distinct_origins(leaves),
        forall|i: int| 0 <= i < leaves.len() ==> #[trigger] leaves[i].lod == 0,
    ensures
        valid(leaves),
{
    assert forall|i: int, j: int, p: int|
        0 <= i < j < leaves.len() && #[trigger] covers(leaves[i], p) implies !#[trigger] covers(
        leaves[j],
        p,
    ) by {
        if covers(leaves[j], p) {
            assert(p % 64 == leaves[i].u && p / 64 == leaves[i].v);
            assert(p % 64 == leaves[j].u && p / 64 == leaves[j].v);
        }
    }
}

proof fn unit_event(
    leaves: Seq<QuadLeaf64>,
    buckets: Seq<IntervalBucket>,
    columns: bool,
    line: int,
    slot: u64,
)
    requires
        seeded(leaves, buckets, columns),
        0 <= line < 64,
        slot < 64,
        axis::bit(buckets[line].starts, slot),
        forall|i: int| 0 <= i < leaves.len() ==> #[trigger] leaves[i].lod == 0,
    ensures
        buckets[line].items@[slot as int].start == slot,
        buckets[line].items@[slot as int].end == slot + 1,
{
    let i = choose|i: int|
        0 <= i < leaves.len() && #[trigger] event_line(leaves[i], columns) == line && event_start(
            leaves[i],
            columns,
        ) == slot;
    assert(buckets[line].items@[slot as int] == event_interval(leaves[i], columns));
}

pub(super) proof fn seeded_units(
    leaves: Seq<QuadLeaf64>,
    buckets: Seq<IntervalBucket>,
    columns: bool,
)
    requires
        seeded(leaves, buckets, columns),
        forall|i: int| 0 <= i < leaves.len() ==> #[trigger] leaves[i].lod == 0,
    ensures
        valid(leaves),
        forall|line: int| 0 <= line < 64 ==> #[trigger] buckets[line].disjoint(),
        forall|line: int, pos: int|
            0 <= line < 64 && 0 <= pos < 64 ==> #[trigger] axis::bucket_value(&buckets[line], pos)
                == value_at(
                leaves,
                if columns {
                    pos * 64 + line
                } else {
                    line * 64 + pos
                },
            ),
{
    unit_origins_valid(leaves);
    assert forall|line: int| 0 <= line < 64 implies #[trigger] buckets[line].disjoint() by {
        assert forall|p: u64, q: u64|
            p < q < 64 && #[trigger] axis::bit(buckets[line].starts, p) && #[trigger] axis::bit(
                buckets[line].starts,
                q,
            ) implies buckets[line].items@[p as int].end <= q by {
            unit_event(leaves, buckets, columns, line, p);
        }
    }
    assert forall|line: int, pos: int|
        0 <= line < 64 && 0 <= pos < 64 implies #[trigger] axis::bucket_value(&buckets[line], pos)
        == value_at(
        leaves,
        if columns {
            pos * 64 + line
        } else {
            line * 64 + pos
        },
    ) by {
        let p = if columns {
            pos * 64 + line
        } else {
            line * 64 + pos
        };
        assert(p / 64 == if columns {
            pos
        } else {
            line
        }) by (nonlinear_arith)
            requires
                0 <= line < 64,
                0 <= pos < 64,
                p == if columns {
                    pos * 64 + line
                } else {
                    line * 64 + pos
                },
        ;
        assert(p % 64 == if columns {
            line
        } else {
            pos
        }) by (nonlinear_arith)
            requires
                0 <= line < 64,
                0 <= pos < 64,
                p == if columns {
                    pos * 64 + line
                } else {
                    line * 64 + pos
                },
        ;
        let mask = buckets[line].starts;
        assert(mask & !mask == 0) by (bit_vector);
        if exists|i: int| 0 <= i < leaves.len() && #[trigger] covers(leaves[i], p) {
            let i = choose|i: int| 0 <= i < leaves.len() && #[trigger] covers(leaves[i], p);
            selected_value(leaves, p, i);
            assert(event_line(leaves[i], columns) == line && event_start(leaves[i], columns)
                == pos);
            assert(axis::bit(buckets[line].starts, pos as u64));
            axis::masked_at(&buckets[line], buckets[line].starts, pos as u64, pos);
        } else {
            assert forall|slot: u64|
                slot < 64 && #[trigger] axis::bit(buckets[line].starts, slot) implies !(
            buckets[line].items@[slot as int].start <= pos
                < buckets[line].items@[slot as int].end) by {
                unit_event(leaves, buckets, columns, line, slot);
                if buckets[line].items@[slot as int].start <= pos
                    < buckets[line].items@[slot as int].end {
                    let i = choose|i: int|
                        0 <= i < leaves.len() && #[trigger] event_line(leaves[i], columns) == line
                            && event_start(leaves[i], columns) == slot;
                    assert(covers(leaves[i], p));
                }
            }
        }
    }
}

pub(super) proof fn unit_axis_completed(
    leaves: Seq<QuadLeaf64>,
    buckets: Seq<IntervalBucket>,
    output: &super::AxisIntervals,
    columns: bool,
)
    requires
        seeded(leaves, buckets, columns),
        axis::complete_progress(buckets, output, 64),
        forall|i: int| 0 <= i < leaves.len() ==> #[trigger] leaves[i].lod == 0,
    ensures
        valid(leaves),
        output.represents(labels(leaves), columns),
        output.boundaries_complete(),
{
    seeded_units(leaves, buckets, columns);
    assert forall|line: int, pos: int|
        0 <= line < 64 && 0 <= pos < 64 implies #[trigger] axis::line_value(
        output.line_spec(line),
        pos,
    ) == labels(leaves)[if columns {
        pos * 64 + line
    } else {
        line * 64 + pos
    }] by {
        assert(axis::bucket_value(&buckets[line], pos) == value_at(
            leaves,
            if columns {
                pos * 64 + line
            } else {
                line * 64 + pos
            },
        ));
    }
}

pub(super) open spec fn event_id(leaf: QuadLeaf64, columns: bool) -> int {
    event_line(leaf, columns) * 64 + event_start(leaf, columns)
}

proof fn seeded_event(leaves: Seq<QuadLeaf64>, buckets: Seq<IntervalBucket>, columns: bool, i: int)
    requires
        seeded(leaves, buckets, columns),
        0 <= i < leaves.len(),
    ensures
        events::present(buckets, event_id(leaves[i], columns)),
        event_id(leaves[i], columns) / 64 == event_line(leaves[i], columns),
        event_id(leaves[i], columns) % 64 == event_start(leaves[i], columns),
        buckets[event_line(leaves[i], columns)].items@[event_start(leaves[i], columns)]
            == event_interval(leaves[i], columns),
        events::end_line(buckets, event_id(leaves[i], columns)) == event_line(leaves[i], columns)
            + crate::geometry::side(leaves[i].lod),
{
    let leaf = leaves[i];
    assert(axis::leaf_valid(leaf));
    let line = event_line(leaf, columns);
    let slot = event_start(leaf, columns);
    assert(event_id(leaf, columns) / 64 == line && event_id(leaf, columns) % 64 == slot)
        by (nonlinear_arith)
        requires
            0 <= line < 64,
            0 <= slot < 64,
            event_id(leaf, columns) == line * 64 + slot,
    ;
    assert(axis::bit(buckets[line].starts, slot as u64));
}

proof fn event_origin(leaves: Seq<QuadLeaf64>, buckets: Seq<IntervalBucket>, columns: bool, id: int)
    requires
        seeded(leaves, buckets, columns),
        events::present(buckets, id),
    ensures
        exists|i: int| 0 <= i < leaves.len() && #[trigger] event_id(leaves[i], columns) == id,
{
    let i = choose|i: int|
        0 <= i < leaves.len() && #[trigger] event_line(leaves[i], columns) == id / 64
            && event_start(leaves[i], columns) == id % 64;
    assert(event_id(leaves[i], columns) == id);
}

pub(super) proof fn seeded_domain(
    leaves: Seq<QuadLeaf64>,
    buckets: Seq<IntervalBucket>,
    columns: bool,
)
    requires
        seeded(leaves, buckets, columns),
    ensures
        events::domain(buckets),
{
    assert forall|id: int| #[trigger] events::present(buckets, id) implies events::end_line(
        buckets,
        id,
    ) <= 64 by {
        event_origin(leaves, buckets, columns, id);
        let i = choose|i: int|
            0 <= i < leaves.len() && #[trigger] event_id(leaves[i], columns) == id;
        seeded_event(leaves, buckets, columns, i);
        assert(axis::leaf_valid(leaves[i]));
    }
}

proof fn grid_coordinates(columns: bool, line: int, pos: int)
    requires
        0 <= line < 64,
        0 <= pos < 64,
    ensures
        ({
            let p = if columns {
                pos * 64 + line
            } else {
                line * 64 + pos
            };
            0 <= p < 4096 && p / 64 == if columns {
                pos
            } else {
                line
            } && p % 64 == if columns {
                line
            } else {
                pos
            }
        }),
{
    let p = if columns {
        pos * 64 + line
    } else {
        line * 64 + pos
    };
    assert(p / 64 == if columns {
        pos
    } else {
        line
    }) by (nonlinear_arith)
        requires
            0 <= line < 64,
            0 <= pos < 64,
            p == if columns {
                pos * 64 + line
            } else {
                line * 64 + pos
            },
    ;
    assert(p % 64 == if columns {
        line
    } else {
        pos
    }) by (nonlinear_arith)
        requires
            0 <= line < 64,
            0 <= pos < 64,
            p == if columns {
                pos * 64 + line
            } else {
                line * 64 + pos
            },
    ;
}

proof fn event_cover(
    leaves: Seq<QuadLeaf64>,
    buckets: Seq<IntervalBucket>,
    columns: bool,
    i: int,
    line: int,
    pos: int,
)
    requires
        seeded(leaves, buckets, columns),
        0 <= i < leaves.len(),
        0 <= line < 64,
        0 <= pos < 64,
    ensures
        events::covers(buckets, event_id(leaves[i], columns), line, pos) <==> covers(
            leaves[i],
            if columns {
                pos * 64 + line
            } else {
                line * 64 + pos
            },
        ),
{
    seeded_event(leaves, buckets, columns, i);
    grid_coordinates(columns, line, pos);
}

pub(super) proof fn seeded_validity(
    leaves: Seq<QuadLeaf64>,
    buckets: Seq<IntervalBucket>,
    columns: bool,
)
    requires
        seeded(leaves, buckets, columns),
    ensures
        !events::overlap(buckets) <==> valid(leaves),
        events::overlap(buckets) ==> checked(leaves, Err(SparseQuadError::Overlap)),
{
    seeded_domain(leaves, buckets, columns);
    if events::overlap(buckets) {
        let (e, f, line, pos) = choose|e: int, f: int, line: int, pos: int|
            e != f && #[trigger] events::covers(buckets, e, line, pos) && #[trigger] events::covers(
                buckets,
                f,
                line,
                pos,
            );
        events::event_bounds(buckets, e);
        events::event_bounds(buckets, f);
        assert(0 <= line < 64 && 0 <= pos < 64);
        event_origin(leaves, buckets, columns, e);
        event_origin(leaves, buckets, columns, f);
        let i = choose|i: int|
            0 <= i < leaves.len() && #[trigger] event_id(leaves[i], columns) == e;
        let j = choose|j: int|
            0 <= j < leaves.len() && #[trigger] event_id(leaves[j], columns) == f;
        event_cover(leaves, buckets, columns, i, line, pos);
        event_cover(leaves, buckets, columns, j, line, pos);
        assert(i != j);
        let p = if columns {
            pos * 64 + line
        } else {
            line * 64 + pos
        };
        if i < j {
            assert(covers(leaves[i], p) && covers(leaves[j], p));
        } else {
            assert(covers(leaves[j], p) && covers(leaves[i], p));
        }
        assert(!valid(leaves));
        assert(checked(leaves, Err(SparseQuadError::Overlap)));
    }
    if !valid(leaves) {
        let (i, j, p) = choose|i: int, j: int, p: int|
            0 <= i < j < leaves.len() && #[trigger] covers(leaves[i], p) && #[trigger] covers(
                leaves[j],
                p,
            );
        let line = if columns {
            p % 64
        } else {
            p / 64
        };
        let pos = if columns {
            p / 64
        } else {
            p % 64
        };
        event_cover(leaves, buckets, columns, i, line, pos);
        event_cover(leaves, buckets, columns, j, line, pos);
        assert(event_id(leaves[i], columns) != event_id(leaves[j], columns));
        assert(events::overlap(buckets));
    }
}

pub(super) proof fn event_values(
    leaves: Seq<QuadLeaf64>,
    buckets: Seq<IntervalBucket>,
    columns: bool,
)
    requires
        seeded(leaves, buckets, columns),
        valid(leaves),
    ensures
        forall|line: int, pos: int|
            0 <= line < 64 && 0 <= pos < 64 ==> #[trigger] events::value_at(buckets, line, pos)
                == value_at(
                leaves,
                if columns {
                    pos * 64 + line
                } else {
                    line * 64 + pos
                },
            ),
{
    seeded_validity(leaves, buckets, columns);
    assert forall|line: int, pos: int|
        0 <= line < 64 && 0 <= pos < 64 implies #[trigger] events::value_at(buckets, line, pos)
        == value_at(
        leaves,
        if columns {
            pos * 64 + line
        } else {
            line * 64 + pos
        },
    ) by {
        let p = if columns {
            pos * 64 + line
        } else {
            line * 64 + pos
        };
        grid_coordinates(columns, line, pos);
        if exists|i: int| 0 <= i < leaves.len() && #[trigger] covers(leaves[i], p) {
            let i = choose|i: int| 0 <= i < leaves.len() && #[trigger] covers(leaves[i], p);
            event_cover(leaves, buckets, columns, i, line, pos);
            seeded_event(leaves, buckets, columns, i);
            selected_value(leaves, p, i);
            events::selected_value(buckets, event_id(leaves[i], columns), line, pos);
        } else {
            assert forall|id: int| !#[trigger] events::covers(buckets, id, line, pos) by {
                if events::covers(buckets, id, line, pos) {
                    event_origin(leaves, buckets, columns, id);
                    let i = choose|i: int|
                        0 <= i < leaves.len() && #[trigger] event_id(leaves[i], columns) == id;
                    event_cover(leaves, buckets, columns, i, line, pos);
                }
            }
        }
    }
}

pub(super) proof fn event_axis_completed(
    leaves: Seq<QuadLeaf64>,
    buckets: Seq<IntervalBucket>,
    output: &super::AxisIntervals,
    columns: bool,
)
    requires
        seeded(leaves, buckets, columns),
        !events::overlap(buckets),
        output.valid(),
        output.lines@.len() == 64,
        forall|line: int, pos: int|
            0 <= line < 64 && 0 <= pos < 64 ==> #[trigger] axis::line_value(
                output.line_spec(line),
                pos,
            ) == events::value_at(buckets, line, pos),
    ensures
        valid(leaves),
        output.represents(labels(leaves), columns),
{
    seeded_validity(leaves, buckets, columns);
    event_values(leaves, buckets, columns);
    assert forall|line: int, pos: int|
        0 <= line < 64 && 0 <= pos < 64 implies #[trigger] axis::line_value(
        output.line_spec(line),
        pos,
    ) == labels(leaves)[if columns {
        pos * 64 + line
    } else {
        line * 64 + pos
    }] by {
        assert(events::value_at(buckets, line, pos) == value_at(
            leaves,
            if columns {
                pos * 64 + line
            } else {
                line * 64 + pos
            },
        ));
    }
}

#[cfg(reject_input_valid_failure)]
fn reject_input_valid_failure(
    leaves: &[QuadLeaf64],
    labels: &mut super::DenseLabels64,
    rows: &mut super::AxisIntervals,
    columns: &mut super::AxisIntervals,
    row_buckets: &mut [IntervalBucket; 64],
    column_buckets: &mut [IntervalBucket; 64],
)
    requires
        valid(leaves@),
        old(rows).valid(),
        old(columns).valid(),
{
    let result = super::build_axis_intervals_from_leaves(
        leaves,
        labels,
        rows,
        columns,
        row_buckets,
        column_buckets,
    );
    assert(result is Err);
}

#[cfg(reject_input_overlap_success)]
fn reject_input_overlap_success(
    leaves: &[QuadLeaf64],
    labels: &mut super::DenseLabels64,
    rows: &mut super::AxisIntervals,
    columns: &mut super::AxisIntervals,
    row_buckets: &mut [IntervalBucket; 64],
    column_buckets: &mut [IntervalBucket; 64],
)
    requires
        checked(leaves@, Err(SparseQuadError::Overlap)),
        old(rows).valid(),
        old(columns).valid(),
{
    let result = super::build_axis_intervals_from_leaves(
        leaves,
        labels,
        rows,
        columns,
        row_buckets,
        column_buckets,
    );
    assert(result is Ok);
}

#[cfg(reject_input_raster_pixel)]
fn reject_input_raster_pixel(
    leaves: &[QuadLeaf64],
    labels: &mut super::DenseLabels64,
    occupied: &mut [IntervalBucket; 64],
    p: usize,
)
    requires
        valid(leaves@),
        p < 4096,
        value_at(leaves@, p as int) != 0,
{
    let result = super::dense::rasterize_leaves(leaves, labels, occupied);
    assert(result is Ok);
    assert(labels@[p as int] == 0);
}

#[cfg(reject_input_error_history)]
fn reject_input_error_history(
    leaves: &[QuadLeaf64],
    labels: &mut super::DenseLabels64,
    rows: &mut super::AxisIntervals,
    columns: &mut super::AxisIntervals,
    row_buckets: &mut [IntervalBucket; 64],
    column_buckets: &mut [IntervalBucket; 64],
    error: SparseQuadError,
)
    requires
        failure::failure_for(leaves@) == Some(error),
        old(rows).valid(),
        old(columns).valid(),
{
    let result = super::build_axis_intervals_from_leaves(
        leaves,
        labels,
        rows,
        columns,
        row_buckets,
        column_buckets,
    );
    assert(result is Err);
    assert(result->Err_0 != error);
}

} // verus!
}
