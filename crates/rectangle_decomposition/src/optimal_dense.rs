//! 连续标签网格、叶子校验与行列变化位图。
#[cfg(verus_only)]
use super::failure_proof as failure;
#[cfg(verus_only)]
use super::input_proof as input;
#[cfg(verus_only)]
use super::proof as axis_owner;
#[cfg(verus_only)]
use vstd::prelude::*;

#[cfg(verus_only)]
use super::tips;
use super::{
    EDGE, EDGE_U8, QuadLeaf64, SparseOptimalScratch64, SparseQuadError, cell_range_mask,
    validate_leaf_shape,
};
use crate::optimal::types::{PackedRectangles64, Rectangle};
use crate::optimal::{get, get_mut, slice_mut};
use vstd::prelude::verus;

verus! {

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
        self.rows.grid.rows = labels.rows;
        proof {
            assert(self.rows.grid@ =~= labels@);
        }
        self.prepare();
        self.decompose_rows_borrowed()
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
        self.rows.grid.rows = labels.rows;
        proof {
            assert(self.rows.grid@ =~= labels@);
        }
        self.prepare();
        self.select_cuts();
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
        self.rows.grid.rows = labels.rows;
        proof {
            assert(self.rows.grid@ =~= labels@);
        }
        self.prepare();
        self.decompose_rows_packed(output)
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
    occupied: &mut [u64; EDGE],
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
{
    proof {
        raster_proof::selected_occupancy(labels, occupied@, y);
    }
    let result = {
        let row_occupied = get_mut(occupied, y);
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
    occupied: &mut [u64; EDGE],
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
    occupied: &mut [u64; EDGE],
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
    occupied: &mut [u64; EDGE],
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
    occupied: &mut [u64; EDGE],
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
    *occupied = [0u64;64];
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

} // verus!
#[cfg(verus_only)]
mod proof {
    //! 标签网格的行主序视图和 SIMD 位掩码。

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

pub(super) open spec fn grid_occupancy(labels: Seq<u16>, buckets: Seq<u64>) -> bool {
    labels.len() == 4096 && buckets.len() == 64 && forall|y: int|
        0 <= y < 64 ==> #[trigger] row_occupancy(labels.subrange(y * 64, (y + 1) * 64), buckets[y])
}

pub(super) proof fn empty_occupancy(labels: Seq<u16>, buckets: Seq<u64>)
    requires
        labels == Seq::new(4096, |_: int| 0u16),
        buckets.len() == 64,
        forall|y: int| 0 <= y < 64 ==> #[trigger] buckets[y] == 0,
    ensures
        grid_occupancy(labels, buckets),
{
    assert forall|y: int| 0 <= y < 64 implies #[trigger] row_occupancy(
        labels.subrange(y * 64, (y + 1) * 64),
        buckets[y],
    ) by {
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

pub(super) proof fn selected_occupancy(labels: &DenseLabels64, buckets: Seq<u64>, y: usize)
    requires
        grid_occupancy(labels@, buckets),
        y < 64,
    ensures
        row_occupancy(labels.rows@[y as int]@, buckets[y as int]),
{
    proof::label_row(labels, y as int);
    assert(row_occupancy(labels@.subrange(y as int * 64, (y as int + 1) * 64), buckets[y as int]));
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
    old_buckets: Seq<u64>,
    new_buckets: Seq<u64>,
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
            old_buckets[y as int],
            new_buckets[y as int],
            start,
            end,
            value,
            result,
        ),
        forall|line: int|
            0 <= line < 64 && line != y ==> #[trigger] after.rows@[line] == before.rows@[line],
        forall|line: int|
            0 <= line < 64 && line != y ==> #[trigger] new_buckets[line] == old_buckets[line],
    ensures
        row_at_step(before@, after@, y, start, end, value, result),
        grid_occupancy(after@, new_buckets),
{
    proof::label_layout(before);
    proof::label_layout(after);
    assert forall|line: int| 0 <= line < 64 implies #[trigger] row_occupancy(
        after@.subrange(line * 64, (line + 1) * 64),
        new_buckets[line],
    ) by {
        proof::label_row(before, line);
        proof::label_row(after, line);
        if line != y {
            assert(new_buckets[line] == old_buckets[line]);
            assert(row_occupancy(before@.subrange(line * 64, (line + 1) * 64), old_buckets[line]));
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
verus! {

/// 第 y 行相对于前一行的变化位，按列散写到各自的位 y。
fn scatter(cols: &mut [u64; 64], initial: u64, y: u64)
    requires
        y < 64,
    ensures
        forall|x: int, p: u64|
            0 <= x < 64 && p < 64 ==> (#[trigger] axis_owner::bit(final(cols)@[x], p)
                <==> axis_owner::bit(old(cols)@[x], p) || p == y && axis_owner::bit(
                initial,
                x as u64,
            )),
{
    let mut delta = initial;
    let bit = 1u64 << y;
    while delta != 0
        invariant
            y < 64,
            bit == 1u64 << y,
            forall|x: u64|
                x < 64 && #[trigger] axis_owner::bit(delta, x) ==> axis_owner::bit(initial, x),
            forall|x: int, p: u64|
                0 <= x < 64 && p < 64 ==> (#[trigger] axis_owner::bit(cols@[x], p)
                    <==> axis_owner::bit(old(cols)@[x], p) || p == y && axis_owner::bit(
                    initial,
                    x as u64,
                ) && !axis_owner::bit(delta, x as u64)),
        decreases delta,
    {
        let x = delta.trailing_zeros() as u64;
        let next = delta & (delta - 1);
        proof {
            axis_owner::cleared_lowest(delta, x, next);
        }
        let previous = cols[x as usize];
        cols[x as usize] = previous | bit;
        proof {
            assert forall|p: u64| p < 64 implies (#[trigger] axis_owner::bit(previous | bit, p)
                <==> axis_owner::bit(previous, p) || p == y) by {
                assert(axis_owner::bit(previous | bit, p) <==> axis_owner::bit(previous, p) || p
                    == y) by (bit_vector)
                    requires
                        y < 64,
                        p < 64,
                        bit == 1u64 << y,
                ;
            }
        }
        delta = next;
    }
    proof {
        assert forall|p: u64| p < 64 implies !#[trigger] axis_owner::bit(0, p) by {
            assert(!axis_owner::bit(0, p)) by (bit_vector);
        }
    }
}

proof fn progression(l: Seq<u16>, y: int, before: Seq<u64>, after: Seq<u64>, delta: u64)
    requires
        0 <= y < 64,
        forall|x: int, p: u64|
            0 <= x < 64 && p < 64 ==> (#[trigger] axis_owner::bit(before[x], p) <==> p < y
                && tips::changes(l, true, x, p as int)),
        forall|x: int|
            0 <= x < 64 ==> (#[trigger] axis_owner::bit(delta, x as u64) <==> tips::changes(
                l,
                true,
                x,
                y,
            )),
        forall|x: int, p: u64|
            0 <= x < 64 && p < 64 ==> (#[trigger] axis_owner::bit(after[x], p) <==> axis_owner::bit(
                before[x],
                p,
            ) || p == y && axis_owner::bit(delta, x as u64)),
    ensures
        forall|x: int, p: u64|
            0 <= x < 64 && p < 64 ==> (#[trigger] axis_owner::bit(after[x], p) <==> p < y + 1
                && tips::changes(l, true, x, p as int)),
{
    assert forall|x: int, p: u64| 0 <= x < 64 && p < 64 implies (#[trigger] axis_owner::bit(
        after[x],
        p,
    ) <==> p < y + 1 && tips::changes(l, true, x, p as int)) by {
        assert(axis_owner::bit(delta, x as u64) == tips::changes(l, true, x, y));
    }
}

proof fn same_row(row: Seq<u16>, prev: Seq<u16>, delta: u64)
    requires
        proof::between_rows(row, prev, delta),
        delta == 0,
    ensures
        row == prev,
{
    assert(row =~= prev) by {
        assert forall|x: int| 0 <= x < 64 implies row[x] == prev[x] by {
            let p = x as u64;
            assert(!axis_owner::bit(delta, p)) by (bit_vector)
                requires
                    delta == 0,
            ;
            assert(axis_owner::bit(delta, p) == (row[x] != prev[x]));
        }
    }
}

proof fn row_breaks(
    labels: &DenseLabels64,
    y: int,
    row: &[u16; 64],
    breaks: u64,
    start: u64,
    full: u64,
)
    requires
        0 <= y < 64,
        row == &labels.rows@[y],
        proof::within_row(row@, breaks),
        full == breaks | start,
        start == if row@[0] != 0 {
            1u64
        } else {
            0u64
        },
    ensures
        tips::boundary(labels@, false, y, full),
{
    proof::label_layout(labels);
    assert forall|p: u64| p < 64 implies (#[trigger] axis_owner::bit(full, p) <==> tips::changes(
        labels@,
        false,
        y as int,
        p as int,
    )) by {
        assert(axis_owner::bit(full, p) == (axis_owner::bit(breaks, p) || p == 0 && start == 1))
            by (bit_vector)
            requires
                full == breaks | start,
                start <= 1,
                p < 64,
        ;
        assert(axis_owner::bit(breaks, p) == (p > 0 && row@[p as int] != row@[p as int - 1]));
    }
}

proof fn boundary_bits(
    labels: &DenseLabels64,
    y: int,
    row: &[u16; 64],
    prev: &[u16; 64],
    delta: u64,
    breaks: u64,
    start: u64,
    full: u64,
)
    requires
        0 <= y < 64,
        row == &labels.rows@[y],
        y > 0 ==> prev == &labels.rows@[y - 1],
        y == 0 ==> forall|x: int| 0 <= x < 64 ==> #[trigger] prev@[x] == 0,
        proof::within_row(row@, breaks),
        proof::between_rows(row@, prev@, delta),
        full == breaks | start,
        start == if row@[0] != 0 {
            1u64
        } else {
            0u64
        },
    ensures
        tips::boundary(labels@, false, y, full),
        forall|x: int|
            0 <= x < 64 ==> (#[trigger] axis_owner::bit(delta, x as u64) <==> tips::changes(
                labels@,
                true,
                x,
                y,
            )),
        y > 0 && delta == 0 ==> labels@.subrange(64 * y, 64 * y + 64) == labels@.subrange(
            64 * y - 64,
            64 * y,
        ),
{
    proof::label_layout(labels);
    row_breaks(labels, y, row, breaks, start, full);
    assert forall|x: int| 0 <= x < 64 implies (#[trigger] axis_owner::bit(delta, x as u64)
        <==> tips::changes(labels@, true, x, y as int)) by {
        assert(axis_owner::bit(delta, x as u64) == (row@[x] != prev@[x]));
    }
    if delta == 0 {
        if y > 0 {
            proof::label_row(labels, y as int);
            proof::label_row(labels, y as int - 1);
            same_row(row@, prev@, delta);
        }
    }
}

// 横弦起点需要左右换色方式相异、当前上下相等。竖弦把同样的条件转置，
// 只把候选起点散写到列，避免稍后逐点读取两份标签。
proof fn candidate_bits(
    labels: &DenseLabels64,
    y: int,
    full: u64,
    previous: u64,
    delta: u64,
    occ: u64,
    h: u64,
    v: u64,
)
    requires
        0 <= y < 64,
        labels@.len() == 4096,
        tips::boundary(labels@, false, y, full),
        y > 0 ==> tips::boundary(labels@, false, y - 1, previous),
        forall|x: int|
            0 <= x < 64 ==> (#[trigger] axis_owner::bit(delta, x as u64) <==> tips::changes(
                labels@,
                true,
                x,
                y,
            )),
        forall|x: u64|
            x < 64 ==> (#[trigger] axis_owner::bit(occ, x) <==> labels@[64 * y + x] != 0),
        h == (full ^ previous) & !delta & occ & !1u64,
        v == (delta ^ (delta << 1u64)) & !full & occ & !1u64,
    ensures
        y > 0 ==> tips::starts(labels@, false, y, h),
        forall|x: int|
            0 < x < 64 && y > 0 ==> (#[trigger] axis_owner::bit(v, x as u64) <==> tips::candidate(
                labels@,
                true,
                x,
                y,
            )),
{
    assert forall|x: u64| x < 64 && y > 0 implies (#[trigger] axis_owner::bit(h, x)
        <==> tips::candidate(labels@, false, y, x as int)) by {
        assert(axis_owner::bit(h, x) <==> x > 0 && (axis_owner::bit(full, x) != axis_owner::bit(
            previous,
            x,
        )) && !axis_owner::bit(delta, x) && axis_owner::bit(occ, x)) by (bit_vector)
            requires
                x < 64,
                h == (full ^ previous) & !delta & occ & !1u64,
        ;
        let z = x as int;
        assert(axis_owner::bit(delta, z as u64) == tips::changes(labels@, true, z, y));
    }
    assert forall|x: int| 0 < x < 64 && y > 0 implies (#[trigger] axis_owner::bit(v, x as u64)
        <==> tips::candidate(labels@, true, x, y)) by {
        let p = x as u64;
        assert(axis_owner::bit(v, p) <==> (axis_owner::bit(delta, p) != axis_owner::bit(
            delta,
            (p - 1) as u64,
        )) && !axis_owner::bit(full, p) && axis_owner::bit(occ, p)) by (bit_vector)
            requires
                0 < p < 64,
                v == (delta ^ (delta << 1u64)) & !full & occ & !1u64,
        ;
        assert(axis_owner::bit(delta, p) == tips::changes(labels@, true, x, y));
        assert(axis_owner::bit(delta, (x - 1) as u64) == tips::changes(labels@, true, x - 1, y));
    }
}

proof fn scattered(l: Seq<u16>, y: int, prev: Seq<u64>, after: Seq<u64>, v: u64)
    requires
        0 <= y < 64,
        forall|x: int, p: u64|
            0 < x < 64 && 0 < p < 64 ==> (#[trigger] axis_owner::bit(prev[x], p) <==> p < y
                && tips::candidate(l, true, x, p as int)),
        forall|x: int|
            0 < x < 64 && y > 0 ==> (#[trigger] axis_owner::bit(v, x as u64) <==> tips::candidate(
                l,
                true,
                x,
                y,
            )),
        forall|x: int, p: u64|
            0 < x < 64 && 0 < p < 64 ==> (#[trigger] axis_owner::bit(after[x], p)
                <==> axis_owner::bit(prev[x], p) || p == y && axis_owner::bit(v, x as u64)),
    ensures
        forall|x: int, p: u64|
            0 < x < 64 && 0 < p < 64 ==> (#[trigger] axis_owner::bit(after[x], p) <==> p <= y
                && tips::candidate(l, true, x, p as int)),
{
    assert forall|x: int, p: u64| 0 < x < 64 && 0 < p < 64 implies (#[trigger] axis_owner::bit(
        after[x],
        p,
    ) <==> p <= y && tips::candidate(l, true, x, p as int)) by {
        if p == y {
            assert(axis_owner::bit(v, x as u64) == tips::candidate(l, true, x, y));
        }
    }
}

// 重复行没有起弦事件；沿用上一行分段，不必再比较行内标签。
proof fn repeat(labels: &DenseLabels64, y: int, row: &[u16; 64], prev: &[u16; 64], base: u64)
    requires
        0 <= y < 64,
        row == &labels.rows@[y],
        y > 0 ==> prev == &labels.rows@[y - 1],
        y == 0 ==> forall|x: int| 0 <= x < 64 ==> #[trigger] prev@[x] == 0,
        proof::between_rows(row@, prev@, 0),
        y == 0 ==> base == 0,
        y > 0 ==> tips::boundary(labels@, false, y - 1, base),
    ensures
        tips::boundary(labels@, false, y, base),
        y > 0 ==> tips::starts(labels@, false, y, 0),
        forall|x: int| 0 <= x < 64 ==> !#[trigger] tips::changes(labels@, true, x, y),
        forall|x: int| 0 < x < 64 && y > 0 ==> !#[trigger] tips::candidate(labels@, true, x, y),
        y > 0 ==> labels@.subrange(64 * y, 64 * y + 64) == labels@.subrange(64 * y - 64, 64 * y),
{
    proof::label_layout(labels);
    same_row(row@, prev@, 0);
    if y > 0 {
        proof::label_row(labels, y);
        proof::label_row(labels, y - 1);
    }
    assert forall|x: int| 0 <= x < 64 implies !#[trigger] tips::changes(labels@, true, x, y) by {
        assert(row@[x] == prev@[x]);
    }
    assert forall|p: u64| p < 64 implies (#[trigger] axis_owner::bit(base, p) <==> tips::changes(
        labels@,
        false,
        y,
        p as int,
    )) by {
        if y == 0 {
            assert(!axis_owner::bit(0, p)) by (bit_vector)
                requires
                    p < 64,
            ;
        } else {
            assert(axis_owner::bit(base, p) == tips::changes(labels@, false, y - 1, p as int));
            assert(row@[p as int] == prev@[p as int]);
            if p > 0 {
                assert(row@[p as int - 1] == prev@[p as int - 1]);
            }
        }
    }
    assert forall|x: int| 0 < x < 64 && y > 0 implies !#[trigger] tips::candidate(
        labels@,
        true,
        x,
        y,
    ) by {
        assert(!tips::changes(labels@, true, x - 1, y));
        assert(!tips::changes(labels@, true, x, y));
    }
    if y > 0 {
        assert forall|p: u64| 0 < p < 64 implies (#[trigger] axis_owner::bit(0, p)
            <==> tips::candidate(labels@, false, y, p as int)) by {
            assert(!axis_owner::bit(0, p)) by (bit_vector)
                requires
                    p < 64,
            ;
            assert(axis_owner::bit(base, p) == tips::changes(labels@, false, y - 1, p as int));
            assert(axis_owner::bit(base, p) == tips::changes(labels@, false, y, p as int));
        }
    }
}

pub(super) fn masks(
    labels: &DenseLabels64,
    rows: &mut [u64; 64],
    cols: &mut [u64; 64],
    hs: &mut [u64; 64],
    vs: &mut [u64; 64],
) -> (dirty: u64)
    requires
        forall|x: int| 0 <= x < 64 ==> #[trigger] old(cols)@[x] == 0,
        forall|x: int| 0 <= x < 64 ==> #[trigger] old(vs)@[x] == 0,
    ensures
        labels@.len() == 4096,
        forall|i: int| 0 < i < 64 ==> tips::starts(labels@, false, i, #[trigger] final(hs)@[i]),
        forall|i: int| 0 < i < 64 ==> tips::starts(labels@, true, i, #[trigger] final(vs)@[i]),
        forall|i: int|
            0 <= i < 64 ==> tips::boundary(labels@, false, i, #[trigger] final(rows)@[i]),
        forall|i: int| 0 <= i < 64 ==> tips::boundary(labels@, true, i, #[trigger] final(cols)@[i]),
        forall|i: u64|
            0 < i < 64 && !#[trigger] axis_owner::bit(dirty, i) ==> labels@.subrange(
                64 * i,
                64 * i + 64,
            ) == labels@.subrange(64 * i - 64, 64 * i),
{
    let mut y = 0usize;
    let mut marked = 0u64;
    let empty = [0u16;64];
    proof {
        proof::label_layout(labels);
        assert forall|p: u64| p < 64 implies !#[trigger] axis_owner::bit(0, p) by {
            assert(!axis_owner::bit(0, p)) by (bit_vector);
        }
    }
    while y < 64
        invariant
            y <= 64,
            labels@.len() == 4096,
            forall|i: int, x: int|
                0 <= i < 64 && 0 <= x < 64 ==> #[trigger] labels.rows@[i]@[x] == labels@[i * 64
                    + x],
            forall|i: int| 0 <= i < 64 ==> #[trigger] empty@[i] == 0,
            forall|i: int| 0 < i < y ==> tips::starts(labels@, false, i, #[trigger] hs@[i]),
            forall|x: int, p: u64|
                0 < x < 64 && 0 < p < 64 ==> (#[trigger] axis_owner::bit(vs@[x], p) <==> p < y
                    && tips::candidate(labels@, true, x, p as int)),
            forall|i: int| 0 <= i < y ==> tips::boundary(labels@, false, i, #[trigger] rows@[i]),
            forall|x: int, p: u64|
                0 <= x < 64 && p < 64 ==> (#[trigger] axis_owner::bit(cols@[x], p) <==> p < y
                    && tips::changes(labels@, true, x, p as int)),
            forall|i: u64|
                0 < i < y && !#[trigger] axis_owner::bit(marked, i) ==> labels@.subrange(
                    64 * i,
                    64 * i + 64,
                ) == labels@.subrange(64 * i - 64, 64 * i),
        decreases 64 - y,
    {
        let row = &labels.rows[y];
        let prev = if y == 0 {
            &empty
        } else {
            &labels.rows[y - 1]
        };
        let delta = row_changes(row, prev);
        let prev_breaks = if y > 0 {
            rows[y - 1]
        } else {
            0
        };
        if delta == 0 {
            proof {
                repeat(labels, y as int, row, prev, prev_breaks);
                assert forall|x: int, p: u64| 0 <= x < 64 && p < 64 implies (
                #[trigger] axis_owner::bit(cols@[x], p) <==> p <= y && tips::changes(
                    labels@,
                    true,
                    x,
                    p as int,
                )) by {
                    if p == y {
                        assert(!tips::changes(labels@, true, x, y as int));
                    }
                }
                assert forall|x: int, p: u64| 0 < x < 64 && 0 < p < 64 implies (
                #[trigger] axis_owner::bit(vs@[x], p) <==> p <= y && tips::candidate(
                    labels@,
                    true,
                    x,
                    p as int,
                )) by {
                    if p == y {
                        assert(!tips::candidate(labels@, true, x, y as int));
                    }
                }
            }
            rows[y] = prev_breaks;
            hs[y] = 0;
            y += 1;
            continue;
        }
        let breaks = row_boundaries(row);
        let start = if row[0] != 0 {
            1u64
        } else {
            0u64
        };
        let full = breaks | start;
        rows[y] = full;
        proof {
            boundary_bits(labels, y as int, row, prev, delta, breaks, start, full);
        }
        let occ = row_changes(row, &empty);
        let h = (full ^ prev_breaks) & !delta & occ & !1u64;
        let v = (delta ^ (delta << 1)) & !full & occ & !1u64;
        proof {
            assert forall|x: u64| x < 64 implies (#[trigger] axis_owner::bit(occ, x) <==> labels@[64
                * y + x] != 0) by {
                assert(axis_owner::bit(occ, x) == (row@[x as int] != empty@[x as int]));
            }
            candidate_bits(labels, y as int, full, prev_breaks, delta, occ, h, v);
        }
        hs[y] = h;
        let ghost prior = vs@;
        scatter(vs, v, y as u64);
        proof {
            scattered(labels@, y as int, prior, vs@, v);
        }
        let ghost before = cols@;
        {
            let new = marked | (1u64 << y);
            proof {
                let k = y as u64;
                assert forall|p: u64| p < 64 implies (#[trigger] axis_owner::bit(new, p) <==> p == k
                    || axis_owner::bit(marked, p)) by {
                    assert(axis_owner::bit(new, p) <==> p == k || axis_owner::bit(marked, p))
                        by (bit_vector)
                        requires
                            k < 64,
                            p < 64,
                            new == marked | (1u64 << k),
                    ;
                }
            }
            marked = new;
            scatter(cols, delta, y as u64);
        }
        proof {
            progression(labels@, y as int, before, cols@, delta);
        }
        y += 1;
    }
    marked
}

} // verus!
#[cfg(verus_only)]
verus! {

#[cfg(reject_axis_row_label)]
fn reject_axis_row_label(l: &DenseLabels64)
    requires
        l@[63] != l@[62],
{
    let mut rows = [0u64;64];
    let mut cols = [0u64;64];
    let mut h = [0u64;64];
    let mut v = [0u64;64];
    masks(l, &mut rows, &mut cols, &mut h, &mut v);
    assert(!axis_owner::bit(rows@[0], 63));
}

#[cfg(reject_axis_column_overlap)]
fn reject_axis_column_overlap(l: &DenseLabels64)
    requires
        l@[4095] != l@[4031],
{
    let mut rows = [0u64;64];
    let mut cols = [0u64;64];
    let mut h = [0u64;64];
    let mut v = [0u64;64];
    masks(l, &mut rows, &mut cols, &mut h, &mut v);
    assert(!axis_owner::bit(cols@[63], 63));
}

} // verus!
#[cfg(test)]
mod tests {
    use super::*;
    use crate::optimal::SparseOptimalScratch64;
    use crate::optimal::types::ValuedChord;
    use core::num::NonZeroU16;

    // 独立逐格查找两侧值恒等的非零段，直接数端点的同色象限。
    fn reference<const H: bool>(labels: &DenseLabels64) -> Vec<ValuedChord> {
        let mut result = Vec::new();
        for line in 1..EDGE {
            let pair = |i: usize| {
                if H {
                    (labels.rows[line - 1][i], labels.rows[line][i])
                } else {
                    (labels.rows[i][line - 1], labels.rows[i][line])
                }
            };
            let mut start = 0;
            while start < EDGE {
                let (a, b) = pair(start);
                if a == 0 || a != b {
                    start += 1;
                    continue;
                }
                let mut end = start + 1;
                while end < EDGE && pair(end) == (a, a) {
                    end += 1;
                }
                let corner = |i| {
                    let (left, right) = pair(i);
                    (left == a) ^ (right == a)
                };
                if start > 0 && end < EDGE && corner(start - 1) && corner(end) {
                    result.push(ValuedChord::on_axis::<H>(
                        line as u8,
                        start as u8,
                        end as u8,
                        a,
                    ));
                }
                start = end;
            }
        }
        result
    }

    // 逐对几何判交，再从每个横弦独立寻找一条增广路。
    fn reference_count(h: &[ValuedChord], v: &[ValuedChord]) -> usize {
        fn augment(i: usize, adj: &[Vec<usize>], mates: &mut [usize], seen: &mut [bool]) -> bool {
            for &j in &adj[i] {
                if seen[j] {
                    continue;
                }
                seen[j] = true;
                if mates[j] == usize::MAX || augment(mates[j], adj, mates, seen) {
                    mates[j] = i;
                    return true;
                }
            }
            false
        }
        let adj: Vec<Vec<usize>> = h
            .iter()
            .map(|a| {
                v.iter()
                    .enumerate()
                    .filter_map(|(i, b)| {
                        ((a.chord.x1..=a.chord.x2).contains(&b.chord.x1)
                            && (b.chord.y1..=b.chord.y2).contains(&a.chord.y1))
                        .then_some(i)
                    })
                    .collect()
            })
            .collect();
        let mut mates = vec![usize::MAX; v.len()];
        let mut seen = vec![false; v.len()];
        let mut n = h.len() + v.len();
        for i in 0..h.len() {
            seen.fill(false);
            n -= usize::from(augment(i, &adj, &mut mates, &mut seen));
        }
        n
    }
    fn check(s: &SparseOptimalScratch64, h: &[ValuedChord], v: &[ValuedChord], expected: usize) {
        assert_eq!(s.chord_groups.horizontal.as_slice(), h);
        assert_eq!(s.chord_groups.vertical.as_slice(), v);
        assert_eq!(
            s.matching.selected_horizontal().len() + s.matching.selected_vertical().len(),
            expected
        );
    }

    #[test]
    fn masks_match_cell_oracle_and_reference_selection_size() {
        let mut scratch = SparseOptimalScratch64::new();

        let mut leaves = Vec::new();
        let mut seed = 197u32;
        for colors in [1, 2, 9] {
            for threshold in [1, 32, 128, 227, 255] {
                for _ in 0..16 {
                    let mut labels = DenseLabels64::new();
                    leaves.clear();
                    for (v, row) in labels.rows.iter_mut().enumerate() {
                        for (u, cell) in row.iter_mut().enumerate() {
                            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                            if seed >> 24 < threshold {
                                let label = u16::MAX - ((seed >> 8) as u16 % colors);
                                *cell = label;
                                leaves.push(QuadLeaf64 {
                                    u: u as u8,
                                    v: v as u8,
                                    lod: 0,
                                    value: NonZeroU16::new(label).unwrap(),
                                });
                            }
                        }
                    }
                    let h = reference::<true>(&labels);
                    let v = reference::<false>(&labels);
                    let n = reference_count(&h, &v);
                    let expected = scratch.decompose_labels_borrowed(&labels).unwrap().to_vec();
                    check(&scratch, &h, &v, n);
                    leaves.reverse();
                    assert_eq!(scratch.decompose_borrowed(&leaves).unwrap(), expected);
                    check(&scratch, &h, &v, n);
                }
            }
        }
    }
}
