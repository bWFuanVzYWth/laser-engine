//! 连续标签切面：按 512-bit 逻辑块比较相邻行／像素，直接构造最大同色区间。
#[cfg(verus_only)]
use super::failure_proof as failure;
#[cfg(verus_only)]
use super::input_proof as input;
#[cfg(verus_only)]
use super::proof as axis_owner;
#[cfg(verus_only)]
use vstd::prelude::*;

use super::{
    AxisIntervals, EDGE, EDGE_U8, Interval, IntervalBucket, LineRange, QuadLeaf64,
    SparseOptimalScratch64, SparseQuadError, build_complete_axis_intervals_from_buckets,
    cell_range_mask, prepare_interval_buckets, reserve_exact, validate_leaf_shape,
};
use crate::optimal::types::{PackedRectangles64, Rectangle};
use crate::optimal::{copy, get, get_mut, slice_mut};
use vstd::prelude::{Ghost, Seq, verus};

verus! {

// 少量大叶子保留事件路径；大量叶子用紧凑网格减少两轴散写。
pub(super) const DENSE_LEAF_THRESHOLD: usize = 512;

/// 行主序的 64×64 标签切面。0 为背景，其余值为调用方的颜色／材质键。
/// 固定网格隐含边界与无重叠条件，无需构造单位正方形列表。
#[repr(C, align(64))]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DenseLabels64 {
    rows: [[u16; EDGE]; EDGE],
}

impl DenseLabels64 {
    /// 创建空切面，不调用堆分配器。
    #[must_use]
    pub const fn new() -> (result: Self)
        ensures
            result@ == Seq::new(4096, |_: int| 0u16),
    {
        let output = Self { rows: [[0;EDGE];EDGE] };
        proof {
            proof::empty_labels(&output);
        }
        output
    }

    /// 取得行主序标签。每行含两个 512-bit 逻辑块。
    #[must_use]
    pub const fn rows(&self) -> (result: &[[u16; EDGE]; EDGE])
        ensures
            self@.len() == 4096,
            forall|p: int| 0 <= p < 4096 ==> #[trigger] self@[p] == result@[p / 64]@[p % 64],
            forall|y: int, x: int|
                0 <= y < 64 && 0 <= x < 64 ==> #[trigger] result@[y]@[x] == self@[y * 64 + x],
    {
        proof {
            proof::label_layout(self);
        }
        &self.rows
    }

    /// 上游可直接写入目标布局；任意 u16 标签组合均是合法像素图。
    pub const fn rows_mut(&mut self) -> (result: &mut [[u16; EDGE]; EDGE])
        ensures
            old(self)@.len() == 4096,
            final(self)@.len() == 4096,
            forall|p: int| 0 <= p < 4096 ==> #[trigger] old(self)@[p] == result@[p / 64]@[p % 64],
            forall|y: int, x: int|
                0 <= y < 64 && 0 <= x < 64 ==> #[trigger] result@[y]@[x] == old(self)@[y * 64 + x],
            forall|p: int|
                0 <= p < 4096 ==> #[trigger] final(self)@[p] == final(result)@[p / 64]@[p % 64],
    {
        proof {
            proof::label_layout(self);
        }
        &mut self.rows
    }

    /// 清空标签，复用已有存储。
    pub fn clear(&mut self)
        ensures
            final(self)@ == Seq::new(4096, |_: int| 0u16),
    {
        {
            let pixels = verus_std_ext::flatten64(&mut self.rows);
            verus_std_ext::fill_u16(pixels, 0);
        }
        proof {
            proof::empty_labels(self);
        }
    }
}

impl Default for DenseLabels64 {
    fn default() -> (result: Self)
        ensures
            result@ == Seq::new(4096, |_: int| 0u16),
    {
        Self::new()
    }
}

impl SparseOptimalScratch64 {
    /// 直接分解原生连续标签切面，返回借用结果，不分配堆内存。
    /// 输入无需叶子形状、排序或重叠校验；0 表示背景。
    ///
    /// # Errors
    /// 任意标签图均成功。
    pub fn decompose_labels_borrowed(&mut self, labels: &DenseLabels64) -> (result: Result<
        &[Rectangle],
        SparseQuadError,
    >)
        ensures
            final(self).dense_borrowed(labels@, result),
    {
        proof {
            reveal(SparseOptimalScratch64::dense_borrowed);
            reveal(SparseOptimalScratch64::produced);
            super::scratch_proof::establish(&*self);
        }
        build_axes(labels, &mut self.rows, &mut self.columns, &mut self.column_buckets)?;
        proof {
            super::scratch_proof::represented_rows(&self.rows, labels@);
        }
        self.decompose_intervals_borrowed()
    }

    /// 连续标签切面的直接 sink 输出，库不分配堆内存或写入中间矩形数组。
    /// 成功次数、失败调用与前缀语义同 [`Self::decompose_into`]。
    ///
    /// # Errors
    /// sink 错误原样返回；已输出前缀不回滚。
    pub fn decompose_labels_into<F>(
        &mut self,
        labels: &DenseLabels64,
        sink: F,
        #[cfg(verus_only)]
        events: &mut Ghost<Seq<super::sink::proof::Event>>,
    ) -> (result: Result<usize, SparseQuadError>) where
        F: FnMut(Rectangle) -> Result<(), SparseQuadError>,

        ensures
            final(self).dense_delivery(labels@, final(events)@, result),
    {
        proof {
            reveal(SparseOptimalScratch64::dense_delivery);
            events@ = Seq::empty();
            super::scratch_proof::establish(self);
        }
        build_axes(labels, &mut self.rows, &mut self.columns, &mut self.column_buckets)?;
        proof {
            super::scratch_proof::represented_rows(&self.rows, labels@);
        }
        super::extract_sparse_chords(&self.rows, &self.columns, &mut self.chord_groups)?;
        self.select_cuts()?;
        self.sparse_partition_into(
            sink,
            #[cfg(verus_only)]
            events,
        )
    }

    /// 将连续标签切面的矩形直接写入调用方的 packed bounds / labels。
    /// 入口先清空旧输出；成功时返回值、有效长度及 sink 成功次数相同。
    ///
    /// # Errors
    /// 任意标签图均成功。
    pub fn decompose_labels_packed(
        &mut self,
        labels: &DenseLabels64,
        output: &mut PackedRectangles64,
    ) -> (result: Result<usize, SparseQuadError>)
        ensures
            final(self).dense_packed(labels@, final(output), result),
    {
        proof {
            reveal(SparseOptimalScratch64::dense_packed);
            reveal(SparseOptimalScratch64::produced);
            super::scratch_proof::establish(&*self);
        }
        output.clear();
        build_axes(labels, &mut self.rows, &mut self.columns, &mut self.column_buckets)?;
        proof {
            super::scratch_proof::represented_rows(&self.rows, labels@);
        }
        self.decompose_intervals_packed(output)
    }
}

/// 检查并写入一个单位叶子；空像素写入外保留整幅输入视图。
#[inline]
fn rasterize_unit_leaf(leaf: &QuadLeaf64, labels: &mut DenseLabels64) -> (result: Result<
    (),
    SparseQuadError,
>)
    requires
        leaf.lod == 0,
    ensures
        raster_proof::unit_write(old(labels)@, final(labels)@, *leaf, result),
        raster_proof::leaf_context(old(labels)@, final(labels)@, *leaf, result),
{
    proof {
        input::unit_bounds(*leaf);
        proof::label_layout(labels);
    }
    let result = if (leaf.u | leaf.v) >= EDGE_U8 {
        Err(SparseQuadError::OutOfBounds)
    } else {
        let index = usize::from(leaf.v) * EDGE + usize::from(leaf.u);
        let occupied = {
            let pixel = get_mut(verus_std_ext::flatten64(&mut labels.rows), index);
            if *pixel != 0 {
                true
            } else {
                *pixel = leaf.value.get();
                false
            }
        };
        proof {
            assert(index as int == input::origin(*leaf));
            proof::label_layout(labels);
            if occupied {
                assert(old(labels)@[index as int] != 0);
                assert(labels@ =~= old(labels)@);
            } else {
                assert(old(labels)@[index as int] == 0);
                assert(labels@ =~= old(labels)@.update(index as int, leaf.value@));
            }
        }
        if occupied {
            Err(SparseQuadError::Overlap)
        } else {
            Ok(())
        }
    };
    proof {
        raster_proof::unit_frontiers(old(labels)@, labels@, *leaf, result);
    }
    result
}

fn rasterize_unit_leaves(leaves: &[QuadLeaf64], labels: &mut DenseLabels64) -> (result: Result<
    (),
    SparseQuadError,
>)
    requires
        old(labels)@ == Seq::new(4096, |_: int| 0u16),
        forall|i: int| 0 <= i < leaves@.len() ==> #[trigger] leaves@[i].lod == 0,
    ensures
        input::checked(leaves@, result),
        result.is_ok() == input::valid(leaves@),
        result.is_ok() ==> final(labels)@ == input::labels(leaves@),
        result is Err ==> failure::raster_error(leaves@, result->Err_0),
{
    proof {
        input::empty_labels();
    }
    let mut index = 0;
    while index < leaves.len()
        invariant
            index <= leaves@.len(),
            input::valid(leaves@.take(index as int)),
            labels@ == input::labels(leaves@.take(index as int)),
            forall|i: int| 0 <= i < leaves@.len() ==> #[trigger] leaves@[i].lod == 0,
        decreases leaves@.len() - index,
    {
        let leaf = get(leaves, index);
        let result = rasterize_unit_leaf(leaf, labels);
        proof {
            input::prefix_step(leaves@, index as int);
        }
        proof {
            if result is Err {
                failure::raster_failed(leaves@, index as int, result->Err_0);
                input::error_prefix(leaves@, index as int + 1, result->Err_0);
                input::checked_status(leaves@, result);
            }
        }
        result?;
        index += 1;
    }
    proof {
        assert(leaves@.take(index as int) =~= leaves@);
    }
    Ok(())
}

/// 先按占用位拒绝重叠，再提交同一行的位与标签；不把占用位解释为事件 bucket。
#[inline]
fn rasterize_row(
    row: &mut [u16; EDGE],
    occupied: &mut u64,
    start: u8,
    end: u8,
    mask: u64,
    value: u16,
) -> (result: Result<(), SparseQuadError>)
    requires
        start < end <= 64,
        value != 0,
        crate::geometry::cell_bits(start, end, mask),
        raster_proof::row_occupancy(old(row)@, *old(occupied)),
    ensures
        raster_proof::row_step(
            old(row)@,
            final(row)@,
            *old(occupied),
            *final(occupied),
            start,
            end,
            value,
            result,
        ),
{
    let result = if *occupied & mask != 0 {
        Err(SparseQuadError::Overlap)
    } else {
        *occupied |= mask;
        verus_std_ext::fill_u16(slice_mut(row, usize::from(start)..usize::from(end)), value);
        proof {
            assert(row@ =~= raster_proof::replaced(old(row)@, start, end, value));
        }
        Ok(())
    };
    proof {
        raster_proof::row_effect(
            old(row)@,
            row@,
            *old(occupied),
            *occupied,
            start,
            end,
            mask,
            value,
            result,
        );
    }
    result
}

#[inline]
fn rasterize_row_at(
    labels: &mut DenseLabels64,
    occupied: &mut [IntervalBucket; EDGE],
    y: usize,
    start: u8,
    end: u8,
    mask: u64,
    value: u16,
) -> (result: Result<(), SparseQuadError>)
    requires
        y < 64,
        start < end <= 64,
        value != 0,
        crate::geometry::cell_bits(start, end, mask),
        raster_proof::grid_occupancy(old(labels)@, old(occupied)@),
    ensures
        raster_proof::row_at_step(old(labels)@, final(labels)@, y, start, end, value, result),
        raster_proof::grid_occupancy(final(labels)@, final(occupied)@),
        forall|line: int|
            0 <= line < 64 ==> #[trigger] final(occupied)@[line].items@ == old(
                occupied,
            )@[line].items@,
{
    proof {
        raster_proof::selected_occupancy(labels, occupied@, y);
    }
    let result = {
        let row_occupied = &mut get_mut(occupied, y).starts;
        let row = get_mut(&mut labels.rows, y);
        rasterize_row(row, row_occupied, start, end, mask, value)
    };
    proof {
        raster_proof::row_at_effect(
            old(labels),
            labels,
            old(occupied)@,
            occupied@,
            y,
            start,
            end,
            value,
            result,
        );
    }
    result
}

/// 在叶子的一个横截面提交像素；仅占用位属于该阶段，事件槽保持原值。
#[inline]
fn rasterize_leaf_row(
    leaf: &QuadLeaf64,
    labels: &mut DenseLabels64,
    occupied: &mut [IntervalBucket; EDGE],
    y: u8,
    end_x: u8,
    mask: u64,
) -> (result: Result<(), SparseQuadError>)
    requires
        axis_owner::leaf_valid(*leaf),
        leaf.v <= y < leaf.v as int + crate::geometry::side(leaf.lod),
        end_x == leaf.u as int + crate::geometry::side(leaf.lod),
        crate::geometry::cell_bits(leaf.u, end_x, mask),
        raster_proof::grid_occupancy(old(labels)@, old(occupied)@),
    ensures
        raster_proof::grid_occupancy(final(labels)@, final(occupied)@),
        raster_proof::leaf_row_context(old(labels)@, final(labels)@, *leaf, y, result),
{
    let result = rasterize_row_at(
        labels,
        occupied,
        usize::from(y),
        leaf.u,
        end_x,
        mask,
        leaf.value.get(),
    );
    proof {
        raster_proof::leaf_row_effect(old(labels)@, labels@, *leaf, y, end_x, result);
    }
    result
}

/// 校验一个任意叶子后逐行提交；重叠时允许保留此前已经写入的行。
#[inline]
fn rasterize_quad_leaf(
    leaf: &QuadLeaf64,
    labels: &mut DenseLabels64,
    occupied: &mut [IntervalBucket; EDGE],
) -> (result: Result<(), SparseQuadError>)
    requires
        raster_proof::grid_occupancy(old(labels)@, old(occupied)@),
    ensures
        raster_proof::grid_occupancy(final(labels)@, final(occupied)@),
        raster_proof::leaf_write(old(labels)@, final(labels)@, *leaf, result),
        raster_proof::leaf_context(old(labels)@, final(labels)@, *leaf, result),
{
    let side = match validate_leaf_shape(*leaf) {
        Ok(side) => side,
        Err(error) => {
            proof {
                raster_proof::leaf_frontiers(old(labels)@, labels@, *leaf, Err(error));
            }
            return Err(error);
        },
    };
    let end_x = leaf.u + side;
    let end_y = leaf.v + side;
    let mask = cell_range_mask(leaf.u, end_x);
    let mut y = leaf.v;
    proof {
        raster_proof::leaf_started(labels@, *leaf);
    }
    while y < end_y
        invariant
            raster_proof::grid_occupancy(labels@, occupied@),
            raster_proof::leaf_frontier(old(labels)@, labels@, *leaf, y),
            end_y == leaf.v as int + crate::geometry::side(leaf.lod),
            end_x == leaf.u as int + crate::geometry::side(leaf.lod),
            crate::geometry::cell_bits(leaf.u, end_x, mask),
        decreases end_y - y,
    {
        let result = rasterize_leaf_row(leaf, labels, occupied, y, end_x, mask);
        proof {
            if result is Err {
                raster_proof::leaf_frontiers(old(labels)@, labels@, *leaf, result);
            }
        }
        result?;
        y += 1;
    }
    proof {
        raster_proof::leaf_completed(old(labels)@, labels@, *leaf, end_y);
        raster_proof::leaf_frontiers(old(labels)@, labels@, *leaf, Ok(()));
    }
    Ok(())
}

fn rasterize_mixed_leaves(
    leaves: &[QuadLeaf64],
    labels: &mut DenseLabels64,
    occupied: &mut [IntervalBucket; EDGE],
) -> (result: Result<(), SparseQuadError>)
    requires
        old(labels)@ == Seq::new(4096, |_: int| 0u16),
        raster_proof::grid_occupancy(old(labels)@, old(occupied)@),
    ensures
        raster_proof::grid_occupancy(final(labels)@, final(occupied)@),
        input::checked(leaves@, result),
        result.is_ok() == input::valid(leaves@),
        result.is_ok() ==> final(labels)@ == input::labels(leaves@),
        result is Err ==> failure::raster_error(leaves@, result->Err_0),
{
    proof {
        input::empty_labels();
    }
    let mut index = 0;
    while index < leaves.len()
        invariant
            index <= leaves@.len(),
            input::valid(leaves@.take(index as int)),
            labels@ == input::labels(leaves@.take(index as int)),
            raster_proof::grid_occupancy(labels@, occupied@),
        decreases leaves@.len() - index,
    {
        let result = rasterize_quad_leaf(get(leaves, index), labels, occupied);
        proof {
            input::prefix_step(leaves@, index as int);
        }
        proof {
            if result is Err {
                failure::raster_failed(leaves@, index as int, result->Err_0);
                input::error_prefix(leaves@, index as int + 1, result->Err_0);
                input::checked_status(leaves@, result);
            }
        }
        result?;
        index += 1;
    }
    proof {
        assert(leaves@.take(index as int) =~= leaves@);
    }
    Ok(())
}

/// 任意叶子列表均先校验再形成像素图；成功恰好对应无重叠的合法输入。
pub(super) fn rasterize_leaves(
    leaves: &[QuadLeaf64],
    labels: &mut DenseLabels64,
    occupied: &mut [IntervalBucket; EDGE],
) -> (result: Result<(), SparseQuadError>)
    ensures
        input::checked(leaves@, result),
        result.is_ok() == input::valid(leaves@),
        result.is_ok() ==> final(labels)@ == input::labels(leaves@),
        result is Err ==> failure::raster_error(leaves@, result->Err_0),
{
    labels.clear();
    if super::all_unit_leaves(leaves) {
        // 单位像素直接查目标格；跳过 side、行跨度和占用区间的重复计算。
        return rasterize_unit_leaves(leaves, labels);
    }
    prepare_interval_buckets(occupied);
    proof {
        raster_proof::empty_occupancy(labels@, occupied@);
    }
    rasterize_mixed_leaves(leaves, labels, occupied)
}

/// 比较一个 512-bit 逻辑块；低 32 位逐项表示不等，其余位为零。
#[inline]
fn compare32(a: &[u16], b: &[u16]) -> (mask: u64)
    requires
        a@.len() == 32,
        b@.len() == 32,
    ensures
        proof::block_bits(a@, b@, mask),
{
    verus_std_ext::compare32(a, b)
}

/// 位 x 精确表示两行第 x 个标签不同；接受任意完整的 u16 标签行。
fn row_changes(current: &[u16; EDGE], previous: &[u16; EDGE]) -> (mask: u64)
    ensures
        proof::between_rows(current@, previous@, mask),
{
    let (current_low, current_high) = current.split_at(32);
    let (previous_low, previous_high) = previous.split_at(32);
    let low = compare32(current_low, previous_low);
    let high = compare32(current_high, previous_high);
    let mask = low | (high << 32);
    proof {
        proof::join_rows(current@, previous@, low, high, mask);
    }
    mask
}

/// 位 x 表示行内 x-1 与 x 标签不同；位 0 恒为零，重叠比较的位 32 只保留一次。
fn row_boundaries(row: &[u16; EDGE]) -> (mask: u64)
    ensures
        proof::within_row(row@, mask),
{
    let (low_left, high_right) = row.split_at(32);
    let (_, low_tail) = row.split_at(1);
    let (low_right, _) = low_tail.split_at(32);
    let (_, high_tail) = row.split_at(31);
    let (high_left, _) = high_tail.split_at(32);
    let low = compare32(low_right, low_left);
    let high = compare32(high_right, high_left);
    let mask = (low << 1) | (high << 32);
    proof {
        proof::join_boundaries(row@, low, high, mask);
    }
    mask
}

/// 返回最低变化位；空位集返回 64，全部 u64 输入均可表示为 u8。
const fn first_boundary(mask: u64) -> (position: u8)
    ensures
        proof::first_bit(mask, position),
        position == vstd::std_specs::bits::u64_trailing_zeros(mask),
{
    proof {
        vstd::std_specs::bits::axiom_u64_trailing_zeros(mask);
    }
    mask.trailing_zeros() as u8
}

/// 追加一行最大非零 runs，最多使用 64 个槽并保持已发布的线范围。
/// 内部剩余预算由构建器按已处理行数建立，不限制公开标签图的输入域。
fn append_row(row: &[u16; EDGE], output: &mut AxisIntervals) -> (result: Result<
    LineRange,
    SparseQuadError,
>)
    requires
        old(output).valid(),
        old(output).intervals@.len() <= 4032,
    ensures
        final(output).valid(),
        final(output).lines == old(output).lines,
        final(output).boundaries == old(output).boundaries,
        final(output).intervals@.take(old(output).intervals@.len() as int) == old(
            output,
        ).intervals@,
        match result {
            Ok(range) => range.start == old(output).intervals@.len() && range.end
                == final(output).intervals@.len() && range.end <= range.start + 64
                && final(output).range_valid(range) && (forall|p: int|
                0 <= p < 64 ==> #[trigger] axis_owner::line_value(
                    final(output).intervals@.subrange(range.start as int, range.end as int),
                    p,
                ) == row@[p]),
            Err(_) => false,
        },
{
    let mut boundaries = row_boundaries(row);
    let start = output.intervals.len();
    let mut left = 0u8;
    proof {
        assert(output.intervals@.skip(start as int) =~= Seq::<Interval>::empty());
        proof::empty_row(row@);
        assert(proof::remaining(row@, left, boundaries));
    }
    loop
        invariant_except_break
            proof::remaining(row@, left, boundaries),
            proof::row_prefix(row@, output.intervals@.skip(start as int), left),
        invariant
            output.valid(),
            old(output).valid(),
            start == old(output).intervals@.len(),
            start <= 4032,
            output.lines == old(output).lines,
            output.boundaries == old(output).boundaries,
            start <= output.intervals@.len(),
            output.intervals@.take(start as int) == old(output).intervals@,
        ensures
            proof::row_prefix(row@, output.intervals@.skip(start as int), 64),
        decreases 64 - left,
    {
        let ghost previous_runs = output.intervals@.skip(start as int);
        let right = if boundaries == 0 {
            first_boundary(0)
        } else {
            first_boundary(boundaries)
        };
        proof {
            proof::next_segment(row@, left, boundaries, right);
        }
        let value = copy(row, usize::from(left));
        if value != 0 {
            reserve_exact(&output.intervals, 1)?;
            proof {
                axis_owner::append_preserves_owner(
                    output,
                    Interval { start: left, end: right, value },
                );
            }
            output.intervals.push(Interval { start: left, end: right, value });
        }
        proof {
            assert(output.intervals@.skip(start as int) =~= if value == 0 {
                previous_runs
            } else {
                previous_runs.push(Interval { start: left, end: right, value })
            });
            proof::extend_row(
                row@,
                previous_runs,
                left,
                right,
                output.intervals@.skip(start as int),
            );
            assert(output.intervals@.take(start as int) =~= old(output).intervals@);
            axis_owner::keep_published(output, old(output));
        }
        if boundaries == 0 {
            break;
        }
        let ghost before_boundaries = boundaries;
        boundaries &= boundaries - 1;
        proof {
            proof::advance_boundary(row@, left, before_boundaries, right, boundaries);
        }
        left = right;
    }
    Ok(LineRange { start, end: output.intervals.len() })
}

/// 关闭一段非零纵向 run；既有段均在起点之前结束，因此起点槽必为空。
#[inline]
fn close_column_run(bucket: &mut IntervalBucket, start: u8, end: u8, value: u16) -> (result: Result<
    (),
    SparseQuadError,
>)
    requires
        proof::closed_before(old(bucket), start),
        start < end <= 64,
        value != 0,
    ensures
        result.is_ok(),
        proof::closed_before(final(bucket), end),
        final(bucket).starts == old(bucket).starts | (1u64 << start as u64),
        final(bucket).items@ == old(bucket).items@.update(
            start as int,
            Interval { start, end, value },
        ),
        forall|p: int|
            0 <= p < 64 ==> #[trigger] axis_owner::bucket_value(final(bucket), p) == if start <= p
                < end {
                value
            } else {
                axis_owner::bucket_value(old(bucket), p)
            },
{
    proof {
        proof::free_column_start(bucket, start);
    }
    let result = bucket.try_push(Interval { start, end, value });
    proof {
        proof::closed_column_insert(bucket, old(bucket), start, end, value);
        proof::column_insert_values(bucket, old(bucket), start, end, value);
    }
    result
}

/// 按最低变化位关闭上一行的纵段；其它列的 bucket 与起点保持原值。
#[inline]
fn step_column_changes(
    buckets: &mut [IntervalBucket; EDGE],
    starts: &mut [u8; EDGE],
    previous: &[u16; EDGE],
    Ghost(current): Ghost<Seq<u16>>,
    changes: &mut u64,
    y: u8,
) -> (result: Result<(), SparseQuadError>)
    requires
        current.len() == EDGE,
        *old(changes) != 0,
        proof::pending_columns(old(buckets)@, old(starts)@, y, *old(changes)),
    ensures
        result.is_ok(),
        *final(changes) < *old(changes),
        proof::pending_columns(final(buckets)@, final(starts)@, y, *final(changes)),
        proof::column_step_context(
            old(buckets)@,
            old(starts)@,
            proof::frontier_values(current, previous@, *old(changes)),
            *old(changes),
            final(buckets)@,
            final(starts)@,
            proof::frontier_values(current, previous@, *final(changes)),
            *final(changes),
            current,
            y,
        ),
{
    let x = usize::from(first_boundary(*changes));
    proof {
        proof::selected_column(buckets@, starts@, y, *changes, x);
    }
    let value = copy(previous, x);
    if value != 0 {
        close_column_run(get_mut(buckets, x), copy(starts, x), y, value)?;
    }
    *get_mut(starts, x) = y;
    proof {
        proof::restart_frontiers(
            &old(buckets)@[x as int],
            old(starts)@[x as int],
            previous@[x as int],
            &buckets@[x as int],
            y,
            current[x as int],
        );
    }
    *changes &= *changes - 1;
    proof {
        proof::frontier_values_step(current, previous@, *old(changes), *changes, x);
        proof::column_step_frontiers(
            old(buckets)@,
            old(starts)@,
            proof::frontier_values(current, previous@, *old(changes)),
            *old(changes),
            buckets@,
            starts@,
            proof::frontier_values(current, previous@, *changes),
            *changes,
            current,
            y,
        );
    }
    Ok(())
}

/// 发布下一行；变化行追加区间，否则复用上一行范围。
#[inline]
fn advance_dense_row(
    rows: &mut AxisIntervals,
    y: u8,
    previous: LineRange,
    current: &[u16; EDGE],
    changes: u64,
) -> (result: Result<LineRange, SparseQuadError>)
    requires
        old(rows).valid(),
        old(rows).lines@.len() == 64,
        0 < y < 64,
        old(rows).intervals@.len() <= y as int * 64,
        previous == old(rows).lines@[y as int - 1],
    ensures
        final(rows).valid(),
        final(rows).lines@.len() == 64,
        final(rows).intervals@.len() <= (y as int + 1) * 64,
        match result {
            Ok(range) => final(rows).lines@[y as int] == range,
            Err(_) => false,
        },
        proof::row_step_context(old(rows), final(rows), y, current@, changes != 0),
{
    let range = if changes != 0 {
        rows.boundaries |= 1u64 << y;
        append_row(current, rows)?
    } else {
        previous
    };
    rows.publish_line(usize::from(y), range);
    proof {
        assert(rows.intervals@.take(old(rows).intervals@.len() as int) =~= old(rows).intervals@);
        proof::row_step_frontiers(old(rows), rows, y, current@, changes != 0);
    }
    Ok(range)
}

/// 关闭指定列的最后纵段；其余列保持原值。
#[inline]
fn finish_column_at(
    buckets: &mut [IntervalBucket; EDGE],
    starts: &[u8; EDGE],
    values: &[u16; EDGE],
    x: usize,
) -> (result: Result<(), SparseQuadError>)
    requires
        x < 64,
        proof::closed_before(&old(buckets)@[x as int], starts@[x as int]),
        starts@[x as int] < 64,
    ensures
        result.is_ok(),
        proof::finish_context(old(buckets)@, final(buckets)@, starts@, values@, x),
{
    let value = copy(values, x);
    if value != 0 {
        close_column_run(get_mut(buckets, x), copy(starts, x), EDGE_U8, value)?;
    }
    proof {
        proof::finish_frontiers(old(buckets)@, buckets@, starts@, values@, x);
    }
    Ok(())
}

/// 一遍行扫描同时发布两轴区间；仅缓存列起点，标签直接借用相邻输入行。
fn scan_dense_labels(
    labels: &DenseLabels64,
    rows: &mut AxisIntervals,
    column_buckets: &mut [IntervalBucket; EDGE],
) -> (result: Result<(), SparseQuadError>)
    requires
        old(rows).valid(),
    ensures
        result.is_ok(),
        proof::rows_prefix(labels@, final(rows), 64),
        forall|x: int|
            0 <= x < 64 ==> #[trigger] proof::complete_column(
                labels@,
                x,
                &final(column_buckets)@[x],
            ),
{
    rows.clear_for_build()?;
    prepare_interval_buckets(column_buckets);
    let first = get(&labels.rows, 0);
    let mut column_starts = [0u8;EDGE];
    let mut range = append_row(first, rows)?;
    rows.publish_line(0, range);
    rows.boundaries = 1;
    proof {
        proof::matched_label_row(labels, 0, first@);
        proof::initial_rows(labels@, rows, first@, range);
        proof::initial_frontiers(labels@, column_buckets@, column_starts@, first@);
    }
    let mut y = 1u8;
    while y < EDGE_U8
        invariant
            1 <= y <= 64,
            proof::rows_prefix(labels@, rows, y),
            proof::columns_frontier(
                labels@,
                y,
                column_buckets@,
                column_starts@,
                labels.rows@[y as int - 1]@,
            ),
            range == rows.lines@[y as int - 1],
        decreases 64 - y,
    {
        let current = get(&labels.rows, usize::from(y));
        let previous = get(&labels.rows, usize::from(y - 1));
        let mut changes = row_changes(current, previous);
        proof {
            proof::matched_label_row(labels, y, current@);
            proof::matched_label_row(labels, (y - 1) as u8, previous@);
            proof::begin_changed_row(
                labels@,
                y,
                column_buckets@,
                column_starts@,
                previous@,
                current@,
                previous@,
                changes,
            );
            proof::initial_values(current@, previous@, changes);
        }
        range = advance_dense_row(rows, y, range, current, changes)?;
        while changes != 0
            invariant
                proof::mixed_frontiers(
                    labels@,
                    y,
                    column_buckets@,
                    column_starts@,
                    proof::frontier_values(current@, previous@, changes),
                    changes,
                ),
                proof::row_matches(labels@, y, current@),
            decreases changes,
        {
            proof {
                proof::pending_from_mixed(
                    labels@,
                    y,
                    column_buckets@,
                    column_starts@,
                    proof::frontier_values(current@, previous@, changes),
                    changes,
                );
            }
            step_column_changes(
                column_buckets,
                &mut column_starts,
                previous,
                Ghost(current@),
                &mut changes,
                y,
            )?;
        }
        proof {
            proof::finished_values(current@, previous@);
            proof::changed_row_finished(labels@, y, column_buckets@, column_starts@, current@);
        }
        y += 1;
    }
    let last = get(&labels.rows, EDGE - 1);
    proof {
        proof::finishing_started(labels@, column_buckets@, column_starts@, last@);
    }
    let mut x = 0usize;
    while x < EDGE
        invariant
            x <= 64,
            proof::finishing_columns(labels@, column_buckets@, column_starts@, last@, x),
        decreases 64 - x,
    {
        proof {
            assert(proof::column_frontier(
                labels@,
                x as int,
                64,
                &column_buckets@[x as int],
                column_starts@[x as int],
                last@[x as int],
            ));
        }
        finish_column_at(column_buckets, &column_starts, last, x)?;
        x += 1;
    }
    Ok(())
}

/// 由完整标签图构造两轴最大非零区间；未标变化线与前线完全相同。
pub(super) fn build_axes(
    labels: &DenseLabels64,
    rows: &mut AxisIntervals,
    columns: &mut AxisIntervals,
    column_buckets: &mut [IntervalBucket; EDGE],
) -> (result: Result<(), SparseQuadError>)
    requires
        old(rows).valid(),
        old(columns).valid(),
    ensures
        result.is_ok(),
        final(rows).represents(labels@, false),
        final(columns).represents(labels@, true),
        final(rows).boundaries_complete(),
        final(columns).boundaries_complete(),
{
    scan_dense_labels(labels, rows, column_buckets)?;
    proof {
        proof::completed_buckets(labels@, column_buckets@);
    }
    build_complete_axis_intervals_from_buckets(column_buckets, columns)?;
    proof {
        proof::dense_axes_finished(labels@, rows, columns, column_buckets@);
    }
    Ok(())
}

} // verus!
#[cfg(verus_only)]
mod proof {
    //! 行比较、最大非零区间及两轴逐像素对应。

    use super::*;

    verus! {

impl View for DenseLabels64 {
    type V = Seq<u16>;

    /// 直接借用现有嵌套数组的行主序数学视图，不创建另一份像素存储。
    open(super) spec fn view(&self) -> Seq<u16> {
        Seq::new(4096, |p: int| self.rows@[p / 64]@[p % 64])
    }
}

pub(super) proof fn label_layout(labels: &DenseLabels64)
    ensures
        labels@.len() == 4096,
        forall|p: int| 0 <= p < 4096 ==> #[trigger] labels@[p] == labels.rows@[p / 64]@[p % 64],
        forall|y: int, x: int|
            0 <= y < 64 && 0 <= x < 64 ==> #[trigger] labels.rows@[y]@[x] == labels@[y * 64 + x],
{
    assert forall|y: int, x: int| 0 <= y < 64 && 0 <= x < 64 implies #[trigger] labels.rows@[y]@[x]
        == labels@[y * 64 + x] by {
        assert((y * 64 + x) / 64 == y && (y * 64 + x) % 64 == x) by (nonlinear_arith)
            requires
                0 <= y < 64,
                0 <= x < 64,
        ;
    }
}

pub(super) proof fn empty_labels(labels: &DenseLabels64)
    requires
        forall|p: int| 0 <= p < 4096 ==> #[trigger] labels.rows@[p / 64]@[p % 64] == 0,
    ensures
        labels@ == Seq::new(4096, |_: int| 0u16),
{
    assert(labels@ =~= Seq::new(4096, |_: int| 0u16));
}

pub(super) proof fn label_row(labels: &DenseLabels64, line: int)
    requires
        0 <= line < 64,
    ensures
        labels@.len() == 4096,
        labels@.subrange(line * 64, (line + 1) * 64) == labels.rows@[line]@,
{
    assert forall|p: int| 0 <= p < 64 implies labels@[line * 64 + p] == labels.rows@[line]@[p] by {
        assert((line * 64 + p) / 64 == line && (line * 64 + p) % 64 == p) by (nonlinear_arith)
            requires
                0 <= line < 64,
                0 <= p < 64,
        ;
    }
    assert(labels@.subrange(line * 64, (line + 1) * 64) =~= labels.rows@[line]@);
}

pub(super) open spec fn block_bits(a: Seq<u16>, b: Seq<u16>, mask: u64) -> bool {
    a.len() == 32 && b.len() == 32 && mask >> 32u64 == 0 && forall|bit: u64|
        bit < 64 ==> #[trigger] ((mask >> bit) & 1) == if bit < 32 && a[bit as int]
            != b[bit as int] {
            1u64
        } else {
            0u64
        }
}

pub(super) open spec fn between_rows(a: Seq<u16>, b: Seq<u16>, mask: u64) -> bool {
    a.len() == 64 && b.len() == 64 && forall|bit: u64|
        bit < 64 ==> #[trigger] ((mask >> bit) & 1) == if a[bit as int] != b[bit as int] {
            1u64
        } else {
            0u64
        }
}

pub(super) open spec fn within_row(row: Seq<u16>, mask: u64) -> bool {
    row.len() == 64 && forall|bit: u64|
        bit < 64 ==> #[trigger] ((mask >> bit) & 1) == if 0 < bit && row[bit as int]
            != row[bit as int - 1] {
            1u64
        } else {
            0u64
        }
}

pub(super) proof fn join_rows(a: Seq<u16>, b: Seq<u16>, low: u64, high: u64, mask: u64)
    requires
        a.len() == 64,
        b.len() == 64,
        block_bits(a.subrange(0, 32), b.subrange(0, 32), low),
        block_bits(a.subrange(32, 64), b.subrange(32, 64), high),
        mask == low | (high << 32),
    ensures
        between_rows(a, b, mask),
{
    assert forall|bit: u64| bit < 64 implies #[trigger] ((mask >> bit) & 1) == if a[bit as int]
        != b[bit as int] {
        1u64
    } else {
        0u64
    } by {
        if bit < 32 {
            assert(((low >> bit) & 1) == if a[bit as int] != b[bit as int] {
                1u64
            } else {
                0u64
            });
            assert(((mask >> bit) & 1) == ((low >> bit) & 1)) by (bit_vector)
                requires
                    mask == low | (high << 32),
                    bit < 32,
            ;
        } else {
            let lane = (bit - 32) as u64;
            assert(lane < 32);
            assert(((high >> lane) & 1) == if a[bit as int] != b[bit as int] {
                1u64
            } else {
                0u64
            });
            assert(((mask >> bit) & 1) == ((high >> ((bit - 32) as u64)) & 1)) by (bit_vector)
                requires
                    mask == low | (high << 32),
                    low >> 32u64 == 0,
                    32 <= bit < 64,
            ;
        }
    }
}

pub(super) proof fn join_boundaries(row: Seq<u16>, low: u64, high: u64, mask: u64)
    requires
        row.len() == 64,
        block_bits(row.subrange(1, 33), row.subrange(0, 32), low),
        block_bits(row.subrange(32, 64), row.subrange(31, 63), high),
        mask == (low << 1) | (high << 32),
    ensures
        within_row(row, mask),
{
    assert forall|bit: u64| bit < 64 implies #[trigger] ((mask >> bit) & 1) == if 0 < bit
        && row[bit as int] != row[bit as int - 1] {
        1u64
    } else {
        0u64
    } by {
        if bit == 0 {
            assert(((mask >> bit) & 1) == 0) by (bit_vector)
                requires
                    bit == 0,
                    mask == (low << 1) | (high << 32),
            ;
        } else if bit < 32 {
            let lane = (bit - 1) as u64;
            assert(lane < 32);
            assert(((low >> lane) & 1) == if row[bit as int] != row[bit as int - 1] {
                1u64
            } else {
                0u64
            });
            assert(((mask >> bit) & 1) == ((low >> ((bit - 1) as u64)) & 1)) by (bit_vector)
                requires
                    mask == (low << 1) | (high << 32),
                    0 < bit < 32,
            ;
        } else if bit == 32 {
            assert(((low >> 31u64) & 1) == if row[32] != row[31] {
                1u64
            } else {
                0u64
            });
            assert(((high >> 0u64) & 1) == if row[32] != row[31] {
                1u64
            } else {
                0u64
            });
            assert((high >> 0u64) & 1 == high & 1) by (bit_vector);
            assert(((mask >> 32u64) & 1) == (((low >> 31u64) & 1) | (high & 1))) by (bit_vector)
                requires
                    mask == (low << 1) | (high << 32),
            ;
            assert((((low >> 31u64) & 1) | (high & 1)) == (high & 1)) by (bit_vector)
                requires
                    ((low >> 31u64) & 1) == (high & 1),
            ;
        } else {
            let lane = (bit - 32) as u64;
            assert(lane < 32);
            assert(((high >> lane) & 1) == if row[bit as int] != row[bit as int - 1] {
                1u64
            } else {
                0u64
            });
            assert(((mask >> bit) & 1) == ((high >> ((bit - 32) as u64)) & 1)) by (bit_vector)
                requires
                    mask == (low << 1) | (high << 32),
                    low >> 32u64 == 0,
                    32 < bit < 64,
            ;
        }
    }
}

pub(super) open spec fn first_bit(mask: u64, position: u8) -> bool {
    position <= 64 && (mask == 0 <==> position == 64) && (position < 64 ==> (mask >> position) & 1
        == 1) && (forall|bit: u64| bit < position ==> #[trigger] ((mask >> bit) & 1) == 0) && mask
        << ((64 - position as u64) as u64) == 0
}

pub(super) open spec fn remaining(row: Seq<u16>, left: u8, mask: u64) -> bool {
    row.len() == 64 && left < 64 && (left == 0 || row[left as int - 1] != row[left as int])
        && forall|bit: u64|
        bit < 64 ==> #[trigger] ((mask >> bit) & 1) == if left < bit && row[bit as int]
            != row[bit as int - 1] {
            1u64
        } else {
            0u64
        }
}

proof fn constant_span(row: Seq<u16>, left: int, end: int)
    requires
        row.len() == 64,
        0 <= left < end <= 64,
        forall|p: int| left < p < end ==> #[trigger] row[p] == row[p - 1],
    ensures
        forall|p: int| left <= p < end ==> #[trigger] row[p] == row[left],
    decreases end - left,
{
    if left + 1 < end {
        constant_span(row, left, end - 1);
        assert(row[end - 1] == row[end - 2]);
    }
}

pub(super) proof fn next_segment(row: Seq<u16>, left: u8, mask: u64, right: u8)
    requires
        remaining(row, left, mask),
        first_bit(mask, right),
    ensures
        left < right <= 64,
        forall|p: int| left <= p < right ==> #[trigger] row[p] == row[left as int],
        right == 64 || row[right as int - 1] != row[right as int],
{
    if mask != 0 && right <= left {
        assert((mask >> right) & 1 == 0);
    }
    assert forall|p: int| left < p < right implies #[trigger] row[p] == row[p - 1] by {
        let bit = p as u64;
        assert((mask >> bit) & 1 == 0);
    }
    constant_span(row, left as int, right as int);
    if right < 64 {
        assert((mask >> (right as u64)) & 1 == 1);
    }
}

pub(super) proof fn advance_boundary(row: Seq<u16>, left: u8, before: u64, right: u8, after: u64)
    requires
        remaining(row, left, before),
        first_bit(before, right),
        before != 0,
        after == before & ((before - 1) as u64),
    ensures
        remaining(row, right, after),
{
    next_segment(row, left, before, right);
    assert forall|bit: u64| bit < 64 implies #[trigger] ((after >> bit) & 1) == if right < bit
        && row[bit as int] != row[bit as int - 1] {
        1u64
    } else {
        0u64
    } by {
        if bit < right {
            assert((before >> bit) & 1 == 0);
            assert((after >> bit) & 1 == 0) by (bit_vector)
                requires
                    after == before & ((before - 1) as u64),
                    (before >> bit) & 1 == 0,
            ;
        } else if bit == right {
            assert((after >> bit) & 1 == 0) by (bit_vector)
                requires
                    right < 64,
                    bit == right,
                    before << ((64 - right as u64) as u64) == 0,
                    after == before & ((before - 1) as u64),
            ;
        } else {
            assert((after >> bit) & 1 == (before >> bit) & 1) by (bit_vector)
                requires
                    right < bit < 64,
                    (before >> right) & 1 == 1,
                    after == before & ((before - 1) as u64),
            ;
            assert(((before >> bit) & 1) == if row[bit as int] != row[bit as int - 1] {
                1u64
            } else {
                0u64
            });
        }
    }
}

pub(super) open spec fn row_prefix(row: Seq<u16>, items: Seq<Interval>, end: u8) -> bool {
    row.len() == 64 && end <= 64 && items.len() <= end && axis_owner::line_valid(items) && (forall|
        i: int,
    |
        0 <= i < items.len() ==> #[trigger] items[i].end <= end) && (forall|p: int|
        0 <= p < end ==> #[trigger] axis_owner::line_value(items, p) == row[p]) && (end == 0 || end
        == 64 || row[end as int - 1] != row[end as int])
}

pub(super) proof fn empty_row(row: Seq<u16>)
    requires
        row.len() == 64,
    ensures
        row_prefix(row, Seq::empty(), 0),
{
    axis_owner::empty_line();
}

proof fn pushed_value(items: Seq<Interval>, item: Interval, position: int)
    requires
        axis_owner::line_valid(items),
        axis_owner::line_valid(items.push(item)),
    ensures
        axis_owner::line_value(items.push(item), position) == if item.start <= position < item.end {
            item.value
        } else {
            axis_owner::line_value(items, position)
        },
{
    let after = items.push(item);
    if item.start <= position < item.end {
        axis_owner::value_at(after, position, items.len() as int);
    } else if exists|i: int|
        0 <= i < items.len() && #[trigger] items[i].start <= position < items[i].end {
        let i = choose|i: int|
            0 <= i < items.len() && #[trigger] items[i].start <= position < items[i].end;
        axis_owner::value_at(items, position, i);
        axis_owner::value_at(after, position, i);
    } else {
        assert forall|i: int| 0 <= i < after.len() implies !(#[trigger] after[i].start <= position
            < after[i].end) by {
            if i < items.len() {
                assert(!(items[i].start <= position < items[i].end));
            } else {
                assert(i == items.len());
            }
        }
    }
}

pub(super) proof fn extend_row(
    row: Seq<u16>,
    items: Seq<Interval>,
    left: u8,
    right: u8,
    after: Seq<Interval>,
)
    requires
        row_prefix(row, items, left),
        left < right <= 64,
        forall|p: int| left <= p < right ==> #[trigger] row[p] == row[left as int],
        right == 64 || row[right as int - 1] != row[right as int],
        after == if row[left as int] == 0 {
            items
        } else {
            items.push(Interval { start: left, end: right, value: row[left as int] })
        },
    ensures
        row_prefix(row, after, right),
{
    if row[left as int] != 0 {
        let item = Interval { start: left, end: right, value: row[left as int] };
        assert forall|i: int| 0 <= i < after.len() implies #[trigger] axis_owner::interval_valid(
            after[i],
        ) by {
            if i < items.len() {
                assert(after[i] == items[i]);
            } else {
                assert(after[i] == item);
            }
        }
        assert forall|i: int, j: int| 0 <= i < j < after.len() implies #[trigger] after[i].end
            <= #[trigger] after[j].start && (after[i].end == after[j].start ==> after[i].value
            != after[j].value) by {
            if j < items.len() {
                assert(after[i] == items[i] && after[j] == items[j]);
            } else {
                assert(j == items.len() && i < items.len());
                assert(after[j] == item && after[i] == items[i]);
                assert(axis_owner::interval_valid(items[i]));
                assert(items[i].end <= left);
                if items[i].end == left {
                    assert(left > 0 && items[i].start <= left as int - 1 < items[i].end);
                    axis_owner::value_at(items, left as int - 1, i);
                    assert(items[i].value == row[left as int - 1]);
                }
            }
        }
        assert(axis_owner::line_valid(after));
        assert forall|p: int| 0 <= p < right implies #[trigger] axis_owner::line_value(after, p)
            == row[p] by {
            pushed_value(items, item, p);
        }
    } else {
        assert forall|p: int| 0 <= p < right implies #[trigger] axis_owner::line_value(after, p)
            == row[p] by {
            if left <= p {
                assert forall|i: int| 0 <= i < items.len() implies !(#[trigger] items[i].start <= p
                    < items[i].end) by {
                    assert(items[i].end <= left);
                }
            }
        }
    }
    assert forall|i: int| 0 <= i < after.len() implies #[trigger] after[i].end <= right by {
        if i < items.len() {
            assert(after[i] == items[i]);
        }
    }
}

pub(super) open spec fn closed_before(bucket: &IntervalBucket, end: u8) -> bool {
    end <= 64 && bucket.disjoint() && forall|p: u64|
        p < 64 && #[trigger] axis_owner::bit(bucket.starts, p) ==> bucket.items@[p as int].end
            <= end
}

pub(super) proof fn free_column_start(bucket: &IntervalBucket, start: u8)
    requires
        closed_before(bucket, start),
        start < 64,
    ensures
        bucket.starts & (1u64 << start as u64) == 0,
{
    let mask = bucket.starts;
    if bucket.starts & (1u64 << start as u64) != 0 {
        assert(axis_owner::bit(mask, start as u64)) by (bit_vector)
            requires
                start < 64,
                mask & (1u64 << start as u64) != 0,
        ;
        assert(axis_owner::interval_valid(bucket.items@[start as int]));
        assert(bucket.items@[start as int].start == start);
        assert(bucket.items@[start as int].end <= start);
    }
}

pub(super) proof fn closed_column_insert(
    bucket: &IntervalBucket,
    before: &IntervalBucket,
    start: u8,
    end: u8,
    value: u16,
)
    requires
        closed_before(before, start),
        start < end <= 64,
        value != 0,
        bucket.valid(),
        bucket.starts == before.starts | (1u64 << start as u64),
        bucket.items@ == before.items@.update(start as int, Interval { start, end, value }),
    ensures
        closed_before(bucket, end),
{
    let mask = bucket.starts;
    let previous = before.starts;
    assert forall|p: u64|
        p < 64 && #[trigger] axis_owner::bit(bucket.starts, p) implies bucket.items@[p as int].end
        <= end by {
        assert(axis_owner::bit(mask, p) <==> axis_owner::bit(previous, p) || p == start)
            by (bit_vector)
            requires
                p < 64,
                start < 64,
                mask == previous | (1u64 << start as u64),
        ;
        if p != start {
            assert(axis_owner::bit(before.starts, p));
            assert(bucket.items@[p as int] == before.items@[p as int]);
        }
    }
    assert forall|p: u64, q: u64|
        p < q < 64 && #[trigger] axis_owner::bit(bucket.starts, p) && #[trigger] axis_owner::bit(
            bucket.starts,
            q,
        ) implies bucket.items@[p as int].end <= q by {
        assert(axis_owner::bit(mask, p) <==> axis_owner::bit(previous, p) || p == start)
            by (bit_vector)
            requires
                p < 64,
                start < 64,
                mask == previous | (1u64 << start as u64),
        ;
        assert(axis_owner::bit(mask, q) <==> axis_owner::bit(previous, q) || q == start)
            by (bit_vector)
            requires
                q < 64,
                start < 64,
                mask == previous | (1u64 << start as u64),
        ;
        if p == start {
            assert(axis_owner::bit(before.starts, q));
            assert(axis_owner::interval_valid(before.items@[q as int]));
            assert(before.items@[q as int].start == q);
            assert(before.items@[q as int].end <= start);
        } else if q == start {
            assert(axis_owner::bit(before.starts, p));
            assert(bucket.items@[p as int] == before.items@[p as int]);
        } else {
            assert(axis_owner::bit(before.starts, p) && axis_owner::bit(before.starts, q));
            assert(bucket.items@[p as int] == before.items@[p as int]);
        }
    }
}

proof fn masked_frame(before: &IntervalBucket, after: &IntervalBucket, mask: u64, position: int)
    requires
        before.disjoint(),
        after.disjoint(),
        mask & !before.starts == 0,
        mask & !after.starts == 0,
        forall|p: u64|
            p < 64 && #[trigger] axis_owner::bit(mask, p) ==> before.items@[p as int]
                == after.items@[p as int],
    ensures
        axis_owner::masked_value(before.items@, mask, position) == axis_owner::masked_value(
            after.items@,
            mask,
            position,
        ),
{
    if exists|p: u64|
        p < 64 && #[trigger] axis_owner::bit(mask, p) && before.items@[p as int].start <= position
            < before.items@[p as int].end {
        let p = choose|p: u64|
            p < 64 && #[trigger] axis_owner::bit(mask, p) && before.items@[p as int].start
                <= position < before.items@[p as int].end;
        assert(before.items@[p as int] == after.items@[p as int]);
        axis_owner::masked_at(before, mask, p, position);
        axis_owner::masked_at(after, mask, p, position);
    } else {
        assert forall|p: u64| p < 64 && #[trigger] axis_owner::bit(mask, p) implies !(
        after.items@[p as int].start <= position < after.items@[p as int].end) by {
            assert(before.items@[p as int] == after.items@[p as int]);
        }
    }
}

pub(super) proof fn column_insert_values(
    bucket: &IntervalBucket,
    before: &IntervalBucket,
    start: u8,
    end: u8,
    value: u16,
)
    requires
        closed_before(before, start),
        start < end <= 64,
        value != 0,
        bucket.disjoint(),
        bucket.starts == before.starts | (1u64 << start as u64),
        bucket.items@ == before.items@.update(start as int, Interval { start, end, value }),
    ensures
        forall|p: int|
            0 <= p < 64 ==> #[trigger] axis_owner::bucket_value(bucket, p) == if start <= p < end {
                value
            } else {
                axis_owner::bucket_value(before, p)
            },
{
    let previous = before.starts;
    let next = bucket.starts;
    assert(previous & !previous == 0) by (bit_vector);
    assert(previous & !next == 0) by (bit_vector)
        requires
            next == previous | (1u64 << start as u64),
    ;
    assert(axis_owner::bit(next, start as u64)) by (bit_vector)
        requires
            start < 64,
            next == previous | (1u64 << start as u64),
    ;
    assert forall|p: u64|
        p < 64 && #[trigger] axis_owner::bit(previous, p) implies before.items@[p as int]
        == bucket.items@[p as int] by {
        if p == start {
            assert(axis_owner::interval_valid(before.items@[p as int]));
            assert(before.items@[p as int].start == start);
            assert(before.items@[p as int].end <= start);
        }
    }
    assert forall|p: int| 0 <= p < 64 implies #[trigger] axis_owner::bucket_value(bucket, p)
        == if start <= p < end {
        value
    } else {
        axis_owner::bucket_value(before, p)
    } by {
        masked_frame(before, bucket, previous, p);
        axis_owner::masked_insert(bucket, previous, start as u64, p);
    }
}

/// 已关闭 bucket 覆盖 start 之前的列；start..end 是尚未提交的同值纵段。
pub(super) open spec fn column_frontier(
    labels: Seq<u16>,
    x: int,
    end: u8,
    bucket: &IntervalBucket,
    start: u8,
    value: u16,
) -> bool {
    labels.len() == 4096 && 0 <= x < 64 && 0 < end <= 64 && start < end && closed_before(
        bucket,
        start,
    ) && (forall|y: int|
        0 <= y < start ==> #[trigger] axis_owner::bucket_value(bucket, y) == labels[y * 64 + x])
        && (forall|y: int| start <= y < end ==> #[trigger] labels[y * 64 + x] == value)
}

proof fn closed_background(bucket: &IntervalBucket, end: u8, position: int)
    requires
        closed_before(bucket, end),
        end <= position,
    ensures
        axis_owner::bucket_value(bucket, position) == 0,
{
    assert forall|p: u64| p < 64 && #[trigger] axis_owner::bit(bucket.starts, p) implies !(
    bucket.items@[p as int].start <= position < bucket.items@[p as int].end) by {
        assert(bucket.items@[p as int].end <= end);
    }
}

pub(super) proof fn initial_column(labels: Seq<u16>, x: int, bucket: &IntervalBucket, value: u16)
    requires
        labels.len() == 4096,
        0 <= x < 64,
        bucket.starts == 0,
        value == labels[x],
    ensures
        column_frontier(labels, x, 1, bucket, 0, value),
{
    axis_owner::bucket_empty(bucket);
    assert forall|p: u64| p < 64 implies !#[trigger] axis_owner::bit(bucket.starts, p) by {
        assert((0u64 >> p) & 1 == 0) by (bit_vector)
            requires
                p < 64,
        ;
    }
}

pub(super) proof fn continue_column(
    labels: Seq<u16>,
    x: int,
    end: u8,
    bucket: &IntervalBucket,
    start: u8,
    value: u16,
)
    requires
        column_frontier(labels, x, end, bucket, start, value),
        end < 64,
        labels[end as int * 64 + x] == value,
    ensures
        column_frontier(labels, x, (end + 1) as u8, bucket, start, value),
{
    assert forall|y: int| start <= y < end + 1 implies #[trigger] labels[y * 64 + x] == value by {
        if y < end {
            assert(labels[y * 64 + x] == value);
        }
    }
}

proof fn commit_column(
    labels: Seq<u16>,
    x: int,
    end: u8,
    before: &IntervalBucket,
    start: u8,
    value: u16,
    after: &IntervalBucket,
)
    requires
        column_frontier(labels, x, end, before, start, value),
        closed_before(after, end),
        forall|p: int|
            0 <= p < 64 ==> #[trigger] axis_owner::bucket_value(after, p) == if value != 0 && start
                <= p < end {
                value
            } else {
                axis_owner::bucket_value(before, p)
            },
    ensures
        forall|p: int|
            0 <= p < end ==> #[trigger] axis_owner::bucket_value(after, p) == labels[p * 64 + x],
{
    assert forall|p: int| 0 <= p < end implies #[trigger] axis_owner::bucket_value(after, p)
        == labels[p * 64 + x] by {
        if start <= p {
            if value == 0 {
                closed_background(before, start, p);
            }
        }
    }
}

pub(super) open spec fn restart_context(
    before: &IntervalBucket,
    start: u8,
    value: u16,
    after: &IntervalBucket,
    end: u8,
    next: u16,
) -> bool {
    forall|labels: Seq<u16>, x: int|
        column_frontier(labels, x, end, before, start, value) && labels[end as int * 64 + x] == next
            ==> #[trigger] column_frontier(labels, x, (end + 1) as u8, after, end, next)
}

pub(super) proof fn restart_frontiers(
    before: &IntervalBucket,
    start: u8,
    value: u16,
    after: &IntervalBucket,
    end: u8,
    next: u16,
)
    requires
        start < end < 64,
        closed_before(after, end),
        forall|p: int|
            0 <= p < 64 ==> #[trigger] axis_owner::bucket_value(after, p) == if value != 0 && start
                <= p < end {
                value
            } else {
                axis_owner::bucket_value(before, p)
            },
    ensures
        restart_context(before, start, value, after, end, next),
{
    assert forall|labels: Seq<u16>, x: int|
        column_frontier(labels, x, end, before, start, value) && labels[end as int * 64 + x]
            == next implies #[trigger] column_frontier(
        labels,
        x,
        (end + 1) as u8,
        after,
        end,
        next,
    ) by {
        commit_column(labels, x, end, before, start, value, after);
    }
}

pub(super) open spec fn columns_frontier(
    labels: Seq<u16>,
    end: u8,
    buckets: Seq<IntervalBucket>,
    starts: Seq<u8>,
    values: Seq<u16>,
) -> bool {
    buckets.len() == 64 && starts.len() == 64 && values.len() == 64 && forall|x: int|
        0 <= x < 64 ==> #[trigger] column_frontier(
            labels,
            x,
            end,
            &buckets[x],
            starts[x],
            values[x],
        )
}

pub(super) open spec fn column_height(y: u8, changes: u64, x: int) -> u8 {
    if axis_owner::bit(changes, x as u64) {
        y
    } else {
        (y + 1) as u8
    }
}

pub(super) open spec fn mixed_frontiers(
    labels: Seq<u16>,
    y: u8,
    buckets: Seq<IntervalBucket>,
    starts: Seq<u8>,
    values: Seq<u16>,
    changes: u64,
) -> bool {
    0 < y < 64 && buckets.len() == 64 && starts.len() == 64 && values.len() == 64 && forall|x: int|
        0 <= x < 64 ==> #[trigger] column_frontier(
            labels,
            x,
            column_height(y, changes, x),
            &buckets[x],
            starts[x],
            values[x],
        )
}

pub(super) open spec fn pending_columns(
    buckets: Seq<IntervalBucket>,
    starts: Seq<u8>,
    y: u8,
    changes: u64,
) -> bool {
    0 < y < 64 && buckets.len() == 64 && starts.len() == 64 && forall|x: u64|
        x < 64 && #[trigger] axis_owner::bit(changes, x) ==> closed_before(
            &buckets[x as int],
            starts[x as int],
        ) && starts[x as int] < y
}

pub(super) proof fn pending_from_mixed(
    labels: Seq<u16>,
    y: u8,
    buckets: Seq<IntervalBucket>,
    starts: Seq<u8>,
    values: Seq<u16>,
    changes: u64,
)
    requires
        mixed_frontiers(labels, y, buckets, starts, values, changes),
    ensures
        pending_columns(buckets, starts, y, changes),
{
    assert forall|x: u64| x < 64 && #[trigger] axis_owner::bit(changes, x) implies closed_before(
        &buckets[x as int],
        starts[x as int],
    ) && starts[x as int] < y by {
        assert(column_frontier(
            labels,
            x as int,
            column_height(y, changes, x as int),
            &buckets[x as int],
            starts[x as int],
            values[x as int],
        ));
        assert(column_frontier(
            labels,
            x as int,
            y,
            &buckets[x as int],
            starts[x as int],
            values[x as int],
        ));
    }
}

pub(super) proof fn selected_column(
    buckets: Seq<IntervalBucket>,
    starts: Seq<u8>,
    y: u8,
    changes: u64,
    x: usize,
)
    requires
        pending_columns(buckets, starts, y, changes),
        changes != 0,
        x == vstd::std_specs::bits::u64_trailing_zeros(changes),
    ensures
        x < 64,
        closed_before(&buckets[x as int], starts[x as int]),
        starts[x as int] < y,
{
    vstd::std_specs::bits::axiom_u64_trailing_zeros(changes);
    assert(axis_owner::bit(changes, x as u64));
}

pub(super) open spec fn row_matches(labels: Seq<u16>, y: u8, row: Seq<u16>) -> bool {
    labels.len() == 4096 && y < 64 && row.len() == 64 && forall|x: int|
        0 <= x < 64 ==> #[trigger] row[x] == labels[y as int * 64 + x]
}

pub(super) open spec fn column_step_frames(
    before: Seq<IntervalBucket>,
    starts: Seq<u8>,
    values: Seq<u16>,
    changes: u64,
    after: Seq<IntervalBucket>,
    next_starts: Seq<u8>,
    next_values: Seq<u16>,
    next_changes: u64,
    current: Seq<u16>,
    y: u8,
) -> bool {
    let slot = vstd::std_specs::bits::u64_trailing_zeros(changes) as int;
    before.len() == 64 && starts.len() == 64 && values.len() == 64 && current.len() == 64
        && after.len() == 64 && 0 < y < 64 && changes != 0 && 0 <= slot < 64 && next_starts
        == starts.update(slot, y) && next_values == values.update(slot, current[slot])
        && next_changes == changes & ((changes - 1) as u64) && restart_context(
        &before[slot],
        starts[slot],
        values[slot],
        &after[slot],
        y,
        current[slot],
    ) && (forall|x: int| 0 <= x < 64 && x != slot ==> #[trigger] after[x] == before[x])
}

pub(super) open spec fn column_step_context(
    before: Seq<IntervalBucket>,
    starts: Seq<u8>,
    values: Seq<u16>,
    changes: u64,
    after: Seq<IntervalBucket>,
    next_starts: Seq<u8>,
    next_values: Seq<u16>,
    next_changes: u64,
    current: Seq<u16>,
    y: u8,
) -> bool {
    forall|labels: Seq<u16>|
        mixed_frontiers(labels, y, before, starts, values, changes) && row_matches(
            labels,
            y,
            current,
        ) ==> #[trigger] mixed_frontiers(labels, y, after, next_starts, next_values, next_changes)
}

/// 待关闭列借用上一行，已处理列借用当前行；不需要执行期标签缓存。
pub(super) open spec fn frontier_values(current: Seq<u16>, previous: Seq<u16>, changes: u64) -> Seq<
    u16,
> {
    Seq::new(
        64,
        |x: int|
            if axis_owner::bit(changes, x as u64) {
                previous[x]
            } else {
                current[x]
            },
    )
}

pub(super) proof fn initial_values(current: Seq<u16>, previous: Seq<u16>, changes: u64)
    requires
        current.len() == 64,
        previous.len() == 64,
        between_rows(current, previous, changes),
    ensures
        frontier_values(current, previous, changes) == previous,
{
    assert forall|x: int| 0 <= x < 64 implies frontier_values(current, previous, changes)[x]
        == previous[x] by {
        if !axis_owner::bit(changes, x as u64) {
            assert(((changes >> x as u64) & 1) == if current[x] != previous[x] {
                1u64
            } else {
                0u64
            });
        }
    }
    assert(frontier_values(current, previous, changes) =~= previous);
}

pub(super) proof fn frontier_values_step(
    current: Seq<u16>,
    previous: Seq<u16>,
    changes: u64,
    next: u64,
    slot: usize,
)
    requires
        current.len() == 64,
        previous.len() == 64,
        changes != 0,
        slot == vstd::std_specs::bits::u64_trailing_zeros(changes),
        next == changes & ((changes - 1) as u64),
    ensures
        next < changes,
        slot < 64,
        frontier_values(current, previous, changes)[slot as int] == previous[slot as int],
        frontier_values(current, previous, next) == frontier_values(
            current,
            previous,
            changes,
        ).update(slot as int, current[slot as int]),
{
    vstd::std_specs::bits::axiom_u64_trailing_zeros(changes);
    axis_owner::cleared_lowest(changes, slot as u64, next);
    assert(axis_owner::bit(changes, slot as u64));
    assert forall|x: int| 0 <= x < 64 implies frontier_values(current, previous, next)[x]
        == frontier_values(current, previous, changes).update(
        slot as int,
        current[slot as int],
    )[x] by {
        if x == slot {
            assert(!axis_owner::bit(next, slot as u64));
        } else {
            assert(axis_owner::bit(changes, x as u64) == axis_owner::bit(next, x as u64));
        }
    }
    assert(frontier_values(current, previous, next) =~= frontier_values(
        current,
        previous,
        changes,
    ).update(slot as int, current[slot as int]));
}

pub(super) proof fn finished_values(current: Seq<u16>, previous: Seq<u16>)
    requires
        current.len() == 64,
    ensures
        frontier_values(current, previous, 0) == current,
{
    assert forall|x: int| 0 <= x < 64 implies !#[trigger] axis_owner::bit(0, x as u64) by {
        let bit = x as u64;
        assert(((0u64 >> bit) & 1) == 0) by (bit_vector);
    }
    assert(frontier_values(current, previous, 0) =~= current);
}

pub(super) proof fn column_step_frontiers(
    before: Seq<IntervalBucket>,
    starts: Seq<u8>,
    values: Seq<u16>,
    changes: u64,
    after: Seq<IntervalBucket>,
    next_starts: Seq<u8>,
    next_values: Seq<u16>,
    next_changes: u64,
    current: Seq<u16>,
    y: u8,
)
    requires
        pending_columns(before, starts, y, changes),
        column_step_frames(
            before,
            starts,
            values,
            changes,
            after,
            next_starts,
            next_values,
            next_changes,
            current,
            y,
        ),
        closed_before(&after[vstd::std_specs::bits::u64_trailing_zeros(changes) as int], y),
    ensures
        pending_columns(after, next_starts, y, next_changes),
        column_step_context(
            before,
            starts,
            values,
            changes,
            after,
            next_starts,
            next_values,
            next_changes,
            current,
            y,
        ),
{
    let slot = vstd::std_specs::bits::u64_trailing_zeros(changes) as u64;
    axis_owner::cleared_lowest(changes, slot, next_changes);
    assert forall|x: u64|
        x < 64 && #[trigger] axis_owner::bit(next_changes, x) implies closed_before(
        &after[x as int],
        next_starts[x as int],
    ) && next_starts[x as int] < y by {
        assert(x != slot && axis_owner::bit(changes, x));
        assert(after[x as int] == before[x as int]);
    }
    assert forall|labels: Seq<u16>|
        mixed_frontiers(labels, y, before, starts, values, changes) && row_matches(
            labels,
            y,
            current,
        ) implies #[trigger] mixed_frontiers(
        labels,
        y,
        after,
        next_starts,
        next_values,
        next_changes,
    ) by {
        assert forall|x: int| 0 <= x < 64 implies #[trigger] column_frontier(
            labels,
            x,
            column_height(y, next_changes, x),
            &after[x],
            next_starts[x],
            next_values[x],
        ) by {
            assert(column_frontier(
                labels,
                x,
                column_height(y, changes, x),
                &before[x],
                starts[x],
                values[x],
            ));
            if x == slot {
                assert(axis_owner::bit(changes, slot) && !axis_owner::bit(next_changes, slot));
                assert(column_frontier(labels, x, y, &before[x], starts[x], values[x]));
                assert(current[x] == labels[y as int * 64 + x]);
                assert(column_frontier(labels, x, (y + 1) as u8, &after[x], y, current[x]));
            } else {
                assert(after[x] == before[x]);
                assert(axis_owner::bit(next_changes, x as u64) == axis_owner::bit(
                    changes,
                    x as u64,
                ));
            }
        }
    }
}

pub(super) open spec fn rows_prefix(labels: Seq<u16>, rows: &AxisIntervals, end: u8) -> bool {
    labels.len() == 4096 && rows.valid() && rows.lines@.len() == 64 && 0 < end <= 64
        && rows.intervals@.len() <= end as int * 64 && (forall|line: int, p: int|
        0 <= line < end && 0 <= p < 64 ==> #[trigger] axis_owner::line_value(
            rows.line_spec(line),
            p,
        ) == labels[line * 64 + p]) && (forall|line: int|
        0 < line < end && !axis_owner::bit(rows.boundaries, line as u64)
            ==> #[trigger] rows.line_spec(line) == rows.line_spec(line - 1))
}

pub(super) open spec fn row_step_context(
    before: &AxisIntervals,
    after: &AxisIntervals,
    y: u8,
    current: Seq<u16>,
    changed: bool,
) -> bool {
    forall|labels: Seq<u16>|
        rows_prefix(labels, before, y) && row_matches(labels, y, current) && (!changed ==> forall|
            p: int,
        |
            0 <= p < 64 ==> #[trigger] labels[y as int * 64 + p] == labels[(y as int - 1) * 64 + p])
            ==> #[trigger] rows_prefix(labels, after, (y + 1) as u8)
}

pub(super) proof fn previous_lines(before: &AxisIntervals, after: &AxisIntervals, end: int)
    requires
        before.valid(),
        after.valid(),
        before.lines@.len() == 64,
        after.lines@.len() == 64,
        0 <= end <= 64,
        before.intervals@.len() <= after.intervals@.len(),
        after.intervals@.take(before.intervals@.len() as int) == before.intervals@,
        forall|line: int| 0 <= line < end ==> #[trigger] after.lines@[line] == before.lines@[line],
    ensures
        forall|line: int|
            0 <= line < end ==> #[trigger] after.line_spec(line) == before.line_spec(line),
{
    assert forall|line: int| 0 <= line < end implies #[trigger] after.line_spec(line)
        == before.line_spec(line) by {
        let range = before.lines@[line];
        assert(before.range_valid(range));
        assert(after.intervals@.subrange(range.start as int, range.end as int)
            =~= before.intervals@.subrange(range.start as int, range.end as int));
    }
}

pub(super) proof fn row_step_frontiers(
    before: &AxisIntervals,
    after: &AxisIntervals,
    y: u8,
    current: Seq<u16>,
    changed: bool,
)
    requires
        before.valid(),
        after.valid(),
        before.lines@.len() == 64,
        after.lines@.len() == 64,
        0 < y < 64,
        current.len() == 64,
        after.intervals@.len() <= (y as int + 1) * 64,
        before.intervals@.len() <= after.intervals@.len(),
        after.intervals@.take(before.intervals@.len() as int) == before.intervals@,
        forall|line: int| 0 <= line < y ==> #[trigger] after.lines@[line] == before.lines@[line],
        after.boundaries == if changed {
            before.boundaries | (1u64 << y)
        } else {
            before.boundaries
        },
        changed ==> forall|p: int|
            0 <= p < 64 ==> #[trigger] axis_owner::line_value(after.line_spec(y as int), p)
                == current[p],
        !changed ==> after.lines@[y as int] == before.lines@[y as int - 1],
    ensures
        row_step_context(before, after, y, current, changed),
{
    previous_lines(before, after, y as int);
    let old_mask = before.boundaries;
    let new_mask = after.boundaries;
    assert forall|labels: Seq<u16>|
        rows_prefix(labels, before, y) && row_matches(labels, y, current) && (!changed ==> forall|
            p: int,
        |
            0 <= p < 64 ==> #[trigger] labels[y as int * 64 + p] == labels[(y as int - 1) * 64
                + p]) implies #[trigger] rows_prefix(labels, after, (y + 1) as u8) by {
        assert forall|line: int, p: int|
            0 <= line < y + 1 && 0 <= p < 64 implies #[trigger] axis_owner::line_value(
            after.line_spec(line),
            p,
        ) == labels[line * 64 + p] by {
            if line < y {
                assert(after.line_spec(line) == before.line_spec(line));
            } else if !changed {
                assert(after.line_spec(line) == before.line_spec(line - 1));
            }
        }
        assert forall|line: int|
            0 < line < y + 1 && !#[trigger] axis_owner::bit(
                after.boundaries,
                line as u64,
            ) implies after.line_spec(line) == after.line_spec(line - 1) by {
            if line < y {
                let bit = line as u64;
                assert(axis_owner::bit(old_mask, bit) == axis_owner::bit(new_mask, bit))
                    by (bit_vector)
                    requires
                        0 < bit < y,
                        y < 64,
                        new_mask == if changed {
                            old_mask | (1u64 << y)
                        } else {
                            old_mask
                        },
                ;
                assert(before.line_spec(line) == before.line_spec(line - 1));
            } else {
                if changed {
                    assert(axis_owner::bit(new_mask, y as u64)) by (bit_vector)
                        requires
                            y < 64,
                            new_mask == old_mask | (1u64 << y),
                    ;
                }
                assert(after.line_spec(line) == before.line_spec(line - 1));
            }
        }
    }
}

pub(super) proof fn matched_label_row(labels: &DenseLabels64, y: u8, row: Seq<u16>)
    requires
        y < 64,
        row == labels.rows@[y as int]@,
    ensures
        row_matches(labels@, y, row),
{
    label_layout(labels);
}

pub(super) proof fn initial_frontiers(
    labels: Seq<u16>,
    buckets: Seq<IntervalBucket>,
    starts: Seq<u8>,
    values: Seq<u16>,
)
    requires
        row_matches(labels, 0, values),
        buckets.len() == 64,
        starts.len() == 64,
        forall|x: int| 0 <= x < 64 ==> #[trigger] buckets[x].valid() && buckets[x].starts == 0,
        forall|x: int| 0 <= x < 64 ==> #[trigger] starts[x] == 0,
    ensures
        columns_frontier(labels, 1, buckets, starts, values),
{
    assert forall|x: int| 0 <= x < 64 implies #[trigger] column_frontier(
        labels,
        x,
        1,
        &buckets[x],
        starts[x],
        values[x],
    ) by {
        assert(buckets[x].valid());
        initial_column(labels, x, &buckets[x], values[x]);
    }
}

pub(super) proof fn initial_rows(
    labels: Seq<u16>,
    rows: &AxisIntervals,
    row: Seq<u16>,
    range: LineRange,
)
    requires
        row_matches(labels, 0, row),
        rows.valid(),
        rows.lines@.len() == 64,
        rows.intervals@.len() <= 64,
        rows.lines@[0] == range,
        forall|p: int|
            0 <= p < 64 ==> #[trigger] axis_owner::line_value(
                rows.intervals@.subrange(range.start as int, range.end as int),
                p,
            ) == row[p],
    ensures
        rows_prefix(labels, rows, 1),
{
    assert forall|line: int, p: int|
        0 <= line < 1 && 0 <= p < 64 implies #[trigger] axis_owner::line_value(
        rows.line_spec(line),
        p,
    ) == labels[line * 64 + p] by {
        assert(line == 0);
    }
}

pub(super) proof fn begin_changed_row(
    labels: Seq<u16>,
    y: u8,
    buckets: Seq<IntervalBucket>,
    starts: Seq<u8>,
    values: Seq<u16>,
    current: Seq<u16>,
    previous: Seq<u16>,
    changes: u64,
)
    requires
        columns_frontier(labels, y, buckets, starts, values),
        0 < y < 64,
        row_matches(labels, y, current),
        row_matches(labels, (y - 1) as u8, previous),
        between_rows(current, previous, changes),
    ensures
        mixed_frontiers(labels, y, buckets, starts, values, changes),
        changes == 0 ==> forall|p: int|
            0 <= p < 64 ==> #[trigger] labels[y as int * 64 + p] == labels[(y as int - 1) * 64 + p],
{
    assert forall|x: int| 0 <= x < 64 implies #[trigger] column_frontier(
        labels,
        x,
        column_height(y, changes, x),
        &buckets[x],
        starts[x],
        values[x],
    ) by {
        assert(column_frontier(labels, x, y, &buckets[x], starts[x], values[x]));
        assert(values[x] == labels[(y as int - 1) * 64 + x]);
        let bit = x as u64;
        assert(((changes >> bit) & 1) == if current[x] != previous[x] {
            1u64
        } else {
            0u64
        });
        if !axis_owner::bit(changes, bit) {
            assert(current[x] == previous[x]);
            continue_column(labels, x, y, &buckets[x], starts[x], values[x]);
        }
    }
    if changes == 0 {
        assert forall|p: int| 0 <= p < 64 implies #[trigger] labels[y as int * 64 + p] == labels[(
        y as int - 1) * 64 + p] by {
            let bit = p as u64;
            assert((changes >> bit) & 1 == 0) by (bit_vector)
                requires
                    changes == 0,
                    bit < 64,
            ;
            assert(((changes >> bit) & 1) == if current[p] != previous[p] {
                1u64
            } else {
                0u64
            });
        }
    }
}

pub(super) proof fn changed_row_finished(
    labels: Seq<u16>,
    y: u8,
    buckets: Seq<IntervalBucket>,
    starts: Seq<u8>,
    values: Seq<u16>,
)
    requires
        mixed_frontiers(labels, y, buckets, starts, values, 0),
    ensures
        columns_frontier(labels, (y + 1) as u8, buckets, starts, values),
{
    assert forall|x: int| 0 <= x < 64 implies #[trigger] column_frontier(
        labels,
        x,
        (y + 1) as u8,
        &buckets[x],
        starts[x],
        values[x],
    ) by {
        let bit = x as u64;
        assert(!axis_owner::bit(0, bit)) by (bit_vector)
            requires
                bit < 64,
        ;
        assert(column_frontier(
            labels,
            x,
            column_height(y, 0, x),
            &buckets[x],
            starts[x],
            values[x],
        ));
    }
}

pub(super) open spec fn complete_column(labels: Seq<u16>, x: int, bucket: &IntervalBucket) -> bool {
    labels.len() == 4096 && 0 <= x < 64 && bucket.disjoint() && forall|y: int|
        0 <= y < 64 ==> #[trigger] axis_owner::bucket_value(bucket, y) == labels[y * 64 + x]
}

pub(super) open spec fn finishing_columns(
    labels: Seq<u16>,
    buckets: Seq<IntervalBucket>,
    starts: Seq<u8>,
    values: Seq<u16>,
    end: usize,
) -> bool {
    buckets.len() == 64 && starts.len() == 64 && values.len() == 64 && end <= 64 && (forall|x: int|
        0 <= x < end ==> #[trigger] complete_column(labels, x, &buckets[x])) && (forall|x: int|
        end <= x < 64 ==> #[trigger] column_frontier(
            labels,
            x,
            64,
            &buckets[x],
            starts[x],
            values[x],
        ))
}

pub(super) proof fn finishing_started(
    labels: Seq<u16>,
    buckets: Seq<IntervalBucket>,
    starts: Seq<u8>,
    values: Seq<u16>,
)
    requires
        columns_frontier(labels, 64, buckets, starts, values),
    ensures
        finishing_columns(labels, buckets, starts, values, 0),
{
}

pub(super) open spec fn finish_context(
    before: Seq<IntervalBucket>,
    after: Seq<IntervalBucket>,
    starts: Seq<u8>,
    values: Seq<u16>,
    x: usize,
) -> bool {
    forall|labels: Seq<u16>|
        finishing_columns(labels, before, starts, values, x) ==> #[trigger] finishing_columns(
            labels,
            after,
            starts,
            values,
            (x + 1) as usize,
        )
}

pub(super) proof fn finish_frontiers(
    before: Seq<IntervalBucket>,
    after: Seq<IntervalBucket>,
    starts: Seq<u8>,
    values: Seq<u16>,
    x: usize,
)
    requires
        before.len() == 64,
        after.len() == 64,
        starts.len() == 64,
        values.len() == 64,
        x < 64,
        closed_before(&after[x as int], 64),
        forall|i: int| 0 <= i < 64 && i != x ==> #[trigger] after[i] == before[i],
        forall|p: int|
            0 <= p < 64 ==> #[trigger] axis_owner::bucket_value(&after[x as int], p)
                == if values[x as int] != 0 && starts[x as int] <= p {
                values[x as int]
            } else {
                axis_owner::bucket_value(&before[x as int], p)
            },
    ensures
        finish_context(before, after, starts, values, x),
{
    assert forall|labels: Seq<u16>|
        finishing_columns(labels, before, starts, values, x) implies #[trigger] finishing_columns(
        labels,
        after,
        starts,
        values,
        (x + 1) as usize,
    ) by {
        assert(column_frontier(
            labels,
            x as int,
            64,
            &before[x as int],
            starts[x as int],
            values[x as int],
        ));
        commit_column(
            labels,
            x as int,
            64,
            &before[x as int],
            starts[x as int],
            values[x as int],
            &after[x as int],
        );
        assert(complete_column(labels, x as int, &after[x as int]));
        assert forall|i: int| 0 <= i < x + 1 implies #[trigger] complete_column(
            labels,
            i,
            &after[i],
        ) by {
            if i < x {
                assert(after[i] == before[i]);
            }
        }
        assert forall|i: int| x + 1 <= i < 64 implies #[trigger] column_frontier(
            labels,
            i,
            64,
            &after[i],
            starts[i],
            values[i],
        ) by {
            assert(after[i] == before[i]);
        }
    }
}

pub(super) proof fn dense_axes_finished(
    labels: Seq<u16>,
    rows: &AxisIntervals,
    columns: &AxisIntervals,
    buckets: Seq<IntervalBucket>,
)
    requires
        rows_prefix(labels, rows, 64),
        buckets.len() == 64,
        forall|x: int| 0 <= x < 64 ==> #[trigger] complete_column(labels, x, &buckets[x]),
        axis_owner::complete_progress(buckets, columns, 64),
    ensures
        rows.represents(labels, false),
        columns.represents(labels, true),
        rows.boundaries_complete(),
        columns.boundaries_complete(),
{
    assert forall|x: int, y: int|
        0 <= x < 64 && 0 <= y < 64 implies #[trigger] axis_owner::line_value(
        columns.line_spec(x),
        y,
    ) == labels[y * 64 + x] by {
        assert(complete_column(labels, x, &buckets[x]));
        assert(axis_owner::bucket_value(&buckets[x], y) == labels[y * 64 + x]);
    }
    assert forall|line: u64|
        0 < line < 64 && !#[trigger] axis_owner::bit(rows.boundaries, line) implies rows.line_spec(
        line as int,
    ) == rows.line_spec(line as int - 1) by {
        assert(0 < (line as int) < 64);
    }
}

pub(super) proof fn completed_buckets(labels: Seq<u16>, buckets: Seq<IntervalBucket>)
    requires
        buckets.len() == 64,
        forall|x: int| 0 <= x < 64 ==> #[trigger] complete_column(labels, x, &buckets[x]),
    ensures
        forall|x: int| 0 <= x < 64 ==> #[trigger] buckets[x].disjoint(),
{
    assert forall|x: int| 0 <= x < 64 implies #[trigger] buckets[x].disjoint() by {
        assert(complete_column(labels, x, &buckets[x]));
    }
}

fn row_edge_bits(current: &[u16; 64], previous: &[u16; 64]) {
    let mask = row_changes(current, previous);
    assert(((mask >> 0u64) & 1) == if current@[0] != previous@[0] {
        1u64
    } else {
        0u64
    });
    assert((mask >> 0u64) & 1 == mask & 1) by (bit_vector);
    assert((mask & 1) == if current@[0] != previous@[0] {
        1u64
    } else {
        0u64
    });
    assert(((mask >> 63u64) & 1) == if current@[63] != previous@[63] {
        1u64
    } else {
        0u64
    });
}

fn overlapping_boundary(row: &[u16; 64]) {
    let mask = row_boundaries(row);
    assert((mask >> 0u64) & 1 == 0);
    assert((mask >> 0u64) & 1 == mask & 1) by (bit_vector);
    assert(mask & 1 == 0);
    assert(((mask >> 32u64) & 1) == if row@[32] != row@[31] {
        1u64
    } else {
        0u64
    });
}

fn borrowed_label_update(y: usize, x: usize, value: u16)
    requires
        y < 64,
        x < 64,
{
    let mut labels = DenseLabels64::new();
    {
        let rows = labels.rows_mut();
        assert forall|line: int, p: int|
            0 <= line < 64 && 0 <= p < 64 implies #[trigger] rows@[line]@[p] == 0 by {}
        rows[y][x] = value;
    }
    assert(labels@[(y * 64 + x) as int] == value);
    assert forall|p: int| 0 <= p < 4096 && p != y * 64 + x implies #[trigger] labels@[p] == 0 by {
        assert(p / 64 != y || p % 64 != x) by (nonlinear_arith)
            requires
                0 <= p < 4096,
                p != y * 64 + x,
        ;
    }
}

#[cfg(reject_axis_row_bit)]
fn reject_axis_row_bit(current: &[u16; 64], previous: &[u16; 64])
    requires
        current@[63] != previous@[63],
{
    let mask = row_changes(current, previous);
    assert((mask >> 63u64) & 1 == 0);
}

#[cfg(reject_axis_zero_boundary)]
fn reject_axis_zero_boundary(row: &[u16; 64]) {
    let mask = row_boundaries(row);
    assert(mask & 1 == 1);
}

#[cfg(reject_axis_overlap_boundary)]
fn reject_axis_overlap_boundary(row: &[u16; 64])
    requires
        row@[32] != row@[31],
{
    let mask = row_boundaries(row);
    assert((mask >> 32u64) & 1 == 0);
}

#[cfg(reject_axis_row_label)]
fn reject_axis_row_label(row: &[u16; 64], output: &mut AxisIntervals)
    requires
        old(output).valid(),
        old(output).intervals@.len() <= 4032,
        row@[63] != 0,
{
    let result = append_row(row, output);
    match result {
        Ok(range) => {
            assert(axis_owner::line_value(
                output.intervals@.subrange(range.start as int, range.end as int),
                63,
            ) == 0);
        },
        Err(_) => {},
    }
}

#[cfg(reject_axis_column_overlap)]
fn reject_axis_column_overlap(bucket: &mut IntervalBucket, start: u8, end: u8, value: u16)
    requires
        closed_before(old(bucket), start),
        start < end <= 64,
        value != 0,
{
    let result = close_column_run(bucket, start, end, value);
    assert(result is Err);
}

} // verus!
}

#[cfg(verus_only)]
mod raster_proof {
    //! raster 单步写入与实际叶子前缀的对应；整图旧态仅使用函数借用的 old 视图。

    use super::*;

    verus! {

pub(super) open spec fn unit_write(
    before: Seq<u16>,
    after: Seq<u16>,
    leaf: QuadLeaf64,
    result: Result<(), SparseQuadError>,
) -> bool {
    before.len() == 4096 && after.len() == 4096 && leaf.lod == 0 && match result {
        Ok(()) => axis_owner::leaf_valid(leaf) && before[input::origin(leaf)] == 0 && after
            == before.update(input::origin(leaf), leaf.value@),
        Err(SparseQuadError::OutOfBounds) => !axis_owner::leaf_valid(leaf) && after == before,
        Err(SparseQuadError::Overlap) => axis_owner::leaf_valid(leaf) && before[input::origin(leaf)]
            != 0 && after == before,
        _ => false,
    }
}

pub(super) open spec fn leaf_context(
    before: Seq<u16>,
    after: Seq<u16>,
    leaf: QuadLeaf64,
    result: Result<(), SparseQuadError>,
) -> bool {
    forall|prefix: Seq<QuadLeaf64>|
        #![trigger input::labels(prefix)]
        input::valid(prefix) && before == input::labels(prefix) ==> match result {
            Ok(()) => input::valid(prefix.push(leaf)) && after == input::labels(prefix.push(leaf)),
            Err(error) => input::checked(prefix.push(leaf), Err(error)),
        }
}

pub(super) proof fn unit_frontiers(
    before: Seq<u16>,
    after: Seq<u16>,
    leaf: QuadLeaf64,
    result: Result<(), SparseQuadError>,
)
    requires
        unit_write(before, after, leaf, result),
    ensures
        leaf_context(before, after, leaf, result),
{
    match result {
        Ok(()) => {
            if pixel_conflict(before, leaf) {
                let p = choose|p: int| #[trigger] input::covers(leaf, p) && before[p] != 0;
                input::unit_cover(leaf, p);
            }
            assert(after =~= painted(before, leaf)) by {
                assert forall|p: int| 0 <= p < 4096 implies #[trigger] after[p] == painted(
                    before,
                    leaf,
                )[p] by {
                    input::unit_cover(leaf, p);
                }
            }
        },
        Err(SparseQuadError::Overlap) => input::unit_cover(leaf, input::origin(leaf)),
        Err(SparseQuadError::OutOfBounds) => assert(axis_owner::leaf_checked(
            leaf,
            Err(SparseQuadError::OutOfBounds),
        )),
        _ => {},
    }
    leaf_frontiers(before, after, leaf, result);
}

pub(super) open spec fn row_occupancy(row: Seq<u16>, mask: u64) -> bool {
    row.len() == 64 && forall|x: u64|
        x < 64 ==> #[trigger] axis_owner::bit(mask, x) == (row[x as int] != 0)
}

pub(super) open spec fn replaced(row: Seq<u16>, start: u8, end: u8, value: u16) -> Seq<u16> {
    Seq::new(
        64,
        |x: int|
            if start <= x < end {
                value
            } else {
                row[x]
            },
    )
}

pub(super) open spec fn row_step(
    before: Seq<u16>,
    after: Seq<u16>,
    old_mask: u64,
    new_mask: u64,
    start: u8,
    end: u8,
    value: u16,
    result: Result<(), SparseQuadError>,
) -> bool {
    start < end <= 64 && value != 0 && row_occupancy(before, old_mask) && row_occupancy(
        after,
        new_mask,
    ) && match result {
        Ok(()) => after == replaced(before, start, end, value) && (forall|x: int|
            start <= x < end ==> #[trigger] before[x] == 0),
        Err(SparseQuadError::Overlap) => after == before && new_mask == old_mask && exists|x: int|
            start <= x < end && #[trigger] before[x] != 0,
        _ => false,
    }
}

proof fn interval_bit(start: u8, end: u8, mask: u64, x: u64)
    requires
        start <= 64,
        end <= 64,
        x < 64,
        crate::geometry::cell_bits(start, end, mask),
    ensures
        axis_owner::bit(mask, x) == (start <= x < end),
{
    let local = x as u8;
    assert(((mask >> local) & 1) == if start <= local < end {
        1u64
    } else {
        0u64
    });
    assert(((mask >> x) & 1) == ((mask >> local) & 1)) by (bit_vector)
        requires
            x < 64,
            local == x as u8,
    ;
}

pub(super) proof fn row_effect(
    before: Seq<u16>,
    after: Seq<u16>,
    old_mask: u64,
    new_mask: u64,
    start: u8,
    end: u8,
    mask: u64,
    value: u16,
    result: Result<(), SparseQuadError>,
)
    requires
        start < end <= 64,
        value != 0,
        row_occupancy(before, old_mask),
        crate::geometry::cell_bits(start, end, mask),
        match result {
            Ok(()) => old_mask & mask == 0 && new_mask == old_mask | mask && after == replaced(
                before,
                start,
                end,
                value,
            ),
            Err(SparseQuadError::Overlap) => old_mask & mask != 0 && new_mask == old_mask && after
                == before,
            _ => false,
        },
    ensures
        row_step(before, after, old_mask, new_mask, start, end, value, result),
{
    match result {
        Ok(()) => {
            assert forall|x: u64| x < 64 implies #[trigger] axis_owner::bit(new_mask, x) == (
            after[x as int] != 0) by {
                interval_bit(start, end, mask, x);
                assert(axis_owner::bit(new_mask, x) == (axis_owner::bit(old_mask, x)
                    || axis_owner::bit(mask, x))) by (bit_vector)
                    requires
                        x < 64,
                        new_mask == old_mask | mask,
                ;
            }
            assert forall|x: int| start <= x < end implies #[trigger] before[x] == 0 by {
                let bit = x as u64;
                interval_bit(start, end, mask, bit);
                assert(!axis_owner::bit(old_mask, bit)) by (bit_vector)
                    requires
                        bit < 64,
                        old_mask & mask == 0,
                        (mask >> bit) & 1 == 1,
                ;
            }
        },
        Err(SparseQuadError::Overlap) => {
            let common = old_mask & mask;
            vstd::std_specs::bits::axiom_u64_trailing_zeros(common);
            let bit = vstd::std_specs::bits::u64_trailing_zeros(common) as u64;
            assert(axis_owner::bit(old_mask, bit) && axis_owner::bit(mask, bit)) by (bit_vector)
                requires
                    bit < 64,
                    (common >> bit) & 1 == 1,
                    common == old_mask & mask,
            ;
            interval_bit(start, end, mask, bit);
            assert(before[bit as int] != 0);
        },
        _ => {},
    }
}

pub(super) open spec fn grid_occupancy(labels: Seq<u16>, buckets: Seq<IntervalBucket>) -> bool {
    labels.len() == 4096 && buckets.len() == 64 && forall|y: int|
        0 <= y < 64 ==> #[trigger] row_occupancy(
            labels.subrange(y * 64, (y + 1) * 64),
            buckets[y].starts,
        )
}

pub(super) proof fn empty_occupancy(labels: Seq<u16>, buckets: Seq<IntervalBucket>)
    requires
        labels == Seq::new(4096, |_: int| 0u16),
        buckets.len() == 64,
        forall|y: int| 0 <= y < 64 ==> #[trigger] buckets[y].valid() && buckets[y].starts == 0,
    ensures
        grid_occupancy(labels, buckets),
{
    assert forall|y: int| 0 <= y < 64 implies #[trigger] row_occupancy(
        labels.subrange(y * 64, (y + 1) * 64),
        buckets[y].starts,
    ) by {
        assert(buckets[y].valid());
        assert forall|x: u64| x < 64 implies #[trigger] axis_owner::bit(0, x) == (labels.subrange(
            y * 64,
            (y + 1) * 64,
        )[x as int] != 0) by {
            assert((0u64 >> x) & 1 == 0) by (bit_vector)
                requires
                    x < 64,
            ;
        }
    }
}

pub(super) proof fn selected_occupancy(
    labels: &DenseLabels64,
    buckets: Seq<IntervalBucket>,
    y: usize,
)
    requires
        grid_occupancy(labels@, buckets),
        y < 64,
    ensures
        row_occupancy(labels.rows@[y as int]@, buckets[y as int].starts),
{
    proof::label_row(labels, y as int);
    assert(row_occupancy(
        labels@.subrange(y as int * 64, (y as int + 1) * 64),
        buckets[y as int].starts,
    ));
}

pub(super) open spec fn in_row(p: int, y: usize, start: u8, end: u8) -> bool {
    0 <= p < 4096 && p / 64 == y && start <= p % 64 < end
}

pub(super) open spec fn grid_replaced(
    before: Seq<u16>,
    y: usize,
    start: u8,
    end: u8,
    value: u16,
) -> Seq<u16> {
    Seq::new(
        4096,
        |p: int|
            if in_row(p, y, start, end) {
                value
            } else {
                before[p]
            },
    )
}

pub(super) open spec fn row_at_step(
    before: Seq<u16>,
    after: Seq<u16>,
    y: usize,
    start: u8,
    end: u8,
    value: u16,
    result: Result<(), SparseQuadError>,
) -> bool {
    before.len() == 4096 && after.len() == 4096 && y < 64 && start < end <= 64 && value != 0
        && match result {
        Ok(()) => after == grid_replaced(before, y, start, end, value) && (forall|p: int|
         #[trigger]
            in_row(p, y, start, end) ==> before[p] == 0),
        Err(SparseQuadError::Overlap) => after == before && exists|p: int| #[trigger]
            in_row(p, y, start, end) && before[p] != 0,
        _ => false,
    }
}

pub(super) proof fn row_at_effect(
    before: &DenseLabels64,
    after: &DenseLabels64,
    old_buckets: Seq<IntervalBucket>,
    new_buckets: Seq<IntervalBucket>,
    y: usize,
    start: u8,
    end: u8,
    value: u16,
    result: Result<(), SparseQuadError>,
)
    requires
        grid_occupancy(before@, old_buckets),
        new_buckets.len() == 64,
        y < 64,
        row_step(
            before.rows@[y as int]@,
            after.rows@[y as int]@,
            old_buckets[y as int].starts,
            new_buckets[y as int].starts,
            start,
            end,
            value,
            result,
        ),
        forall|line: int|
            0 <= line < 64 && line != y ==> #[trigger] after.rows@[line] == before.rows@[line],
        forall|line: int|
            0 <= line < 64 && line != y ==> #[trigger] new_buckets[line] == old_buckets[line],
        new_buckets[y as int].items@ == old_buckets[y as int].items@,
    ensures
        row_at_step(before@, after@, y, start, end, value, result),
        grid_occupancy(after@, new_buckets),
        forall|line: int|
            0 <= line < 64 ==> #[trigger] new_buckets[line].items@ == old_buckets[line].items@,
{
    proof::label_layout(before);
    proof::label_layout(after);
    axis_owner::bucket_items_frame(old_buckets, new_buckets, y);
    assert forall|line: int| 0 <= line < 64 implies #[trigger] row_occupancy(
        after@.subrange(line * 64, (line + 1) * 64),
        new_buckets[line].starts,
    ) by {
        proof::label_row(before, line);
        proof::label_row(after, line);
        if line != y {
            assert(new_buckets[line] == old_buckets[line]);
            assert(row_occupancy(
                before@.subrange(line * 64, (line + 1) * 64),
                old_buckets[line].starts,
            ));
        }
    }
    match result {
        Ok(()) => {
            assert forall|p: int| 0 <= p < 4096 implies #[trigger] after@[p] == if in_row(
                p,
                y,
                start,
                end,
            ) {
                value
            } else {
                before@[p]
            } by {
                if p / 64 != y {
                    assert(after.rows@[p / 64] == before.rows@[p / 64]);
                }
            }
            assert(after@ =~= grid_replaced(before@, y, start, end, value));
            assert forall|p: int| #[trigger] in_row(p, y, start, end) implies before@[p] == 0 by {
                assert(before.rows@[y as int]@[p % 64] == 0);
            }
            assert(row_at_step(before@, after@, y, start, end, value, result));
        },
        Err(SparseQuadError::Overlap) => {
            assert(after@ =~= before@);
            let x = choose|x: int| start <= x < end && #[trigger] before.rows@[y as int]@[x] != 0;
            let p = y as int * 64 + x;
            assert(p / 64 == y && p % 64 == x) by (nonlinear_arith)
                requires
                    0 <= y < 64,
                    0 <= x < 64,
                    p == y as int * 64 + x,
            ;
            assert(in_row(p, y, start, end) && before@[p] != 0);
            assert(exists|p: int| #[trigger] in_row(p, y, start, end) && before@[p] != 0);
            assert(row_at_step(before@, after@, y, start, end, value, result));
        },
        _ => {},
    }
}

pub(super) open spec fn pixel_conflict(before: Seq<u16>, leaf: QuadLeaf64) -> bool {
    exists|p: int| #[trigger] input::covers(leaf, p) && before[p] != 0
}

pub(super) open spec fn painted(before: Seq<u16>, leaf: QuadLeaf64) -> Seq<u16> {
    Seq::new(
        4096,
        |p: int|
            if input::covers(leaf, p) {
                leaf.value@
            } else {
                before[p]
            },
    )
}

pub(super) open spec fn leaf_write(
    before: Seq<u16>,
    after: Seq<u16>,
    leaf: QuadLeaf64,
    result: Result<(), SparseQuadError>,
) -> bool {
    before.len() == 4096 && after.len() == 4096 && match result {
        Ok(()) => axis_owner::leaf_valid(leaf) && !pixel_conflict(before, leaf) && after == painted(
            before,
            leaf,
        ),
        Err(SparseQuadError::Overlap) => axis_owner::leaf_valid(leaf) && pixel_conflict(
            before,
            leaf,
        ),
        Err(error) => axis_owner::leaf_checked(leaf, Err(error)) && after == before,
    }
}

pub(super) proof fn leaf_frontiers(
    before: Seq<u16>,
    after: Seq<u16>,
    leaf: QuadLeaf64,
    result: Result<(), SparseQuadError>,
)
    requires
        leaf_write(before, after, leaf, result),
    ensures
        leaf_context(before, after, leaf, result),
{
    assert forall|prefix: Seq<QuadLeaf64>|
        #![trigger input::labels(prefix)]
        input::valid(prefix) && before == input::labels(prefix) implies match result {
        Ok(()) => input::valid(prefix.push(leaf)) && after == input::labels(prefix.push(leaf)),
        Err(error) => input::checked(prefix.push(leaf), Err(error)),
    } by {
        match result {
            Ok(()) => {
                if input::conflicts(prefix, leaf) {
                    let (i, p) = choose|i: int, p: int|
                        0 <= i < prefix.len() && #[trigger] input::covers(prefix[i], p)
                            && #[trigger] input::covers(leaf, p);
                    input::selected_value(prefix, p, i);
                    assert(prefix[i].value@ != 0);
                    assert(pixel_conflict(before, leaf));
                }
                input::append_valid(prefix, leaf);
                assert forall|p: int| 0 <= p < 4096 implies #[trigger] after[p] == input::labels(
                    prefix.push(leaf),
                )[p] by {
                    input::append_value(prefix, leaf, p);
                }
                assert(after =~= input::labels(prefix.push(leaf)));
            },
            Err(SparseQuadError::Overlap) => {
                let p = choose|p: int| #[trigger] input::covers(leaf, p) && before[p] != 0;
                input::overlap_pixel(prefix, leaf, p);
            },
            Err(error) => {
                assert(axis_owner::leaf_checked(
                    prefix.push(leaf)[prefix.len() as int],
                    Err(error),
                ));
            },
        }
    }
}

pub(super) open spec fn leaf_frontier(
    before: Seq<u16>,
    current: Seq<u16>,
    leaf: QuadLeaf64,
    y: u8,
) -> bool {
    before.len() == 4096 && current.len() == 4096 && axis_owner::leaf_valid(leaf) && leaf.v <= y
        <= leaf.v as int + crate::geometry::side(leaf.lod) && (forall|p: int|
        0 <= p < 4096 ==> #[trigger] current[p] == if input::covers(leaf, p) && p / 64 < y {
            leaf.value@
        } else {
            before[p]
        }) && (forall|p: int| #[trigger] input::covers(leaf, p) && p / 64 < y ==> before[p] == 0)
}

pub(super) proof fn leaf_started(before: Seq<u16>, leaf: QuadLeaf64)
    requires
        before.len() == 4096,
        axis_owner::leaf_valid(leaf),
    ensures
        leaf_frontier(before, before, leaf, leaf.v),
{
}

proof fn row_of_leaf(leaf: QuadLeaf64, y: u8, end_x: u8, p: int)
    requires
        axis_owner::leaf_valid(leaf),
        leaf.v <= y < leaf.v as int + crate::geometry::side(leaf.lod),
        end_x == leaf.u as int + crate::geometry::side(leaf.lod),
    ensures
        in_row(p, y as usize, leaf.u, end_x) <==> input::covers(leaf, p) && p / 64 == y,
{
}

pub(super) open spec fn leaf_row_context(
    before: Seq<u16>,
    after: Seq<u16>,
    leaf: QuadLeaf64,
    y: u8,
    result: Result<(), SparseQuadError>,
) -> bool {
    forall|origin: Seq<u16>|
        #![trigger leaf_frontier(origin, before, leaf, y)]
        leaf_frontier(origin, before, leaf, y) ==> match result {
            Ok(()) => leaf_frontier(origin, after, leaf, (y + 1) as u8),
            Err(SparseQuadError::Overlap) => pixel_conflict(origin, leaf),
            _ => false,
        }
}

pub(super) proof fn leaf_row_effect(
    before: Seq<u16>,
    after: Seq<u16>,
    leaf: QuadLeaf64,
    y: u8,
    end_x: u8,
    result: Result<(), SparseQuadError>,
)
    requires
        axis_owner::leaf_valid(leaf),
        leaf.v <= y < leaf.v as int + crate::geometry::side(leaf.lod),
        end_x == leaf.u as int + crate::geometry::side(leaf.lod),
        row_at_step(before, after, y as usize, leaf.u, end_x, leaf.value@, result),
    ensures
        leaf_row_context(before, after, leaf, y, result),
{
    assert forall|origin: Seq<u16>|
        #![trigger leaf_frontier(origin, before, leaf, y)]
        leaf_frontier(origin, before, leaf, y) implies match result {
        Ok(()) => leaf_frontier(origin, after, leaf, (y + 1) as u8),
        Err(SparseQuadError::Overlap) => pixel_conflict(origin, leaf),
        _ => false,
    } by {
        match result {
            Ok(()) => {
                assert forall|p: int| 0 <= p < 4096 implies #[trigger] after[p] == if input::covers(
                    leaf,
                    p,
                ) && p / 64 < y + 1 {
                    leaf.value@
                } else {
                    origin[p]
                } by {
                    row_of_leaf(leaf, y, end_x, p);
                }
                assert forall|p: int| #[trigger]
                    input::covers(leaf, p) && p / 64 < y + 1 implies origin[p] == 0 by {
                    if p / 64 == y {
                        row_of_leaf(leaf, y, end_x, p);
                        assert(before[p] == 0);
                    }
                }
            },
            Err(SparseQuadError::Overlap) => {
                let p = choose|p: int| #[trigger]
                    in_row(p, y as usize, leaf.u, end_x) && before[p] != 0;
                row_of_leaf(leaf, y, end_x, p);
                assert(before[p] == origin[p]);
                assert(pixel_conflict(origin, leaf));
            },
            _ => {},
        }
    }
}

pub(super) proof fn leaf_completed(before: Seq<u16>, after: Seq<u16>, leaf: QuadLeaf64, end: u8)
    requires
        leaf_frontier(before, after, leaf, end),
        end == leaf.v as int + crate::geometry::side(leaf.lod),
    ensures
        leaf_write(before, after, leaf, Ok(())),
{
    assert(after =~= painted(before, leaf));
}

} // verus!
}
