//! 从占用位或逐格标签构造行分段和两轴闭弦。行列格线的第 i 位对应坐标 i。

use super::{Chord, Chords, LeafRaster, Plane, QuadLeaf64, SIDE, Solver, Source, SparseQuadError};
use crate::geometry::{ShapeError, cell_range_mask, validate_square};

/// 行主序 64×64 切面。0 为背景，其余值是调用方的非零合并标签。
#[repr(C, align(64))]
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DenseLabels64 {
    rows: [[u16; SIDE]; SIDE],
}

impl Default for DenseLabels64 {
    fn default() -> Self {
        Self::new()
    }
}

impl DenseLabels64 {
    /// 创建全空切面，不分配堆内存。
    #[must_use]
    pub const fn new() -> Self {
        Self {
            rows: [[0; SIDE]; SIDE],
        }
    }

    /// 借用行主序标签。
    #[must_use]
    pub const fn rows(&self) -> &[[u16; SIDE]; SIDE] {
        &self.rows
    }

    /// 直接写入标签，任意 u16 组合均为合法切面。
    pub const fn rows_mut(&mut self) -> &mut [[u16; SIDE]; SIDE] {
        &mut self.rows
    }

    /// 清空标签，复用已有存储。
    pub fn clear(&mut self) {
        self.rows.fill([0; SIDE]);
    }

    // 单位叶子的重叠由目标格直接判定。混合 LOD 用一行一次的位运算检查整段。
    fn rasterize(&mut self, leaves: &[QuadLeaf64]) -> Result<(), SparseQuadError> {
        self.clear();
        if leaves.iter().all(|leaf| leaf.lod == 0) {
            for leaf in leaves {
                if (leaf.u | leaf.v) >= SIDE as u8 {
                    return Err(SparseQuadError::OutOfBounds);
                }
                let cell = &mut self.rows[usize::from(leaf.v)][usize::from(leaf.u)];
                if *cell != 0 {
                    return Err(SparseQuadError::Overlap);
                }
                *cell = leaf.value.get();
            }
            return Ok(());
        }
        let mut occupied = [0u64; SIDE];
        for leaf in leaves {
            let side = mark_square(leaf, &mut occupied)?;
            for y in leaf.v..leaf.v + side {
                let y = usize::from(y);
                self.rows[y][usize::from(leaf.u)..usize::from(leaf.u + side)]
                    .fill(leaf.value.get());
            }
        }
        Ok(())
    }
}

// 先在占用行中检查并标记整块，返回值保证两轴切片均有效。失败后丢弃本次占用图。
fn mark_square(leaf: &QuadLeaf64, rows: &mut Plane) -> Result<u8, SparseQuadError> {
    let side = validate_square(leaf.u, leaf.v, leaf.lod).map_err(|error| match error {
        ShapeError::LodOutOfRange => SparseQuadError::LodOutOfRange,
        ShapeError::Misaligned => SparseQuadError::Misaligned,
        ShapeError::OutOfBounds => SparseQuadError::OutOfBounds,
    })?;
    let mask = cell_range_mask(leaf.u, leaf.u + side);
    for row in &mut rows[usize::from(leaf.v)..usize::from(leaf.v + side)] {
        if *row & mask != 0 {
            return Err(SparseQuadError::Overlap);
        }
        *row |= mask;
    }
    Ok(side)
}

impl LeafRaster {
    /// 从单标签位图开始，首次遇到其他标签时改用完整标签图。
    /// 失败不交付任何表示，下次加载会重置所需的缓冲区。
    pub(super) fn load(&mut self, leaves: &[QuadLeaf64]) -> Result<Source<'_>, SparseQuadError> {
        self.rows.fill(0);
        self.columns.fill(0);
        let value = leaves.first().map_or(0, |leaf| leaf.value.get());
        for leaf in leaves {
            if leaf.value.get() != value {
                self.labels.rasterize(leaves)?;
                return Ok(Source::Dense(&self.labels));
            }
            if leaf.lod != 0 {
                let side = mark_square(leaf, &mut self.rows)?;
                let mask = cell_range_mask(leaf.v, leaf.v + side);
                for column in &mut self.columns[usize::from(leaf.u)..usize::from(leaf.u + side)] {
                    *column |= mask;
                }
                continue;
            }
            if (leaf.u | leaf.v) >= SIDE as u8 {
                return Err(SparseQuadError::OutOfBounds);
            }
            let row = &mut self.rows[usize::from(leaf.v)];
            let bit = 1u64 << leaf.u;
            if *row & bit != 0 {
                return Err(SparseQuadError::Overlap);
            }
            *row |= bit;
            self.columns[usize::from(leaf.u)] |= 1u64 << leaf.v;
        }
        Ok(Source::Single {
            rows: &self.rows,
            columns: &self.columns,
            value,
        })
    }
}

impl Solver {
    /// 覆盖两轴弦和全部行分段，保留切线掩码给随后的选线阶段重写。
    pub(super) fn extract(&mut self, source: Source<'_>) {
        match source {
            Source::Single { rows, columns, .. } => {
                binary_chords(rows, &mut self.horizontal);
                binary_chords(columns, &mut self.vertical);
                let mut previous = 0;
                self.layout.changed = 0;
                for (y, &bits) in rows.iter().enumerate() {
                    self.layout.breaks[y] = bits ^ (bits << 1);
                    self.layout.changed |= u64::from(previous != bits) << y;
                    previous = bits;
                }
            }
            Source::Dense(labels) => {
                let mut columns = [0; SIDE];
                self.layout.changed = 0;
                let mut prev = &[0u16; SIDE];
                let mut breaks = 0;
                for (y, row) in labels.rows.iter().enumerate() {
                    let mut delta = verus_std_ext::compare32(&row[..32], &prev[..32])
                        | (verus_std_ext::compare32(&row[32..], &prev[32..]) << 32);
                    if delta != 0 {
                        self.layout.changed |= 1 << y;
                        while delta != 0 {
                            columns[delta.trailing_zeros() as usize] |= 1 << y;
                            delta &= delta - 1;
                        }
                        // 位 0 按图外为背景处理。两次 32 路比较在 x=32 重合。
                        breaks = u64::from(row[0] != 0)
                            | (verus_std_ext::compare32(&row[1..33], &row[..32]) << 1)
                            | (verus_std_ext::compare32(&row[32..], &row[31..63]) << 32);
                    }
                    self.layout.breaks[y] = breaks;
                    prev = row;
                }
                labeled_chords::<true>(&self.layout.breaks, labels, &mut self.horizontal);
                labeled_chords::<false>(&columns, labels, &mut self.vertical);
            }
        }
    }
}

// 相邻两线的分段边界取并集，每两个相邻边界间两边标签分别恒定。
// 两端都恰有一侧换色，且段内两侧同色非空，恰好给出一条连接凹角的弦。
fn labeled_chords<const HORIZONTAL: bool>(
    breaks: &Plane,
    labels: &DenseLabels64,
    out: &mut Chords,
) {
    out.clear();
    for i in 1..SIDE {
        let (a, b) = (breaks[i - 1], breaks[i]);
        // 位 0 记录首格是否非空，因而零掩码必是整条空线，外边界不作弦端点。
        if a == 0 || b == 0 {
            continue;
        }
        let mut tips = (a ^ b) & !1;
        while tips != 0 {
            let start = tips.trailing_zeros() as usize;
            tips &= tips - 1;
            // 分两次移位，start=63 时后方没有内部格点。
            let after = (a | b) & ((u64::MAX << start) << 1);
            let end_bit = after.isolate_lowest_one();
            if tips & end_bit == 0 {
                continue;
            }
            let (left, right) = if HORIZONTAL {
                (labels.rows[i - 1][start], labels.rows[i][start])
            } else {
                (labels.rows[start][i - 1], labels.rows[start][i])
            };
            if left == right && left != 0 {
                out.push(Chord {
                    line: i as u8,
                    start: start as u8,
                    end: end_bit.trailing_zeros() as u8,
                });
                tips ^= end_bit;
            }
        }
    }
}

// 在公共连续段的左邻格检查凹角。加法进位恰好穿过整段 1，
// 右邻格也只有一侧占用的段才是弦。越过最右边界的进位自动丢弃。
fn binary_chords(plane: &Plane, out: &mut Chords) {
    out.clear();
    for i in 1..SIDE {
        let (a, b) = (plane[i - 1], plane[i]);
        let common = a & b;
        let diff = a ^ b;
        let starts = common & (diff << 1);
        let mut ends = common.wrapping_add(starts) & diff;
        while ends != 0 {
            let end = ends.trailing_zeros();
            let start = end - (common << (64 - end)).leading_ones();
            out.push(Chord {
                line: i as u8,
                start: start as u8,
                end: end as u8,
            });
            ends &= ends - 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::optimal::SparseOptimalScratch64;
    use crate::optimal::{matching, types::ValuedChord};
    use core::num::NonZeroU16;

    // 独立逐格查找两侧值恒等的非零段，直接数端点的同色象限。
    fn reference<const H: bool>(labels: &DenseLabels64) -> Vec<ValuedChord> {
        let mut result = Vec::new();
        for line in 1..SIDE {
            let pair = |i: usize| {
                if H {
                    (labels.rows[line - 1][i], labels.rows[line][i])
                } else {
                    (labels.rows[i][line - 1], labels.rows[i][line])
                }
            };
            let mut start = 0;
            while start < SIDE {
                let (a, b) = pair(start);
                if a == 0 || a != b {
                    start += 1;
                    continue;
                }
                let mut end = start + 1;
                while end < SIDE && pair(end) == (a, a) {
                    end += 1;
                }
                let corner = |i| {
                    let (left, right) = pair(i);
                    (left == a) ^ (right == a)
                };
                if start > 0 && end < SIDE && corner(start - 1) && corner(end) {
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

    fn check(solver: &Solver, h: &[ValuedChord], v: &[ValuedChord], expected: usize) {
        let horizontal = h.iter().map(|a| Chord {
            line: a.chord.y1,
            start: a.chord.x1,
            end: a.chord.x2,
        });
        let vertical = v.iter().map(|a| Chord {
            line: a.chord.x1,
            start: a.chord.y1,
            end: a.chord.y2,
        });
        assert!(solver.horizontal.iter().copied().eq(horizontal));
        assert!(solver.vertical.iter().copied().eq(vertical));
        assert_eq!(
            solver.matching.selected_horizontal().len() + solver.matching.selected_vertical().len(),
            expected
        );
    }

    #[test]
    fn masks_match_cell_oracle_and_reference_selection_size() {
        let mut scratch = SparseOptimalScratch64::new();
        let mut old = matching::MatchingScratch::new();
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
                    old.select_maximum_independent_set(&h, &v);
                    let n = old.selected_horizontal().len() + old.selected_vertical().len();
                    let expected = scratch.decompose_labels_borrowed(&labels).unwrap().to_vec();
                    check(&scratch.solver, &h, &v, n);
                    leaves.reverse();
                    assert_eq!(scratch.decompose_borrowed(&leaves).unwrap(), expected);
                    check(&scratch.solver, &h, &v, n);
                }
            }
        }
    }
}
