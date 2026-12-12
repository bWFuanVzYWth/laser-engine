//! 按行边界扫描。相同终止行的矩形按原活动区间的起点递增交付。

use super::{
    Chord, EMPTY, FixedVec, Layout, MatchingScratch, Output, PackedRectangles64, RangeU8,
    Rectangle, SIDE, Scan, Source, SparseQuadError,
};
use crate::geometry::cell_range_mask;

impl Layout {
    /// 选中的闭弦两端都在 1..64。竖弦在同一列互不重叠，起止位置各翻转一次。
    pub(super) fn select(
        &mut self,
        horizontal: &[Chord],
        vertical: &[Chord],
        matching: &MatchingScratch,
    ) {
        self.blocked.fill(0);
        self.toggles.fill(0);
        for &id in matching.selected_horizontal() {
            let c = horizontal[usize::from(id)];
            self.blocked[usize::from(c.line)] |= cell_range_mask(c.start, c.end);
            self.changed |= 1 << c.line;
        }
        for &id in matching.selected_vertical() {
            let c = vertical[usize::from(id)];
            self.toggles[usize::from(c.start)] ^= 1 << c.line;
            self.toggles[usize::from(c.end)] ^= 1 << c.line;
            self.changed |= (1 << c.start) | (1 << c.end);
        }
    }
}

impl Source<'_> {
    fn label(self, y: usize, x: u8) -> u16 {
        match self {
            Source::Single { rows, value, .. } => {
                if rows[y] & (1 << x) != 0 {
                    value
                } else {
                    0
                }
            }
            Source::Dense(labels) => labels.rows()[y][usize::from(x)],
        }
    }
}

impl Scan<'_> {
    /// 清空并写入工作区，成功后只借出本次写入的矩形。
    pub(super) fn borrowed(self, output: &mut Output) -> Result<&[Rectangle], SparseQuadError> {
        output.clear();
        self.write(|r| {
            output.push(r);
            Ok(())
        })?;
        Ok(output.as_slice())
    }

    /// 从已清空的 packed 输出开始写入，跳过借用输出的中间存储。
    pub(super) fn packed(self, output: &mut PackedRectangles64) -> Result<usize, SparseQuadError> {
        self.write(|r| output.push(r))
    }

    /// 按确定顺序交付，首次错误立即停止。活动矩形保留起始行，交付时才确定结束行。
    pub(super) fn write(
        self,
        mut sink: impl FnMut(Rectangle) -> Result<(), SparseQuadError>,
    ) -> Result<usize, SparseQuadError> {
        let mut active = &mut FixedVec::<_, SIDE>::new(EMPTY);
        let mut next = &mut FixedVec::<_, SIDE>::new(EMPTY);
        let mut vertical = 0;
        let mut count = 0;
        let mut close = |mut r: Rectangle, end: u8| -> Result<(), SparseQuadError> {
            r.y.end = end;
            sink(r)?;
            count += 1;
            Ok(())
        };
        let mut rows = self.layout.changed;
        while rows != 0 {
            let y = rows.trailing_zeros() as usize;
            rows &= rows - 1;
            vertical ^= self.layout.toggles[y];
            let blocked = self.layout.blocked[y];
            let mut edges = self.layout.breaks[y] | vertical;
            let mut old = active.as_slice();
            next.clear();
            while edges != 0 {
                let start = edges.trailing_zeros() as u8;
                edges &= edges - 1;
                let end = edges.trailing_zeros() as u8;
                let value = self.source.label(y, start);
                if value == 0 {
                    continue;
                }
                // 两行的非空段都按起点严格递增。旧段的起点一旦被越过就不能再延续。
                let mut top = y as u8;
                let x = RangeU8::new(start, end);
                while let Some((&r, rest)) = old.split_first() {
                    if r.x.start > start {
                        break;
                    }
                    old = rest;
                    if r.x == x && r.value == value && blocked & cell_range_mask(start, end) == 0 {
                        top = r.y.start;
                        break;
                    }
                    close(r, y as u8)?;
                }
                next.push(Rectangle {
                    value,
                    x,
                    y: RangeU8::new(top, SIDE as u8),
                });
            }
            for &r in old {
                close(r, y as u8)?;
            }
            core::mem::swap(&mut active, &mut next);
        }
        for &r in active.as_slice() {
            close(r, SIDE as u8)?;
        }
        Ok(count)
    }
}
