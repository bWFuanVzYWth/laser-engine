//! 矩形分解的公共类型。
use vstd::prelude::*;

verus! {

/// 左闭右开的 `u8` 范围，模仿 `core::ops::Range` 命名。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct RangeU8 {
    /// 起始坐标（含）。
    pub start: u8,
    /// 结束坐标（不含）。
    pub end: u8,
}

impl RangeU8 {
    /// 原样保存边界，不检查起止顺序；分解输出保证非空且终点不超过 64。
    #[must_use]
    pub const fn new(start: u8, end: u8) -> (result: Self)
        ensures
            result.start == start,
            result.end == end,
    {
        Self { start, end }
    }
}

#[cfg(verus_only)]
impl vstd::std_specs::convert::FromSpecImpl<RangeU8> for core::ops::Range<u8> {
    open spec fn obeys_from_spec() -> bool {
        true
    }

    open spec fn from_spec(r: RangeU8) -> Self {
        r.start..r.end
    }
}

impl From<RangeU8> for core::ops::Range<u8> {
    fn from(r: RangeU8) -> Self {
        r.start..r.end
    }
}

/// 分解结果矩形。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Rectangle {
    /// 矩形覆盖的像素值。
    pub value: u16,
    /// x 范围，左闭右开。
    pub x: RangeU8,
    /// y 范围，左闭右开。
    pub y: RangeU8,
}

/// 方向枚举。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(verus_only, derive(StructuralEq))]
pub enum Orientation {
    Horizontal,
    Vertical,
}

/// 有效 chord（矩形边片段），用于 chord 提取和匹配阶段。
///
/// 水平 chord 覆盖 `x1..x2`，垂直 chord 覆盖 `y1..y2`。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(verus_only, derive(StructuralEq))]
pub struct EffectiveChord {
    pub(crate) orientation: Orientation,
    pub(crate) x1: u8,
    pub(crate) y1: u8,
    pub(crate) x2: u8,
    pub(crate) y2: u8,
}

/// 有效前缀中的带标签 chord；填充槽可以为零，读取由生产者证明标签非零。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(verus_only, derive(StructuralEq))]
pub(crate) struct ValuedChord {
    pub(crate) value: u16,
    pub(crate) chord: EffectiveChord,
}

impl ValuedChord {
    #[inline]
    pub(crate) const fn on_axis<const HORIZONTAL: bool>(
        coordinate: u8,
        start: u8,
        end: u8,
        value: u16,
    ) -> (result: Self)
        ensures
            result.value == value,
            result.vertical() == !HORIZONTAL,
            result.line() == coordinate,
            result.start() == start,
            result.end() == end,
            if HORIZONTAL {
                result.chord.y1 == result.chord.y2
            } else {
                result.chord.x1 == result.chord.x2
            },
    {
        let chord = if HORIZONTAL {
            EffectiveChord {
                orientation: Orientation::Horizontal,
                x1: start,
                y1: coordinate,
                x2: end,
                y2: coordinate,
            }
        } else {
            EffectiveChord {
                orientation: Orientation::Vertical,
                x1: coordinate,
                y1: start,
                x2: coordinate,
                y2: end,
            }
        };
        Self { value, chord }
    }
}

/// 单行上的水平连续段，`x_start..x_end`。
#[derive(Clone, Copy, Default, Eq, PartialEq)]
#[cfg_attr(verus_only, derive(StructuralEq))]
pub struct Run {
    pub(crate) value: u16,
    pub(crate) x_start: u8,
    pub(crate) x_end: u8,
}

impl Run {
    pub(crate) const fn match_key(self) -> (result: u32)
        ensures
            result == (self.value as u32) | ((self.x_start as u32) << 16) | ((self.x_end as u32)
                << 24),
    {
        (self.value as u32) | ((self.x_start as u32) << 16) | ((self.x_end as u32) << 24)
    }
}

/// 向下延伸中的活跃矩形，`x_start..x_end`。
#[derive(Clone, Copy, Default, Eq, PartialEq)]
#[cfg_attr(verus_only, derive(StructuralEq))]
pub struct ActiveRect {
    pub(crate) value: u16,
    pub(crate) x_start: u8,
    pub(crate) x_end: u8,
    pub(crate) y_start: u8,
}

impl ActiveRect {
    pub(crate) const fn new(value: u16, x_start: u8, x_end: u8, y_start: u8) -> (result: Self)
        ensures
            result.value == value,
            result.x_start == x_start,
            result.x_end == x_end,
            result.y_start == y_start,
    {
        Self { value, x_start, x_end, y_start }
    }

    pub(crate) const fn match_key(self) -> (result: u32)
        ensures
            result == (self.value as u32) | ((self.x_start as u32) << 16) | ((self.x_end as u32)
                << 24),
    {
        (self.value as u32) | ((self.x_start as u32) << 16) | ((self.x_end as u32) << 24)
    }
}

} // verus!
#[cfg(verus_only)]
mod chords {
    //! 私有 chord 的坐标投影与有效形状；不保存像素图。
    use super::{Orientation, ValuedChord};
    use vstd::prelude::*;

    verus! {

impl ValuedChord {
    pub(crate) open spec fn vertical(&self) -> bool {
        self.chord.orientation is Vertical
    }

    pub(crate) open spec fn line(&self) -> int {
        if self.vertical() {
            self.chord.x1 as int
        } else {
            self.chord.y1 as int
        }
    }

    pub(crate) open spec fn start(&self) -> int {
        if self.vertical() {
            self.chord.y1 as int
        } else {
            self.chord.x1 as int
        }
    }

    pub(crate) open spec fn end(&self) -> int {
        if self.vertical() {
            self.chord.y2 as int
        } else {
            self.chord.x2 as int
        }
    }

    pub(crate) open spec fn id(&self) -> int {
        (if self.vertical() {
            262144int
        } else {
            0
        }) + 4096 * self.line() + 64 * self.start() + self.end()
    }
}

impl ValuedChord {
    pub(crate) open spec fn well_formed(&self, vertical: bool) -> bool {
        self.vertical() == vertical && self.value != 0 && 1 <= self.line() <= 63 && 1
            <= self.start() < self.end() <= 63 && if vertical {
            self.chord.x1 == self.chord.x2
        } else {
            self.chord.y1 == self.chord.y2
        }
    }
}

} // verus!
}
