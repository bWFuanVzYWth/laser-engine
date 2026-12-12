//! 固定 64x64 sparse quad 输入的矩形分解。
//!
//! 输入为非零 dyadic square 列表或连续标签切面，内部派生区间、chord 与 cut。
//! 两个入口共用 SIMD 行比较、双轴位图提弦和逐行输出。
use core::num::NonZeroU16;

use crate::geometry::{ShapeError, cell_range_mask, validate_square};

use crate::optimal::fixed::FixedVec;
use crate::optimal::matching::{ChordBuffer, MatchingScratch};

use crate::optimal::types::{
    ActiveRect, EffectiveChord, Orientation, PackedRectangles64, RangeU8, Rectangle, Run,
    ValuedChord,
};

#[cfg(verus_only)]
use vstd::prelude::*;

#[path = "optimal_dense.rs"]
mod dense;
#[path = "optimal_runs.rs"]
mod runs;
#[path = "optimal_tips.rs"]
mod tips;
use runs::build_runs_for_row;
#[path = "optimal_output.rs"]
mod output;
#[path = "optimal_scan.rs"]
mod scan;
#[path = "optimal_sink.rs"]
mod sink;
pub use dense::DenseLabels64;
use vstd::prelude::{Ghost, Seq, int, verus};

verus! {

const EDGE: usize = 64;

const EDGE_U8: u8 = 64;

const MAX_RECTANGLES: usize = EDGE * EDGE;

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
    rows: Rows,
    chord_groups: SparseChords,
    matching: MatchingScratch,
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
            rows: Rows { grid: DenseLabels64::new(), breaks: [0;64], boundaries: 0 },
            chord_groups: SparseChords::new(),
            matching: MatchingScratch::new(),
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
        self.load(leaves)?;
        self.decompose_rows_borrowed()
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
        self.load(leaves)?;
        self.select_cuts();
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
        self.load(leaves)?;
        self.decompose_rows_packed(output)
    }

    // 两种输入复用同一 packed 扫描核，避免重复单态化。
    #[inline(never)]
    fn decompose_rows_packed(&mut self, output: &mut PackedRectangles64) -> (result: Result<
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
        self.select_cuts();
        let cut_boundaries = build_cut_masks(
            self.chord_groups.vertical.as_slice(),
            self.matching.selected_vertical(),
            &mut self.vertical_cut_masks,
        )?;
        proof {
            scratch_proof::prepare_output(self, cut_boundaries);
        }
        let count = {
            let mut scanner = scan::RectScan::new(
                &self.rows,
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

    fn decompose_rows_borrowed(&mut self) -> (result: Result<&[Rectangle], SparseQuadError>)
        requires
            old(self).axes_ready(),
        ensures
            final(self).valid(),
            final(self).rows == old(self).rows,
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
        self.select_cuts();
        self.sparse_partition()
    }
}

impl SparseOptimalScratch64 {
    fn select_cuts(&mut self)
        requires
            old(self).valid(),
            selection_proof::complete(
                old(self).rows.labels(),
                old(self).chord_groups.horizontal@,
                old(self).chord_groups.vertical@,
            ),
        ensures
            final(self).valid(),
            final(self).cuts_ready(),
            selection_proof::frame(old(self), final(self)),
    {
        let groups = &self.chord_groups;
        let matching = &mut self.matching;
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
    }
}

impl SparseOptimalScratch64 {
    fn sparse_partition(&mut self) -> (result: Result<&[Rectangle], SparseQuadError>)
        requires
            old(self).valid(),
            old(self).rows.valid(),
            old(self).rows.boundaries_complete(),
            old(self).cuts_ready(),
        ensures
            final(self).valid(),
            final(self).rows == old(self).rows,
            match result {
                Ok(rectangles) => rectangles@ == final(self).rectangles@ && rectangles@
                    == final(self).canonical() && rectangles@
                    == crate::partition::optimality::result_for(old(self).rows.labels())
                    && crate::partition::optimal(old(self).rows.labels(), rectangles@),
                Err(_) => false,
            },
    {
        let cut_boundaries = build_cut_masks(
            self.chord_groups.vertical.as_slice(),
            self.matching.selected_vertical(),
            &mut self.vertical_cut_masks,
        )?;

        proof {
            scratch_proof::prepare_output(self, cut_boundaries);
        }
        {
            let result = &mut self.rectangles;
            result.clear();
            let mut scanner = scan::RectScan::new(
                &self.rows,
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
            old(self).rows.valid(),
            old(self).rows.boundaries_complete(),
            old(self).cuts_ready(),
            old(events)@ == Seq::empty(),
        ensures
            final(self).valid(),
            final(self).rows == old(self).rows,
            sink::proof::delivery(final(self).canonical(), final(events)@, result),
            crate::partition::optimal(old(self).rows.labels(), final(self).canonical()),
            final(self).canonical() == crate::partition::optimality::result_for(
                old(self).rows.labels(),
            ),
    {
        let cut_boundaries = build_cut_masks(
            self.chord_groups.vertical.as_slice(),
            self.matching.selected_vertical(),
            &mut self.vertical_cut_masks,
        )?;
        proof {
            scratch_proof::prepare_output(self, cut_boundaries);
        }
        let result = partition_rows(
            &self.rows,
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

/// 逐行位图只在 prepare 后有效。输入失败可留下局部标签，下次加载会覆盖整张图。
struct Rows {
    grid: DenseLabels64,
    breaks: [u64; 64],
    boundaries: u64,
}

impl Rows {
    spec fn labels(&self) -> Seq<u16> {
        self.grid@
    }

    spec fn line_spec(&self, y: int) -> Seq<u16> {
        self.labels().subrange(64 * y, 64 * y + 64)
    }

    spec fn valid(&self) -> bool {
        self.labels().len() == 4096 && forall|y: int|
            0 <= y < 64 ==> tips::boundary(self.labels(), false, y, #[trigger] self.breaks@[y])
    }

    spec fn boundaries_complete(&self) -> bool {
        forall|y: u64|
            0 < y < 64 && !#[trigger] proof::bit(self.boundaries, y) ==> self.line_spec(y as int)
                == self.line_spec(y as int - 1)
    }
}

impl SparseOptimalScratch64 {
    fn load(&mut self, leaves: &[QuadLeaf64]) -> (result: Result<(), SparseQuadError>)
        requires
            old(self).valid(),
        ensures
            final(self).valid(),
            input_proof::checked(leaves@, result),
            result.is_ok() == input_proof::valid(leaves@),
            result.is_ok() ==> final(self).axes_ready() && final(self).rows.labels()
                == input_proof::labels(leaves@),
            result is Err ==> failure_proof::failure_for(leaves@) == Some(result->Err_0),
    {
        let mut occupied = [0u64;64];
        match dense::rasterize_leaves(leaves, &mut self.rows.grid, &mut occupied) {
            Err(e) => {
                proof {
                    let other = choose|other: SparseQuadError|
                        failure_proof::raster_error(leaves@, other);
                    failure_proof::raster_unique(leaves@, e, other);
                }
                Err(e)
            },
            Ok(()) => {
                self.prepare();
                Ok(())
            },
        }
    }

    fn prepare(&mut self)
        requires
            old(self).valid(),
        ensures
            final(self).axes_ready(),
            final(self).rows.labels() == old(self).rows.labels(),
    {
        let mut columns = [0u64;64];
        let rows = &mut self.rows;
        let mut hs = [0u64;64];
        let mut vs = [0u64;64];
        rows.boundaries = dense::masks(
            &rows.grid,
            &mut rows.breaks,
            &mut columns,
            &mut hs,
            &mut vs,
        );
        tips::extract::<true>(&rows.grid, &rows.breaks, &hs, &mut self.chord_groups.horizontal);
        tips::extract::<false>(&rows.grid, &columns, &vs, &mut self.chord_groups.vertical);
        proof {
            chord_proof::extraction_complete(rows.labels(), false, self.chord_groups.horizontal@);
            chord_proof::extraction_complete(rows.labels(), true, self.chord_groups.vertical@);
        }
    }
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
}

// Cut / 分区类型
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Cut<const VERTICAL: bool> {
    line: u8,
    start: u8,
    end: u8,
}

#[cfg(verus_only)]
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
    rows: &Rows,
    vertical_cut_masks: &FixedVec<u128, EDGE>,
    cut_boundaries: u64,
    scratch: &mut PartitionScratch,
    sink: F,
    #[cfg(verus_only)]
    events: &mut Ghost<Seq<sink::proof::Event>>,
) -> (result: Result<usize, SparseQuadError>) where
    F: FnMut(Rectangle) -> Result<(), SparseQuadError>,

    requires
        scan::proof::ready(rows, vertical_cut_masks@, cut_boundaries),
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
            ),
            final(events)@,
            result,
        ),
{
    let mut scanner = scan::RectScan::new(rows, vertical_cut_masks, cut_boundaries, scratch)?;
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

/// 水平选择只参与最优性证明。按竖弦编号直接写入端点事件，不保存额外的切线数组。
fn build_cut_masks(
    chords: &[ValuedChord],
    indices: &[u16],
    vertical_masks: &mut FixedVec<u128, EDGE>,
) -> (result: Result<u64, SparseQuadError>)
    requires
        old(vertical_masks).valid(),
        crate::optimal::matching::proof::valid_indices(indices@, chords@.len()),
        mask_proof::vertical_input(selection_proof::projected::<true>(chords@, indices@)),
    ensures
        result.is_ok(),
        final(vertical_masks).valid(),
        mask_proof::built(
            selection_proof::projected::<true>(chords@, indices@),
            final(vertical_masks)@,
            result->Ok_0,
        ),
{
    let ghost vertical_cuts = selection_proof::projected::<true>(chords@, indices@);
    vertical_masks.clear();
    vertical_masks.resize(EDGE, 0);

    let mut boundaries = 0u64;

    let mut index = 0;
    proof {
        mask_proof::vertical_started(vertical_cuts);
    }
    while index < indices.len()
        invariant
            vertical_masks.valid(),
            crate::optimal::matching::proof::valid_indices(indices@, chords@.len()),
            vertical_cuts == selection_proof::projected::<true>(chords@, indices@),
            mask_proof::vertical_events(vertical_cuts, index as int, vertical_masks@, boundaries),
        decreases vertical_cuts.len() - index,
    {
        let chord = chords[usize::from(indices[index])].chord;
        let cut = VerticalCut { line: chord.x1, start: chord.y1, end: chord.y2 };
        proof {
            assert(cut == vertical_cuts[index as int]);
        }
        insert_vertical_cut(
            cut,
            vertical_masks.as_mut_slice(),
            &mut boundaries,
            Ghost((vertical_cuts, index as int)),
        )?;
        index += 1;
    }
    // 同向 chord 在相同 x 上连端点都互不重叠，因此每个 x 的覆盖数仅为 0/1。
    // 起止端点 XOR 后做前缀即可重建 OR 覆盖；end=64 在最终关闭时隐式处理。
    let mut active = 0u128;
    // 没有竖切线时，清零后的 64 行已是最终覆盖掩码。
    let mut row = if indices.is_empty() {
        EDGE
    } else {
        0
    };
    proof {
        mask_proof::prefix_started(vertical_cuts, vertical_masks@, boundaries);
    }
    while row < EDGE
        invariant
            vertical_masks.valid(),
            mask_proof::vertical_prefix(vertical_cuts, vertical_masks@, row as int, active),
        decreases 64 - row,
    {
        prefix_vertical_row(row, vertical_masks.as_mut_slice(), &mut active, Ghost(vertical_cuts));
        row += 1;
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

} // verus!
#[cfg(verus_only)]
mod chord_proof {
    use super::ValuedChord;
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
        items.len() <= 1953,
{
    broadcast use vstd::seq_lib::group_seq_properties;
    broadcast use vstd::set_lib::group_set_properties;

    good::chord_capacity(labels, vertical);
    ids(items).unique_seq_to_set();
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
        ordered(items),
        items.len() <= 1953,
        ids(items).no_duplicates(),
    ensures
        crate::optimal::graph::proof::chords_valid(items, vertical),
{
    assert forall|i: int| 0 <= i < items.len() implies #[trigger] items[i].well_formed(
        vertical,
    ) by {
        assert(native_good(labels, vertical, items[i]));
    }
    assert forall|i: int, j: int| 0 <= i < j < items.len() implies (#[trigger] items[i]).line() < (
    #[trigger] items[j]).line() || items[i].line() == items[j].line() && items[i].end()
        < items[j].start() by {
        assert(items[i].id() < items[j].id());
        if items[i].line() == items[j].line() {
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
        assert(native_good(labels, vertical, items[i]));
        assert(native_good(labels, vertical, items[j]));
    }
}

} // verus!
}
#[cfg(verus_only)]
mod cut_proof {
    //! 原始切线、good chord 集合与实际扫描 Ready 的几何连接。

    use super::{Cut, HorizontalCut, Rows, VerticalCut, mask_proof as masks, scan};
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

pub(super) proof fn built_vertical(vertical: Seq<VerticalCut>, vm: Seq<u128>, boundaries: u64)
    requires
        masks::built(vertical, vm, boundaries),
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
    vertical: Seq<VerticalCut>,
    vm: Seq<u128>,
    boundaries: u64,
    row: u8,
)
    requires
        masks::built(vertical, vm, boundaries),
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
    rows: &Rows,
    selected: Set<int>,
    horizontal: Seq<HorizontalCut>,
    vertical: Seq<VerticalCut>,
    vm: Seq<u128>,
    boundaries: u64,
)
    requires
        rows.valid(),
        rows.boundaries_complete(),
        good::independent(rows.labels(), selected),
        selected_cuts(selected, horizontal, vertical),
        masks::built(vertical, vm, boundaries),
    ensures
        scan::proof::ready(rows, vm, boundaries),
        scan::proof::selection(rows.labels(), vm) == optimality::vertical_part(selected),
{
    broadcast use vstd::set_lib::group_set_properties;

    built_vertical(vertical, vm, boundaries);
    let vs = optimality::vertical_part(selected);
    assert(vs.subset_of(good::chords(rows.labels(), true)));
    derived_vertical(rows.labels(), vm, vs);
    let combined = rows.boundaries | boundaries;
    assert forall|y: u64|
        0 < y < 64 && !#[trigger] axis::bit(combined, y) implies scan::proof::smooth(
        rows,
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
        vertical_unchanged(vertical, vm, boundaries, row);
    }
}

pub(super) proof fn prepared_optimal(
    rows: &Rows,
    selected: Set<int>,
    horizontal: Seq<HorizontalCut>,
    vertical: Seq<VerticalCut>,
    vm: Seq<u128>,
    boundaries: u64,
)
    requires
        rows.valid(),
        rows.boundaries_complete(),
        good::maximum_independent(rows.labels(), selected),
        selected_cuts(selected, horizontal, vertical),
        masks::built(vertical, vm, boundaries),
    ensures
        scan::proof::ready(rows, vm, boundaries),
        scan::proof::selection(rows.labels(), vm) == optimality::vertical_part(selected),
        crate::partition::optimal(
            rows.labels(),
            scan_model::canonical(rows.labels(), scan::proof::selection(rows.labels(), vm)),
        ),
{
    ready(rows, selected, horizontal, vertical, vm, boundaries);
    scan_count::minimum_partition(rows.labels(), selected);
}

#[cfg(reject_cut_wrong_selection)]
proof fn reject_wrong_selection(
    rows: &Rows,
    selected: Set<int>,
    horizontal: Seq<HorizontalCut>,
    vertical: Seq<VerticalCut>,
    vm: Seq<u128>,
    boundaries: u64,
)
    requires
        rows.valid(),
        rows.boundaries_complete(),
        good::independent(rows.labels(), selected),
        selected_cuts(selected, horizontal, vertical),
        masks::built(vertical, vm, boundaries),
{
    ready(rows, selected, horizontal, vertical, vm, boundaries);
    assert(scan::proof::selection(rows.labels(), vm) != optimality::vertical_part(selected));
}

#[cfg(reject_cut_nonoptimal)]
proof fn reject_nonoptimal(labels: Seq<u16>, selected: Set<int>)
    requires
        labels.len() == 4096,
        good::maximum_independent(labels, selected),
{
    scan_count::minimum_partition(labels, selected);
    assert(!crate::partition::optimal(
        labels,
        scan_model::canonical(labels, optimality::vertical_part(selected)),
    ));
}

} // verus!
}

#[cfg(verus_only)]
mod history_proof {
    //! 当前标签图的规范选线与实际位图扫描序列；不依赖 scratch 的旧字段。

    use super::{HorizontalCut, Rows, VerticalCut, cut_proof as cuts, mask_proof as masks, scan};
    use crate::partition::{optimality, scan_model};
    use vstd::prelude::*;

    verus! {

pub(super) proof fn prepared(
    rows: &Rows,
    selected: Set<int>,
    horizontal: Seq<HorizontalCut>,
    vertical: Seq<VerticalCut>,
    vm: Seq<u128>,
    boundaries: u64,
)
    requires
        rows.valid(),
        rows.boundaries_complete(),
        optimality::canonical_choice(rows.labels(), selected),
        cuts::selected_cuts(selected, horizontal, vertical),
        masks::built(vertical, vm, boundaries),
    ensures
        scan_model::canonical(rows.labels(), scan::proof::selection(rows.labels(), vm))
            == optimality::result_for(rows.labels()),
{
    cuts::ready(rows, selected, horizontal, vertical, vm, boundaries);
    optimality::selected_for_unique(rows.labels(), selected);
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

pub(super) open spec fn built(
    vertical: Seq<VerticalCut>,
    vertical_masks: Seq<u128>,
    boundaries: u64,
) -> bool {
    vertical_input(vertical) && vertical_masks.len() == 64 && vertical_marked(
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

} // verus!
}

#[cfg(verus_only)]
pub(super) mod proof {
    use super::{QuadLeaf64, SparseQuadError};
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

pub(in crate::optimal) open spec fn bit(mask: u64, p: u64) -> bool {
    (mask >> p) & 1 == 1
}

pub(super) proof fn lowest(mask: u64)
    ensures
        vstd::std_specs::bits::u64_trailing_zeros(mask) <= 64,
        mask != 0 ==> vstd::std_specs::bits::u64_trailing_zeros(mask) < 64,
{
    vstd::std_specs::bits::axiom_u64_trailing_zeros(mask);
}

pub(in crate::optimal) proof fn cleared_lowest(mask: u64, slot: u64, next: u64)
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

} // verus!
}
#[cfg(verus_only)]
mod scan_proof {
    use super::{ActiveRect, Run};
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
        self.chord_groups.horizontal.valid() && self.chord_groups.vertical.valid()
            && self.matching.selection_ready() && self.vertical_cut_masks.valid()
            && self.partition.runs.valid() && self.partition.active.valid()
            && self.partition.next_active.valid() && self.rectangles.valid()
    }

    pub closed spec fn initialized(&self) -> bool {
        self.valid() && self.rows.labels() == Seq::new(4096, |_: int| 0u16)
            && self.chord_groups.horizontal@.len() == 0 && self.chord_groups.vertical@.len() == 0
            && self.matching.selected_horizontal_view().len() == 0
            && self.matching.selected_vertical_view().len() == 0 && self.vertical_cut_masks@.len()
            == 0 && self.partition.runs@.len() == 0 && self.partition.active@.len() == 0
            && self.partition.next_active@.len() == 0 && self.rectangles@.len() == 0
    }

    pub(in crate::optimal::sparse) open spec fn canonical(&self) -> Seq<crate::optimal::Rectangle> {
        crate::partition::scan_model::canonical(
            self.rows.labels(),
            scan::proof::selection(self.rows.labels(), self.vertical_cut_masks@),
        )
    }

    pub(in crate::optimal::sparse) open spec fn axes_ready(&self) -> bool {
        self.valid() && self.rows.valid() && self.rows.boundaries_complete()
            && super::selection_proof::complete(
            self.rows.labels(),
            self.chord_groups.horizontal@,
            self.chord_groups.vertical@,
        )
    }

    #[verifier::opaque]
    pub open(in crate::optimal::sparse) spec fn produced(
        &self,
        labels: Seq<u16>,
        rectangles: Seq<crate::optimal::Rectangle>,
    ) -> bool {
        self.valid() && self.rows.valid() && self.rows.labels() == labels && rectangles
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
        scratch.chord_groups.horizontal.valid(),
        scratch.chord_groups.horizontal@.len() == 0,
        scratch.chord_groups.vertical.valid(),
        scratch.chord_groups.vertical@.len() == 0,
        scratch.matching.selection_ready(),
        scratch.matching.selected_horizontal_view().len() == 0,
        scratch.matching.selected_vertical_view().len() == 0,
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
        scratch.rows.labels() == Seq::new(4096, |_: int| 0u16),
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
    crate::optimal::fixed::FixedVec::establish(&scratch.chord_groups.horizontal);
    crate::optimal::fixed::FixedVec::establish(&scratch.chord_groups.vertical);
    crate::optimal::matching::MatchingScratch::establish(&scratch.matching);
    crate::optimal::fixed::FixedVec::establish(&scratch.vertical_cut_masks);
    crate::optimal::fixed::FixedVec::establish(&scratch.partition.runs);
    crate::optimal::fixed::FixedVec::establish(&scratch.partition.active);
    crate::optimal::fixed::FixedVec::establish(&scratch.partition.next_active);
    crate::optimal::fixed::FixedVec::establish(&scratch.rectangles);
}

pub(super) proof fn prepare_output(scratch: &SparseOptimalScratch64, boundaries: u64)
    requires
        scratch.valid(),
        scratch.rows.valid(),
        scratch.rows.boundaries_complete(),
        scratch.cuts_ready(),
        mask_proof::built(scratch.vertical_cuts(), scratch.vertical_cut_masks@, boundaries),
    ensures
        scan::proof::ready(&scratch.rows, scratch.vertical_cut_masks@, boundaries),
        crate::partition::optimal(scratch.rows.labels(), scratch.canonical()),
        scratch.canonical() == crate::partition::optimality::result_for(scratch.rows.labels()),
{
    cut_proof::prepared_optimal(
        &scratch.rows,
        scratch.chosen(),
        scratch.horizontal_cuts(),
        scratch.vertical_cuts(),
        scratch.vertical_cut_masks@,
        boundaries,
    );
    super::history_proof::prepared(
        &scratch.rows,
        scratch.chosen(),
        scratch.horizontal_cuts(),
        scratch.vertical_cuts(),
        scratch.vertical_cut_masks@,
        boundaries,
    );
}

#[cfg(reject_scratch_unprepared)]
proof fn reject_scratch_unprepared(scratch: &SparseOptimalScratch64)
    requires
        scratch.valid(),
{
    assert(scratch.rows.valid());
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
    horizontal.len() <= 1953 && vertical.len() <= 1953 && chords::ordered(horizontal)
        && chords::ordered(vertical) && chords::all_good(labels, false, horizontal)
        && chords::all_good(labels, true, vertical) && chords::ids(horizontal).no_duplicates()
        && chords::ids(vertical).no_duplicates() && chords::ids(horizontal).to_set()
        == good::chords(labels, false) && chords::ids(vertical).to_set() == good::chords(
        labels,
        true,
    )
}

impl SparseOptimalScratch64 {
    pub(super) open spec fn horizontal_cuts(&self) -> Seq<HorizontalCut> {
        projected::<false>(self.chord_groups.horizontal@, self.matching.selected_horizontal_view())
    }

    pub(super) open spec fn vertical_cuts(&self) -> Seq<VerticalCut> {
        projected::<true>(self.chord_groups.vertical@, self.matching.selected_vertical_view())
    }

    pub(super) open spec fn chosen(&self) -> Set<int> {
        cut_proof::cut_ids(self.horizontal_cuts()).union(cut_proof::cut_ids(self.vertical_cuts()))
    }

    pub(super) open spec fn cuts_ready(&self) -> bool {
        matching::valid_indices(
            self.matching.selected_vertical_view(),
            self.chord_groups.vertical@.len(),
        ) && self.matching.selection_ready() && mask_proof::input(self.horizontal_cuts())
            && mask_proof::vertical_input(self.vertical_cuts()) && cut_proof::selected_cuts(
            self.chosen(),
            self.horizontal_cuts(),
            self.vertical_cuts(),
        ) && good::maximum_independent(self.rows.labels(), self.chosen())
            && optimality::canonical_choice(self.rows.labels(), self.chosen())
    }
}

pub(super) open spec fn frame(
    before: &SparseOptimalScratch64,
    after: &SparseOptimalScratch64,
) -> bool {
    before.rows == after.rows && before.chord_groups == after.chord_groups
        && before.vertical_cut_masks == after.vertical_cut_masks && before.partition
        == after.partition && before.rectangles == after.rectangles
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

proof fn live_count(labels: Seq<u16>, v: bool, a: Seq<ValuedChord>, b: Seq<ValuedChord>)
    requires
        chords::ids(a).no_duplicates(),
        chords::all_good(labels, v, a),
        chords::all_good(labels, !v, b),
        chords::ids(a).to_set() == good::chords(labels, v),
        chords::ids(b).to_set() == good::chords(labels, !v),
    ensures
        graph::involved(a, b, a.len() as int).len() == optimality::involved(labels, v).len(),
{
    broadcast use vstd::set_lib::group_set_properties;
    broadcast use Set::lemma_map_contains;

    let active = graph::involved(a, b, a.len() as int);
    let ids = optimality::involved(labels, v);
    crate::optimal::hk::cover_proof::vertices_view(a.len());
    assert(bounded(a, active));
    image_size(a, active);
    image_good(labels, v, a, active);
    assert forall|id: int| #[trigger] image(a, active).contains(id) implies ids.contains(id) by {
        let i = choose|i: int| active.contains(i) && #[trigger] a[i].id() == id;
        assert(graph::adjacent(a[i], b));
        let j = choose|j: int| 0 <= j < b.len() && #[trigger] graph::closed_conflict(a[i], b[j]);
        chords::native_id(labels, v, a[i]);
        chords::native_id(labels, !v, b[j]);
        assert(good::intersects(id, b[j].id()));
        assert(good::chords(labels, !v).contains(b[j].id()));
    }
    assert forall|id: int| #[trigger] ids.contains(id) implies image(a, active).contains(id) by {
        let other = choose|p: int|
            good::chords(labels, !v).contains(p) && #[trigger] good::intersects(id, p);
        assert(chords::ids(a).contains(id));
        assert(chords::ids(b).contains(other));
        let i = choose|i: int| 0 <= i < chords::ids(a).len() && chords::ids(a)[i] == id;
        let j = choose|j: int| 0 <= j < chords::ids(b).len() && chords::ids(b)[j] == other;
        chords::native_id(labels, v, a[i]);
        chords::native_id(labels, !v, b[j]);
        assert(graph::closed_conflict(a[i], b[j]));
        assert(active.contains(i));
    }
    assert(image(a, active) =~= ids);
}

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
    let result = selected(horizontal, vertical, left, right);
    live_count(labels, false, horizontal, vertical);
    live_count(labels, true, vertical, horizontal);
    assert(optimality::horizontal_first(labels) == graph::horizontal_first(horizontal, vertical));
    assert forall|other: Set<int>| #[trigger]
        good::maximum_independent(labels, other) implies if graph::horizontal_first(
        horizontal,
        vertical,
    ) {
        optimality::horizontal_part(result).subset_of(optimality::horizontal_part(other))
    } else {
        optimality::vertical_part(result).subset_of(optimality::vertical_part(other))
    } by {
        preimage_maximum(labels, horizontal, vertical, other);
        if graph::horizontal_first(horizontal, vertical) {
            let hs = optimality::horizontal_part(other);
            let indices = preimage(horizontal, hs);
            assert(matching::index_set(left).subset_of(indices));
            assert forall|id: int| #[trigger]
                optimality::horizontal_part(result).contains(id) implies hs.contains(id) by {
                let i = choose|i: int|
                    matching::index_set(left).contains(i) && #[trigger] horizontal[i].id() == id;
                assert(indices.contains(i));
            }
        } else {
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
        chords::ordered(chords),
        chords.len() <= 1953,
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
    let ghost output = projected::<false>(chords@, indices@);
    assert(output[0].line == 3);
}

#[cfg(reject_select_vertical_projection)]
fn reject_vertical_projection() {
    let chords = [ValuedChord::on_axis::<false>(2, 1, 3, 7)];
    let indices = [0u16];
    let ghost output = projected::<true>(chords@, indices@);
    assert(output[0].start == 2);
}

} // verus!
}

#[cfg(verus_only)]
mod failure_proof {
    //! 从最短非法前缀确定光栅化失败原因。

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

pub(super) open spec fn failure_for(leaves: Seq<QuadLeaf64>) -> Option<SparseQuadError> {
    if input::valid(leaves) {
        None
    } else {
        Some(choose|e: SparseQuadError| raster_error(leaves, e))
    }
}

} // verus!
}
#[cfg(verus_only)]
mod input_proof {
    use super::{QuadLeaf64, SparseQuadError, failure_proof as failure, proof as axis};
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

#[cfg(reject_input_valid_failure)]
fn reject_input_valid_failure(leaves: &[QuadLeaf64], scratch: &mut super::SparseOptimalScratch64)
    requires
        valid(leaves@),
        old(scratch).valid(),
{
    let result = scratch.load(leaves);
    assert(result is Err);
}

#[cfg(reject_input_overlap_success)]
fn reject_input_overlap_success(leaves: &[QuadLeaf64], scratch: &mut super::SparseOptimalScratch64)
    requires
        checked(leaves@, Err(SparseQuadError::Overlap)),
        old(scratch).valid(),
{
    let result = scratch.load(leaves);
    assert(result is Ok);
}

#[cfg(reject_input_raster_pixel)]
fn reject_input_raster_pixel(
    leaves: &[QuadLeaf64],
    labels: &mut super::DenseLabels64,
    occupied: &mut [u64; 64],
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
    scratch: &mut super::SparseOptimalScratch64,
    error: SparseQuadError,
)
    requires
        failure::failure_for(leaves@) == Some(error),
        old(scratch).valid(),
{
    let result = scratch.load(leaves);
    assert(result is Err);
    assert(result->Err_0 != error);
}

} // verus!
}
