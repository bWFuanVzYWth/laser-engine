//! 逻辑字节范围与元素范围的交接。设备绑定对齐、存储生命周期由后端负责。
use vstd::prelude::*;

verus! {

pub(crate) open spec fn fits(offset: u64, count: u32, stride: u64, limit: u64) -> bool {
    stride > 0 && offset + count * stride <= limit
}

#[inline(always)]
pub(crate) fn fits_bytes(offset: u64, count: u32, stride: u64, limit: u64) -> (ok: bool)
    ensures
        ok == fits(offset, count, stride, limit),
{
    let Some(bytes) = (count as u64).checked_mul(stride) else { return false };
    let Some(end) = offset.checked_add(bytes) else { return false };
    stride != 0 && end <= limit
}

#[inline(always)]
pub(crate) fn subrange(offset: u64, len: u32, stride: u64, start: u32, end: u32) -> (r: Option<
    (u64, u32),
>)
    requires
        fits(offset, len, stride, u64::MAX),
    ensures
        r.is_some() == (start <= end && end <= len),
        r matches Some((o, n)) ==> o == offset + start * stride && n == end - start && offset <= o
            && o + n * stride == offset + end * stride <= offset + len * stride,
{
    if end > len || start > end {
        return None;
    }
    proof {
        assert(start * stride <= end * stride <= len * stride) by (nonlinear_arith)
            requires
                start <= end <= len,
        ;
        assert(start * stride + (end - start) * stride == end * stride) by (nonlinear_arith);
    }
    Some((offset + start as u64 * stride, end - start))
}

#[inline(always)]
pub(crate) fn accepts(stride: usize, capacity: usize, bound: u32, slot: Option<u32>) -> (ok: bool)
    ensures
        ok == (stride > 0 && bound <= capacity && (slot.is_none() || slot == Some(1u32))),
{
    stride != 0 && bound as usize <= capacity && !matches!(slot, Some(n) if n != 1)
}

#[inline(always)]
pub(crate) fn groups(remaining: u32, width: u32) -> (g: u32)
    requires
        remaining > 0,
        1 <= width <= 1024,
    ensures
        1 <= g <= 65535,
        (g - 1) * width < remaining,
        g == 65535 || g * width >= remaining,
{
    let q = (remaining - 1) / width;
    proof {
        let n = remaining - 1;
        vstd::arithmetic::div_mod::lemma_fundamental_div_mod(n as int, width as int);
        assert(q * width == width * q) by (nonlinear_arith);
        if q >= 65535 {
            assert(65534 * width <= q * width) by (nonlinear_arith)
                requires
                    q >= 65535,
            ;
        } else {
            assert((q + 1) * width == q * width + width) by (nonlinear_arith);
        }
    }
    if q >= 65535 {
        65535
    } else {
        q + 1
    }
}

} // verus!
