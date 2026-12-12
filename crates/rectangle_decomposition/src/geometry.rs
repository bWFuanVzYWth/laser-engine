//! 固定网格的叶子形状与位区间；不依赖标签、分区或匹配策略。
use vstd::prelude::*;

#[cfg(verus_only)]
pub(crate) use proof::{cell_bits, coord_bits, dyadic_side, shape_checked, side};

verus! {

/// 单叶子的形状失败；重叠由持有整组叶子的上层检查。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ShapeError {
    LodOutOfRange,
    Misaligned,
    OutOfBounds,
}

/// 检查 dyadic 正方形并返回边长；错误顺序为 LOD、对齐、边界。
/// 任意三个 `u8` 都是可校验输入，不改变输入或检查跨叶子的重叠。
pub(crate) fn validate_square(u: u8, v: u8, lod: u8) -> (result: Result<u8, ShapeError>)
    ensures
        proof::shape_checked(u, v, lod, result),
{
    if lod > 6 {
        return Err(ShapeError::LodOutOfRange);
    }
    let size = quad_size(lod);
    let mask = size - 1;
    if (u & mask) != 0 || (v & mask) != 0 {
        return Err(ShapeError::Misaligned);
    }
    if u16::from(u) + u16::from(size) > 64 || u16::from(v) + u16::from(size) > 64 {
        return Err(ShapeError::OutOfBounds);
    }
    Ok(size)
}

const fn quad_size(lod: u8) -> (size: u8)
    requires
        lod <= 6,
    ensures
        size == proof::side(lod),
        proof::dyadic_side(size),
{
    1u8 << lod
}

#[cfg(verus_only)]
/// 坐标 `start..=end` 对应的 128-bit 位集；倒置范围为空，合法坐标为 `0..=64`。
#[inline]
pub(crate) const fn coord_between_mask(start: u8, end: u8) -> (mask: u128)
    requires
        start <= 64,
        end <= 64,
    ensures
        proof::coord_bits(start, end, mask),
{
    if start > end {
        return 0;
    }
    let len = (end - start) as u32 + 1;
    ((1u128 << len) - 1) << (start as u32)
}

/// 单元 `start..end` 对应的 64-bit 位集；空或倒置范围为空，合法边界为 `0..=64`。
#[inline]
pub(crate) const fn cell_range_mask(start: u8, end: u8) -> (mask: u64)
    requires
        start <= 64,
        end <= 64,
    ensures
        proof::cell_bits(start, end, mask),
{
    if start >= end {
        return 0;
    }
    let start_mask = u64::MAX << (start as u32);
    let end_mask = if end >= 64 {
        u64::MAX
    } else {
        (1u64 << (end as u32)) - 1
    };
    start_mask & end_mask
}

broadcast use {
    proof::aligned_mask,
    proof::cell_interval,
    proof::coord_interval,
    proof::positive_u64_shift,
    proof::positive_u128_shift,
    proof::side_shift,
};

} // verus!
#[cfg(verus_only)]
mod proof {
    //! 同源几何核的数学形状和位集合对应；不引入外部假设。

    use super::*;

    verus! {

pub(crate) open spec fn side(lod: u8) -> u8 {
    if lod == 0 {
        1
    } else if lod == 1 {
        2
    } else if lod == 2 {
        4
    } else if lod == 3 {
        8
    } else if lod == 4 {
        16
    } else if lod == 5 {
        32
    } else {
        64
    }
}

pub(crate) open spec fn dyadic_side(size: u8) -> bool {
    size == 1 || size == 2 || size == 4 || size == 8 || size == 16 || size == 32 || size == 64
}

pub(crate) open spec fn shape_checked(
    u: u8,
    v: u8,
    lod: u8,
    result: Result<u8, ShapeError>,
) -> bool {
    let size = side(lod);
    let aligned = u % size == 0 && v % size == 0;
    let inside = u as nat + size as nat <= 64 && v as nat + size as nat <= 64;
    match result {
        Ok(actual) => lod <= 6 && aligned && inside && actual == size,
        Err(ShapeError::LodOutOfRange) => lod > 6,
        Err(ShapeError::Misaligned) => lod <= 6 && !aligned,
        Err(ShapeError::OutOfBounds) => lod <= 6 && aligned && !inside,
    }
}

pub(super) broadcast proof fn side_shift(lod: u8)
    requires
        lod <= 6,
    ensures
        (#[trigger] (1u8 << lod)) == side(lod),
        dyadic_side(1u8 << lod),
{
    assert((1u8 << lod) == if lod == 0 {
        1u8
    } else if lod == 1 {
        2u8
    } else if lod == 2 {
        4u8
    } else if lod == 3 {
        8u8
    } else if lod == 4 {
        16u8
    } else if lod == 5 {
        32u8
    } else {
        64u8
    }) by (bit_vector)
        requires
            lod <= 6,
    ;
}

pub(super) broadcast proof fn aligned_mask(value: u8, size: u8)
    requires
        dyadic_side(size),
    ensures
        ((#[trigger] (value & ((size - 1) as u8))) == 0) == (value % size == 0),
{
    assert(size == 1 || size == 2 || size == 4 || size == 8 || size == 16 || size == 32 || size
        == 64);
    assert(((value & ((size - 1) as u8)) == 0) == (value % size == 0)) by (bit_vector)
        requires
            size == 1 || size == 2 || size == 4 || size == 8 || size == 16 || size == 32 || size
                == 64,
    ;
}

pub(crate) open spec fn cell_bits(start: u8, end: u8, mask: u64) -> bool {
    forall|bit: u8|
        #![auto]
        bit < 64 ==> ((mask >> bit) & 1) == if start <= bit && bit < end {
            1u64
        } else {
            0u64
        }
}

pub(super) broadcast proof fn cell_interval(start: u8, end: u8, mask: u64)
    requires
        start <= 64,
        end <= 64,
        mask == if start >= end {
            0
        } else {
            (u64::MAX << (start as u32)) & if end >= 64 {
                u64::MAX
            } else {
                ((1u64 << (end as u32)) - 1) as u64
            }
        },
    ensures
        #[trigger] cell_bits(start, end, mask),
{
    assert forall|bit: u8| #![auto] bit < 64 implies ((mask >> bit) & 1) == if start <= bit && bit
        < end {
        1u64
    } else {
        0u64
    } by {
        assert(((mask >> bit) & 1) == if start <= bit && bit < end {
            1u64
        } else {
            0u64
        }) by (bit_vector)
            requires
                start <= 64,
                end <= 64,
                bit < 64,
                mask == if start >= end {
                    0
                } else {
                    (u64::MAX << (start as u32)) & if end >= 64 {
                        u64::MAX
                    } else {
                        ((1u64 << (end as u32)) - 1) as u64
                    }
                },
        ;
    }
}

pub(crate) open spec fn coord_bits(start: u8, end: u8, mask: u128) -> bool {
    forall|bit: u8|
        #![auto]
        bit < 128 ==> ((mask >> bit) & 1) == if start <= bit && bit <= end {
            1u128
        } else {
            0u128
        }
}

pub(super) broadcast proof fn coord_interval(start: u8, end: u8, mask: u128)
    requires
        start <= 64,
        end <= 64,
        mask == if start > end {
            0
        } else {
            (((1u128 << (((end - start) as u32 + 1) as u32)) - 1) as u128) << (start as u32)
        },
    ensures
        #[trigger] coord_bits(start, end, mask),
{
    assert forall|bit: u8| #![auto] bit < 128 implies ((mask >> bit) & 1) == if start <= bit && bit
        <= end {
        1u128
    } else {
        0u128
    } by {
        assert(((mask >> bit) & 1) == if start <= bit && bit <= end {
            1u128
        } else {
            0u128
        }) by (bit_vector)
            requires
                start <= 64,
                end <= 64,
                bit < 128,
                mask == if start > end {
                    0
                } else {
                    (((1u128 << (((end - start) as u32 + 1) as u32)) - 1) as u128) << (start as u32)
                },
        ;
    }
}

pub(super) broadcast proof fn positive_u64_shift(shift: u32)
    by (bit_vector)
    requires
        shift < 64,
    ensures
        (#[trigger] (1u64 << shift)) > 0,
{
}

pub(super) broadcast proof fn positive_u128_shift(shift: u32)
    by (bit_vector)
    requires
        shift < 128,
    ensures
        (#[trigger] (1u128 << shift)) > 0,
{
}

} // verus!
}
