//! 节点内的列、行、层到 Morton 子槽的映射。
use vstd::prelude::*;

verus! {

pub open spec fn coord(s: u8) -> u8 {
    (s & 1) | ((s >> 2) & 2)
}

/// first 为对齐起点，完整节点取零，半边长请求取所在八分体的首槽。
/// 轴 0、1、2 分别按 YZX、ZXY、XYZ 解释列、行、层。
#[inline(always)]
pub(crate) fn slot(first: u8, axis: u8, col: u8, row: u8, layer: u8) -> (s: u8)
    requires
        axis < 3,
        first < 64,
        first & 7 == 0,
        col < 4,
        row < 4,
        layer < 4,
        first != 0 ==> col < 2 && row < 2 && layer < 2,
    ensures
        s < 64,
        s & first == first,
        coord(s ^ first) == (if axis == 0 {
            layer
        } else if axis == 1 {
            row
        } else {
            col
        }),
        coord((s ^ first) >> 1) == (if axis == 0 {
            col
        } else if axis == 1 {
            layer
        } else {
            row
        }),
        coord((s ^ first) >> 2) == (if axis == 0 {
            row
        } else if axis == 1 {
            col
        } else {
            layer
        }),
        col < 2 && row < 2 && layer < 2 ==> s & 56 == first,
    no_unwind
{
    let (x, y, z) = if axis == 0 {
        (layer, col, row)
    } else if axis == 1 {
        (row, layer, col)
    } else {
        (col, row, layer)
    };
    let s = first | (x & 1) | ((x & 2) << 2) | ((y & 1) << 1) | ((y & 2) << 3) | ((z & 1) << 2) | ((
    z & 2) << 4);
    proof {
        assert(s < 64 && s & first == first && coord(s ^ first) == x && coord((s ^ first) >> 1) == y
            && coord((s ^ first) >> 2) == z && (x < 2 && y < 2 && z < 2 ==> s & 56 == first))
            by (bit_vector)
            requires
                first < 64,
                first & 7 == 0,
                x < 4,
                y < 4,
                z < 4,
                first != 0 ==> x < 2 && y < 2 && z < 2,
                s == first | (x & 1) | ((x & 2) << 2) | ((y & 1) << 1) | ((y & 2) << 3) | ((z & 1)
                    << 2) | ((z & 2) << 4),
        ;
    }
    s
}

} // verus!
