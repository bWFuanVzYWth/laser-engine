//! 节点 payload 的批量比较和均匀叶折叠。
use std::simd::Simd;
use verus_std_ext::simd_ops;

use crate::layout::NODE_FANOUT;

use vstd::prelude::*;

verus! {

const LANES_8: usize = 8;

type U32x8 = Simd<u32, LANES_8>;

#[inline(always)]
const fn load8(values: &[u32; 64], offset: usize) -> (result: U32x8)
    requires
        offset <= 56,
    ensures
        verus_std_ext::view32(result) == values@.subrange(offset as int, offset as int + 8),
    no_unwind
{
    let lanes = U32x8::from_array(
        [
            values[offset],
            values[offset + 1],
            values[offset + 2],
            values[offset + 3],
            values[offset + 4],
            values[offset + 5],
            values[offset + 6],
            values[offset + 7],
        ],
    );
    proof {
        assert(verus_std_ext::view32(lanes) =~= values@.subrange(offset as int, offset as int + 8));
    }
    lanes
}

/// 完整比较原生 payload；四轮各处理两个 8-lane 向量，不提前结束。
#[must_use]
#[inline(always)]
pub fn equal_groups64(a: &[u32; 64], b: &[u32; 64]) -> (result: bool)
    ensures
        result <==> a@ == b@,
    no_unwind
{
    let mut same = true;
    let mut part = 0;
    while part < 4
        invariant
            part <= 4,
            same == proof::equal_range(a@, b@, 0, (part * 16) as int),
        decreases 4 - part,
    {
        let offset = part * 16;
        let a0 = load8(a, offset);
        let b0 = load8(b, offset);
        let a1 = load8(a, offset + 8);
        let b1 = load8(b, offset + 8);
        let lower = simd_ops::equal8(a0, b0);
        let upper = simd_ops::equal8(a1, b1);
        proof {
            proof::lane_equality(
                a@,
                b@,
                offset as int,
                verus_std_ext::view32(a0),
                verus_std_ext::view32(b0),
            );
            proof::lane_equality(
                a@,
                b@,
                offset as int + 8,
                verus_std_ext::view32(a1),
                verus_std_ext::view32(b1),
            );
            proof::equal_step(a@, b@, part as nat);
        }
        same &= lower;
        same &= upper;
        part += 1;
    }
    proof {
        if same {
            assert(a@ =~= b@);
        }
    }
    same
}

/// 恰好 64 个叶值全部相同时返回该值。
#[must_use]
pub fn fold_leaf_slice(values: &[u32]) -> (result: Option<u32>)
    ensures
        result == if values@.len() == 64 {
            proof::uniform(values@)
        } else {
            None
        },
    no_unwind
{
    if values.len() != NODE_FANOUT {
        return None;
    }
    let first = values[0];
    if values[NODE_FANOUT - 1] != first {
        return None;
    }
    uniform_values(values)
}

/// 非空切片的所有值相同时返回该值。
#[must_use]
pub fn uniform_values(values: &[u32]) -> (result: Option<u32>)
    ensures
        result == proof::uniform(values@),
    no_unwind
{
    if values.is_empty() {
        return None;
    }
    let first = values[0];
    let first_lanes = U32x8::splat(first);
    let (chunks, _) = values.as_chunks::<LANES_8>();
    let mut part = 0usize;
    while part < chunks.len()
        invariant
            values@.len() > 0,
            first == values@[0],
            part <= chunks@.len(),
            chunks@.len() == values@.len() / 8,
            forall|i: int, j: int|
                0 <= i < chunks@.len() && 0 <= j < 8 ==> #[trigger] chunks@[i]@[j] == values@[i * 8
                    + j],
            forall|i: int| 0 <= i < part * 8 ==> #[trigger] values@[i] == first,
            verus_std_ext::view32(first_lanes) == Seq::new(8, |i: int| first),
        decreases chunks@.len() - part,
    {
        let lanes = U32x8::from_array(chunks[part]);
        if !simd_ops::equal8(lanes, first_lanes) {
            proof {
                proof::unequal_block(values@, chunks@, part as int);
            }
            return None;
        }
        part += 1;
        proof {
            assert(verus_std_ext::view32(lanes) == chunks@[((part - 1) as int)]@);
            assert forall|j: int| 0 <= j < 8 implies #[trigger] chunks@[((part - 1) as int)]@[j]
                == first by {
                assert(verus_std_ext::view32(lanes)[j] == verus_std_ext::view32(first_lanes)[j]);
            }
            proof::block_step(values@, chunks@, ((part - 1) as int));
        }
    }
    let mut offset = part * LANES_8;
    while offset < values.len()
        invariant
            values@.len() > 0,
            first == values@[0],
            offset <= values@.len(),
            forall|i: int| 0 <= i < offset ==> #[trigger] values@[i] == first,
        decreases values@.len() - offset,
    {
        if values[offset] != first {
            return None;
        }
        offset += 1;
    }
    Some(first)
}

} // verus!
#[cfg(verus_only)]
pub(crate) mod proof {
    //! SIMD 分块折叠与完整切片同值谓词的连接。
    use vstd::prelude::*;
    verus! {

pub(super) open spec fn equal_range(a: Seq<u32>, b: Seq<u32>, start: int, end: int) -> bool {
    forall|i: int| start <= i < end ==> #[trigger] a[i] == b[i]
}

pub(super) proof fn lane_equality(
    a: Seq<u32>,
    b: Seq<u32>,
    start: int,
    left: Seq<u32>,
    right: Seq<u32>,
)
    requires
        a.len() == 64,
        b.len() == 64,
        0 <= start <= 56,
        left == a.subrange(start, start + 8),
        right == b.subrange(start, start + 8),
    ensures
        (forall|j: int| 0 <= j < 8 ==> #[trigger] left[j] == right[j]) <==> equal_range(
            a,
            b,
            start,
            start + 8,
        ),
{
    if forall|j: int| 0 <= j < 8 ==> #[trigger] left[j] == right[j] {
        assert forall|i: int| start <= i < start + 8 implies #[trigger] a[i] == b[i] by {
            assert(left[i - start] == right[i - start]);
        }
    }
    if equal_range(a, b, start, start + 8) {
        assert forall|j: int| 0 <= j < 8 implies #[trigger] left[j] == right[j] by {
            assert(a[start + j] == b[start + j]);
        }
    }
}

pub(super) proof fn equal_step(a: Seq<u32>, b: Seq<u32>, part: nat)
    requires
        a.len() == 64,
        b.len() == 64,
        part < 4,
    ensures
        equal_range(a, b, 0, ((part + 1) * 16) as int) <==> equal_range(a, b, 0, (part * 16) as int)
            && equal_range(a, b, (part * 16) as int, (part * 16 + 8) as int) && equal_range(
            a,
            b,
            (part * 16 + 8) as int,
            ((part + 1) * 16) as int,
        ),
{
    let base = (part * 16) as int;
    let end = ((part + 1) * 16) as int;
    if equal_range(a, b, 0, base) && equal_range(a, b, base, base + 8) && equal_range(
        a,
        b,
        base + 8,
        end,
    ) {
        assert forall|i: int| 0 <= i < end implies #[trigger] a[i] == b[i] by {
            if i < base {
                assert(a[i] == b[i]);
            } else if i < base + 8 {
                assert(a[i] == b[i]);
            } else {
                assert(a[i] == b[i]);
            }
        }
    }
}

pub open spec fn uniform(values: Seq<u32>) -> Option<u32> {
    if values.len() > 0 && forall|i: int|
        0 <= i < values.len() ==> #[trigger] values[i] == values[0] {
        Some(values[0])
    } else {
        None
    }
}

pub proof fn unequal_block(values: Seq<u32>, chunks: Seq<[u32; 8]>, part: int)
    requires
        values.len() > 0,
        0 <= part < chunks.len(),
        forall|i: int, j: int|
            0 <= i < chunks.len() && 0 <= j < 8 ==> #[trigger] chunks[i]@[j] == values[i * 8 + j],
        !forall|j: int| 0 <= j < 8 ==> #[trigger] chunks[part]@[j] == values[0],
        chunks.len() == values.len() / 8,
    ensures
        uniform(values) is None,
{
    let j = choose|j: int| 0 <= j < 8 && chunks[part]@[j] != values[0];
    assert(values[part * 8 + j] != values[0]);
}

pub proof fn block_step(values: Seq<u32>, chunks: Seq<[u32; 8]>, part: int)
    requires
        values.len() > 0,
        0 <= part < chunks.len(),
        forall|i: int, j: int|
            0 <= i < chunks.len() && 0 <= j < 8 ==> #[trigger] chunks[i]@[j] == values[i * 8 + j],
        forall|i: int| 0 <= i < part * 8 ==> #[trigger] values[i] == values[0],
        forall|j: int| 0 <= j < 8 ==> #[trigger] chunks[part]@[j] == values[0],
    ensures
        forall|i: int| 0 <= i < (part + 1) * 8 ==> #[trigger] values[i] == values[0],
{
    assert forall|i: int| 0 <= i < (part + 1) * 8 implies #[trigger] values[i] == values[0] by {
        if i >= part * 8 {
            assert(chunks[part]@[i - part * 8] == values[i]);
        }
    }
}

} // verus!
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uniform_values_accepts_full_node() {
        assert_eq!(uniform_values(&[5u32; NODE_FANOUT]), Some(5));
    }

    #[test]
    fn fold_leaf_slice_rejects_mixed_values() {
        let mut values = [1; NODE_FANOUT];
        values[3] = 2;

        assert_eq!(fold_leaf_slice(&values), None);
    }

    #[test]
    fn uniform_values_rejects_non_uniform_tail() {
        let mut values = [7u32; 17];
        values[16] = 8;

        assert_eq!(uniform_values(&values), None);
    }
}
