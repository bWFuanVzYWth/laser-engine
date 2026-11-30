//! 点到闭区间的距离，以及空间前缀下界。
use vstd::prelude::*;

verus! {

pub(crate) fn axis_gap(eye: i128, low: i128, high: i128) -> (distance: u128)
    requires
        low <= high,
        -0x4000_0000_0000_0000_0000_0000_0000_0000i128 <= low,
        high <= 0x4000_0000_0000_0000_0000_0000_0000_0000i128,
        i64::MIN <= eye <= i64::MAX,
    ensures
        distance == gap(eye as int, low as int, high as int),
{
    if eye < low {
        (low - eye) as u128
    } else if eye > high {
        (eye - high) as u128
    } else {
        0
    }
}

/// 距离可表示时精确累加。单轴超过 u64::MAX 时，仅这一轴的平方就已超出 u128。
#[inline(always)]
pub(crate) fn add_squared_gap(sum: u128, delta: u128) -> (total: u128)
    ensures
        total == if sum + delta * delta <= u128::MAX {
            sum + delta * delta
        } else {
            u128::MAX as int
        },
{
    if delta > u64::MAX as u128 {
        proof {
            assert(delta * delta > u128::MAX) by (nonlinear_arith)
                requires
                    delta > u64::MAX,
            ;
        }
        u128::MAX
    } else {
        let d = delta as u64 as u128;
        proof {
            assert(d * d <= u128::MAX) by (nonlinear_arith)
                requires
                    0 <= d <= u64::MAX,
            ;
        }
        sum.saturating_add(d * d)
    }
}

pub(crate) open spec fn gap(eye: int, low: int, high: int) -> int {
    if eye < low {
        low - eye
    } else if eye > high {
        eye - high
    } else {
        0
    }
}

/// 单位格的闭区间到观察点的距离在窗口两端之一达到最大。
#[inline(always)]
pub(crate) fn farthest_cell(first: i64, last: i64, eye: i64) -> (cell: i64)
    requires
        first <= last,
    ensures
        cell == first || cell == last,
        forall|x: int|
            first <= x <= last ==> #[trigger] gap(eye as int, x, x + 1) <= gap(
                eye as int,
                cell as int,
                cell as int + 1,
            ),
{
    if first as i128 + last as i128 + 1 >= 2 * eye as i128 {
        last
    } else {
        first
    }
}

/// 对所有嵌套前缀，各轴下界在下降时单调不减。
pub(crate) proof fn nested(eye: int, a: int, b: int, c: int, d: int)
    requires
        a <= b <= c <= d,
    ensures
        0 <= gap(eye, a, d) <= gap(eye, b, c),
{
}

/// 三轴平方距离之和保持此前缀下界。
pub(crate) proof fn lower_bound(ax: int, ay: int, az: int, bx: int, by: int, bz: int)
    requires
        0 <= ax <= bx,
        0 <= ay <= by,
        0 <= az <= bz,
    ensures
        ax * ax + ay * ay + az * az <= bx * bx + by * by + bz * bz,
{
    assert(ax * ax <= bx * bx) by (nonlinear_arith)
        requires
            0 <= ax <= bx,
    ;
    assert(ay * ay <= by * by) by (nonlinear_arith)
        requires
            0 <= ay <= by,
    ;
    assert(az * az <= bz * bz) by (nonlinear_arith)
        requires
            0 <= az <= bz,
    ;
}

} // verus!
