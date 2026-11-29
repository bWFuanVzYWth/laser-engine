//! 冲突图的闭段掩码与最终交替可达标记；调用链的几何、CSR 和 HK 不变量另证。
use crate::index::{copy, get_mut};

use vstd::prelude::*;

verus! {

/// 扫线产生的左、右顶点编号；按右顶点成组保存。
#[derive(Clone, Copy, Debug)]
pub struct SparseEdge {
    pub(crate) left: u16,
    pub(crate) right: u16,
}

/// 同一次扫描计算左度数与右组起点，再原位累加为 CSR offsets。
/// offsets 每项是左编号小于该槽号的源边数；right_starts 为对应右组的首条边。
/// 调用方提供已清零的 `左顶点数 + 1`、`右顶点数` 个槽，源边按右顶点成组。
#[inline]
pub(crate) fn build_csr_layout(edges: &[SparseEdge], offsets: &mut [u16], right_starts: &mut [u32])
    requires
        old(offsets)@.len() > 0,
        edges@.len() <= 3969,
        old(right_starts)@.len() <= 1953,
        proof::grouped_right(edges@),
        forall|i: int| 0 <= i < old(offsets)@.len() ==> old(offsets)@[i] == 0,
        forall|i: int| 0 <= i < old(right_starts)@.len() ==> old(right_starts)@[i] == 0,
        forall|i: int|
            0 <= i < edges@.len() ==> (#[trigger] edges@[i]).left as int + 1 < old(offsets)@.len(),
        forall|i: int|
            0 <= i < edges@.len() ==> (#[trigger] edges@[i]).right < old(right_starts)@.len(),
    ensures
        final(offsets)@.len() == old(offsets)@.len(),
        proof::offsets_match(edges@, final(offsets)@),
        proof::offsets_shape(edges@, final(offsets)@),
        proof::starts_match(edges@, final(right_starts)@, edges@.len() as int),
        final(right_starts)@.len() == old(right_starts)@.len(),
{
    let mut edge = 0;
    let mut previous_right = u16::MAX;
    while edge < edges.len()
        invariant
            proof::counted_prefix(edges@, offsets@, edge as int),
            offsets@.len() == old(offsets)@.len(),
            edges@.len() <= 3969,
            right_starts@.len() == old(right_starts)@.len(),
            right_starts@.len() <= 1953,
            proof::starts_match(edges@, right_starts@, edge as int),
            proof::grouped_right(edges@),
            edge == 0 ==> previous_right == u16::MAX,
            edge > 0 ==> previous_right == edges@[edge as int - 1].right,
            forall|i: int|
                0 <= i < edges@.len() ==> (#[trigger] edges@[i]).left as int + 1 < offsets@.len(),
            forall|i: int|
                0 <= i < edges@.len() ==> (#[trigger] edges@[i]).right < right_starts@.len(),
        decreases edges@.len() - edge,
    {
        let ghost before = offsets@;
        let ghost old_starts = right_starts@;
        let current = copy(edges, edge);
        let slot = usize::from(current.left) + 1;
        *get_mut(offsets, slot) += 1;
        let right = current.right;
        if right != previous_right {
            *get_mut(right_starts, usize::from(right)) = edge as u32;
            previous_right = right;
        }
        edge += 1;
        proof {
            proof::count_step(edges@, before, offsets@, ((edge - 1) as int), slot as int);
            proof::starts_step(edges@, old_starts, right_starts@, ((edge - 1) as int));
        }
    }
    proof {
        proof::prefix_start(edges@, offsets@);
    }
    let mut left = 1;
    while left < offsets.len()
        invariant
            proof::prefix_loop(edges@, offsets@, left as int),
            offsets@.len() == old(offsets)@.len(),
            edges@.len() <= 3969,
        decreases offsets@.len() - left,
    {
        let ghost before = offsets@;
        proof {
            proof::count_bound(edges@, edges@.len() as int, left as int);
        }
        let previous = copy(offsets, left - 1);
        *get_mut(offsets, left) += previous;
        left += 1;
        proof {
            proof::prefix_step(edges@, before, offsets@, ((left - 1) as int));
        }
    }
    proof {
        proof::offsets_complete(edges@, offsets@);
    }
}

/// 将同一右顶点的边散布到各左 CSR 桶；游标只前进，既有前缀和其它桶不被覆盖。
/// 调用方须按各桶剩余空间预留该源组的度数，并建立完整组排列覆盖所有源边一次。
#[inline]
pub(crate) fn scatter_group(
    edges: &[SparseEdge],
    right: u16,
    offsets: &[u16],
    cursors: &mut [u16],
    output: &mut [u16],
)
    requires
        proof::scatter_inputs(edges@, right, offsets@, old(cursors)@, old(output)@.len()),
    ensures
        proof::scatter_state(
            edges@,
            right,
            offsets@,
            old(cursors)@,
            old(output)@,
            final(cursors)@,
            final(output)@,
            edges@.len() as int,
        ),
{
    let mut edge = 0;
    while edge < edges.len()
        invariant
            proof::scatter_inputs(edges@, right, offsets@, old(cursors)@, old(output)@.len()),
            proof::scatter_state(
                edges@,
                right,
                offsets@,
                old(cursors)@,
                old(output)@,
                cursors@,
                output@,
                edge as int,
            ),
        decreases edges@.len() - edge,
    {
        let ghost before = cursors@;
        let ghost previous = output@;
        proof {
            proof::scatter_available(
                edges@,
                right,
                offsets@,
                old(cursors)@,
                old(output)@,
                cursors@,
                output@,
                edge as int,
            );
        }
        let current = copy(edges, edge);
        let left = usize::from(current.left);
        let slot = get_mut(cursors, left);
        debug_assert_eq!(current.right, right);
        debug_assert!(usize::from(*slot) < usize::from(copy(offsets, left + 1)));
        *get_mut(output, usize::from(*slot)) = current.right;
        *slot += 1;
        edge += 1;
        proof {
            proof::scatter_step(
                edges@,
                right,
                offsets@,
                old(cursors)@,
                old(output)@,
                before,
                previous,
                cursors@,
                output@,
                ((edge - 1) as int),
            );
        }
    }
}

/// 仅保留闭段 `[start,end]` 内的内部格点 `1..=63`；反向区间为空。
#[inline]
pub(crate) fn internal_mask(start: u8, end: u8) -> (result: u64)
    ensures
        proof::mask_matches(result, start, end),
{
    let first = if start < 1 {
        1
    } else {
        start
    };
    let last = if end > 63 {
        63
    } else {
        end
    };
    if first > last {
        proof {
            proof::empty_mask(start, end);
        }
        return 0;
    }
    let start_mask = u64::MAX << first;
    let end_mask = if last >= 63 {
        u64::MAX
    } else {
        let high = 1u64 << (last + 1);
        proof {
            proof::shift_positive((last + 1) as u8);
        }
        high - 1
    };
    let result = start_mask & end_mask;
    proof {
        proof::mask_complete(result, start, end, first, last);
    }
    result
}

/// 将 HK 的最终反向距离转为左侧选中、右侧排除标记。
/// `left_complete` 表示左侧已全部匹配，此时输出独立集为右侧全体。
/// 否则左侧空闲点或其匹配右点不可达时选中；右点不可达时排除。
/// 调用方须建立匹配编号域、数组长度及最终 BFS 的可达语义；本核只证明逐项转换。
#[inline]
pub(crate) fn mark_independent_set(
    pair_left: &[u16],
    right_distance: &[u16],
    left_complete: bool,
    selected_left: &mut [bool],
    excluded_right: &mut [bool],
)
    requires
        old(selected_left)@.len() == pair_left@.len(),
        old(excluded_right)@.len() == right_distance@.len(),
        proof::pair_indices(pair_left@, right_distance@.len()),
    ensures
        proof::marks_match(
            pair_left@,
            right_distance@,
            left_complete,
            final(selected_left)@,
            final(excluded_right)@,
        ),
{
    let right_distance = right_distance.split_at(excluded_right.len()).0;
    let pair_left = pair_left.split_at(selected_left.len()).0;
    let mut right = 0;
    while right < excluded_right.len()
        invariant
            excluded_right@.len() == right_distance@.len(),
            right <= excluded_right@.len(),
            forall|i: int|
                0 <= i < right ==> #[trigger] excluded_right@[i] == (!left_complete
                    && right_distance@[i] == u16::MAX),
        decreases excluded_right@.len() - right,
    {
        excluded_right[right] = !left_complete && right_distance[right] == u16::MAX;
        right += 1;
    }
    let mut left = 0;
    while left < selected_left.len()
        invariant
            selected_left@.len() == pair_left@.len(),
            excluded_right@.len() == right_distance@.len(),
            left <= selected_left@.len(),
            proof::pair_indices(pair_left@, right_distance@.len()),
            forall|i: int|
                0 <= i < excluded_right@.len() ==> #[trigger] excluded_right@[i] == (!left_complete
                    && right_distance@[i] == u16::MAX),
            forall|i: int|
                0 <= i < left ==> #[trigger] selected_left@[i] == (!left_complete && (pair_left@[i]
                    == u16::MAX || right_distance@[pair_left@[i] as int] == u16::MAX)),
        decreases selected_left@.len() - left,
    {
        let matched = pair_left[left];
        selected_left[left] = !left_complete && (matched == u16::MAX || right_distance[usize::from(
            matched,
        )] == u16::MAX);
        left += 1;
    }
}

} // verus!
#[cfg(verus_only)]
pub(crate) mod proof {
    //! 闭段位域及 HK 最终标记的精确语义；不假设图构建或增广正确。

    use super::SparseEdge;
    use vstd::prelude::*;

    verus! {

pub(crate) open spec fn count_below(edges: Seq<SparseEdge>, end: int, left: int) -> nat
    recommends
        0 <= end <= edges.len(),
    decreases end,
{
    if end <= 0 {
        0
    } else {
        count_below(edges, end - 1, left) + if edges[end - 1].left < left {
            1nat
        } else {
            0nat
        }
    }
}

pub(crate) open spec fn grouped_right(edges: Seq<SparseEdge>) -> bool {
    forall|i: int, j: int, k: int|
        #![auto]
        0 <= i < j < k < edges.len() && edges[i].right == edges[k].right ==> edges[j].right
            == edges[i].right
}

pub(crate) open spec fn starts_match(edges: Seq<SparseEdge>, starts: Seq<u32>, end: int) -> bool {
    0 <= end <= edges.len() && (forall|i: int|
        0 <= i < end ==> (#[trigger] edges[i]).right < starts.len() && 0
            <= starts[edges[i].right as int] <= i
            && edges[starts[edges[i].right as int] as int].right == edges[i].right) && (forall|
        right: int,
    |
        0 <= right < starts.len() && (forall|i: int|
            0 <= i < end ==> (#[trigger] edges[i]).right != right) ==> #[trigger] starts[right]
            == 0)
}

pub(crate) proof fn new_group_unseen(edges: Seq<SparseEdge>, end: int)
    requires
        grouped_right(edges),
        0 <= end < edges.len(),
        end == 0 || edges[end].right != edges[end - 1].right,
    ensures
        forall|i: int| 0 <= i < end ==> (#[trigger] edges[i]).right != edges[end].right,
{
    assert forall|i: int| 0 <= i < end implies (#[trigger] edges[i]).right != edges[end].right by {
        if edges[i].right == edges[end].right {
            assert(end > 0);
            assert(i < end - 1);
            assert(edges[end - 1].right == edges[i].right);
        }
    }
}

pub(crate) proof fn starts_step(edges: Seq<SparseEdge>, before: Seq<u32>, after: Seq<u32>, end: int)
    requires
        0 <= end < edges.len(),
        end <= 3969,
        before.len() <= 1953,
        edges[end].right < before.len(),
        starts_match(edges, before, end),
        grouped_right(edges),
        end == 0 || edges[end].right != edges[end - 1].right ==> after == before.update(
            edges[end].right as int,
            end as u32,
        ),
        end > 0 && edges[end].right == edges[end - 1].right ==> after == before,
    ensures
        starts_match(edges, after, end + 1),
{
    hide(grouped_right);
    if end == 0 || edges[end].right != edges[end - 1].right {
        new_group_unseen(edges, end);
    }
    assert forall|i: int| 0 <= i < end + 1 implies (#[trigger] edges[i]).right < after.len() && 0
        <= after[edges[i].right as int] <= i && edges[after[edges[i].right as int] as int].right
        == edges[i].right by {
        if end == 0 || edges[end].right != edges[end - 1].right {
            if i < end {
                assert(edges[i].right != edges[end].right);
            }
        }
    }
    assert forall|right: int|
        0 <= right < after.len() && (forall|i: int|
            0 <= i < end + 1 ==> (#[trigger] edges[i]).right
                != right) implies #[trigger] after[right] == 0 by {
        assert(right != edges[end].right);
    }
}

pub(crate) open spec fn counted_prefix(
    edges: Seq<SparseEdge>,
    offsets: Seq<u16>,
    end: int,
) -> bool {
    offsets.len() > 0 && 0 <= end <= edges.len() && offsets[0] == 0 && (forall|i: int|
        0 <= i < offsets.len() ==> #[trigger] offsets[i] <= end) && (forall|i: int|
        1 <= i < offsets.len() ==> #[trigger] offsets[i] as int == count_below(edges, end, i)
            - count_below(edges, end, i - 1))
}

pub(crate) open spec fn prefix_loop(edges: Seq<SparseEdge>, offsets: Seq<u16>, next: int) -> bool {
    offsets.len() > 0 && 1 <= next <= offsets.len() && (forall|i: int|
        0 <= i < next ==> #[trigger] offsets[i] == count_below(edges, edges.len() as int, i)) && (
    forall|i: int|
        next <= i < offsets.len() ==> #[trigger] offsets[i] as int == count_below(
            edges,
            edges.len() as int,
            i,
        ) - count_below(edges, edges.len() as int, i - 1))
}

pub(crate) open spec fn offsets_match(edges: Seq<SparseEdge>, offsets: Seq<u16>) -> bool {
    offsets.len() > 0 && forall|i: int|
        0 <= i < offsets.len() ==> #[trigger] offsets[i] == count_below(
            edges,
            edges.len() as int,
            i,
        )
}

pub(crate) open spec fn offsets_shape(edges: Seq<SparseEdge>, offsets: Seq<u16>) -> bool {
    offsets.len() > 0 && offsets[0] == 0 && offsets[offsets.len() as int - 1] == edges.len()
        && forall|i: int| 0 <= i < offsets.len() - 1 ==> #[trigger] offsets[i] <= offsets[i + 1]
}

pub(crate) proof fn count_monotone(edges: Seq<SparseEdge>, end: int, first: int, last: int)
    requires
        0 <= end <= edges.len(),
        first <= last,
    ensures
        count_below(edges, end, first) <= count_below(edges, end, last),
    decreases end,
{
    if end > 0 {
        count_monotone(edges, end - 1, first, last);
    }
}

pub(crate) proof fn count_all(edges: Seq<SparseEdge>, end: int, limit: int)
    requires
        0 <= end <= edges.len(),
        forall|i: int| 0 <= i < end ==> (#[trigger] edges[i]).left < limit,
    ensures
        count_below(edges, end, limit) == end,
    decreases end,
{
    if end > 0 {
        count_all(edges, end - 1, limit);
    }
}

pub(crate) proof fn offsets_complete(edges: Seq<SparseEdge>, offsets: Seq<u16>)
    requires
        offsets_match(edges, offsets),
        forall|i: int|
            0 <= i < edges.len() ==> (#[trigger] edges[i]).left as int + 1 < offsets.len(),
    ensures
        offsets_shape(edges, offsets),
{
    count_bound(edges, edges.len() as int, 0);
    count_all(edges, edges.len() as int, offsets.len() as int - 1);
    assert forall|i: int| 0 <= i < offsets.len() - 1 implies #[trigger] offsets[i] <= offsets[i
        + 1] by {
        count_monotone(edges, edges.len() as int, i, i + 1);
    }
}

pub(crate) proof fn count_bound(edges: Seq<SparseEdge>, end: int, left: int)
    requires
        0 <= end <= edges.len(),
    ensures
        count_below(edges, end, left) <= end,
        left <= 0 ==> count_below(edges, end, left) == 0,
    decreases end,
{
    if end > 0 {
        count_bound(edges, end - 1, left);
    }
}

pub(crate) proof fn count_step(
    edges: Seq<SparseEdge>,
    before: Seq<u16>,
    after: Seq<u16>,
    end: int,
    slot: int,
)
    requires
        counted_prefix(edges, before, end),
        end < edges.len(),
        slot == edges[end].left as int + 1,
        0 < slot < before.len(),
        after == before.update(slot, (before[slot] + 1) as u16),
        before[slot] < 65535,
    ensures
        counted_prefix(edges, after, end + 1),
{
    assert forall|i: int| 1 <= i < after.len() implies #[trigger] after[i] as int == count_below(
        edges,
        end + 1,
        i,
    ) - count_below(edges, end + 1, i - 1) by {
        reveal_with_fuel(count_below, 1);
    }
}

pub(crate) proof fn prefix_start(edges: Seq<SparseEdge>, offsets: Seq<u16>)
    requires
        counted_prefix(edges, offsets, edges.len() as int),
    ensures
        prefix_loop(edges, offsets, 1),
{
    count_bound(edges, edges.len() as int, 0);
}

pub(crate) proof fn prefix_step(
    edges: Seq<SparseEdge>,
    before: Seq<u16>,
    after: Seq<u16>,
    left: int,
)
    requires
        prefix_loop(edges, before, left),
        left < before.len(),
        after == before.update(left, (before[left] + before[left - 1]) as u16),
        before[left] + before[left - 1] <= 65535,
    ensures
        prefix_loop(edges, after, left + 1),
{
}

pub(crate) open spec fn equal_count(edges: Seq<SparseEdge>, end: int, left: int) -> int {
    count_below(edges, end, left + 1) - count_below(edges, end, left)
}

pub(crate) proof fn equal_count_monotone(edges: Seq<SparseEdge>, start: int, end: int, left: int)
    requires
        0 <= start <= end <= edges.len(),
    ensures
        equal_count(edges, start, left) <= equal_count(edges, end, left),
    decreases end - start,
{
    if end > start {
        equal_count_monotone(edges, start, end - 1, left);
    }
}

pub(crate) open spec fn scatter_inputs(
    edges: Seq<SparseEdge>,
    right: u16,
    offsets: Seq<u16>,
    cursors: Seq<u16>,
    length: nat,
) -> bool {
    offsets.len() == cursors.len() + 1 && offsets.len() > 0 && length <= 3969 && offsets[0] == 0
        && offsets[offsets.len() as int - 1] == length && (forall|i: int, j: int|
        0 <= i <= j < offsets.len() ==> #[trigger] offsets[i] <= #[trigger] offsets[j]) && (forall|
        i: int,
    |
        0 <= i < edges.len() ==> (#[trigger] edges[i]).left < cursors.len() && edges[i].right
            == right) && (forall|left: int|
        0 <= left < cursors.len() ==> offsets[left] <= #[trigger] cursors[left]
            && cursors[left] as int + equal_count(edges, edges.len() as int, left) <= offsets[left
            + 1])
}

pub(crate) open spec fn scatter_state(
    edges: Seq<SparseEdge>,
    right: u16,
    offsets: Seq<u16>,
    initial: Seq<u16>,
    original: Seq<u16>,
    cursors: Seq<u16>,
    output: Seq<u16>,
    end: int,
) -> bool {
    0 <= end <= edges.len() && cursors.len() == initial.len() && output.len() == original.len() && (
    forall|left: int|
        0 <= left < cursors.len() ==> #[trigger] cursors[left] as int == initial[left] as int
            + equal_count(edges, end, left)) && (forall|left: int, slot: int|
        0 <= left < cursors.len() && offsets[left] <= slot < offsets[left + 1]
            ==> #[trigger] output[slot] == if initial[left] <= slot < #[trigger] cursors[left] {
            right
        } else {
            original[slot]
        })
}

pub(crate) proof fn scatter_available(
    edges: Seq<SparseEdge>,
    right: u16,
    offsets: Seq<u16>,
    initial: Seq<u16>,
    original: Seq<u16>,
    cursors: Seq<u16>,
    output: Seq<u16>,
    end: int,
)
    requires
        scatter_inputs(edges, right, offsets, initial, original.len()),
        scatter_state(edges, right, offsets, initial, original, cursors, output, end),
        end < edges.len(),
    ensures
        offsets[edges[end].left as int] <= cursors[edges[end].left as int]
            < offsets[edges[end].left as int + 1] <= output.len(),
        cursors[edges[end].left as int] < 65535,
{
    let left = edges[end].left as int;
    equal_count_monotone(edges, 0, end, left);
    equal_count_monotone(edges, end + 1, edges.len() as int, left);
    assert(equal_count(edges, end + 1, left) == equal_count(edges, end, left) + 1);
}

pub(crate) proof fn scatter_step(
    edges: Seq<SparseEdge>,
    right: u16,
    offsets: Seq<u16>,
    initial: Seq<u16>,
    original: Seq<u16>,
    before: Seq<u16>,
    previous: Seq<u16>,
    after: Seq<u16>,
    output: Seq<u16>,
    end: int,
)
    requires
        scatter_inputs(edges, right, offsets, initial, original.len()),
        scatter_state(edges, right, offsets, initial, original, before, previous, end),
        end < edges.len(),
        after == before.update(edges[end].left as int, (before[edges[end].left as int] + 1) as u16),
        output == previous.update(before[edges[end].left as int] as int, edges[end].right),
        before[edges[end].left as int] < 65535,
    ensures
        scatter_state(edges, right, offsets, initial, original, after, output, end + 1),
{
    let changed = edges[end].left as int;
    let written = before[changed] as int;
    scatter_available(edges, right, offsets, initial, original, before, previous, end);
    equal_count_monotone(edges, 0, end, changed);
    assert(initial[changed] <= written < previous.len());
    assert(after[changed] as int == written + 1);
    assert forall|left: int| 0 <= left < after.len() implies #[trigger] after[left] as int
        == initial[left] as int + equal_count(edges, end + 1, left) by {}
    assert forall|left: int, slot: int|
        0 <= left < after.len() && offsets[left] <= slot < offsets[left
            + 1] implies #[trigger] output[slot] == if initial[left] <= slot
        < #[trigger] after[left] {
        right
    } else {
        original[slot]
    } by {
        if left != changed {
            if left < changed {
                assert(slot < offsets[changed]);
            } else {
                assert(offsets[changed + 1] <= slot);
            }
            assert(slot != written);
            assert(after[left] == before[left]);
        } else {
            if slot == written {
                assert(initial[left] <= slot < after[left]);
            } else {
                assert((initial[left] <= slot < after[left]) <==> (initial[left] <= slot
                    < before[left]));
            }
        }
    }
}

pub(crate) open spec fn mask_matches(mask: u64, start: u8, end: u8) -> bool {
    forall|bit: u64|
        bit < 64 ==> #[trigger] ((mask >> bit) & 1u64) == if 1 <= bit && bit <= 63 && start as u64
            <= bit && bit <= end as u64 {
            1u64
        } else {
            0u64
        }
}

pub(crate) proof fn empty_mask(start: u8, end: u8)
    requires
        start > end || end == 0 || start > 63,
    ensures
        mask_matches(0, start, end),
{
    assert forall|bit: u64| bit < 64 implies #[trigger] ((0u64 >> bit) & 1u64) == if 1 <= bit && bit
        <= 63 && start as u64 <= bit && bit <= end as u64 {
        1u64
    } else {
        0u64
    } by {
        assert(((0u64 >> bit) & 1u64) == 0) by (bit_vector);
    }
}

pub(crate) proof fn shift_positive(bit: u8)
    requires
        bit < 64,
    ensures
        (1u64 << bit) > 0,
{
    assert((1u64 << bit) > 0) by (bit_vector)
        requires
            bit < 64,
    ;
}

pub(crate) proof fn mask_complete(mask: u64, start: u8, end: u8, first: u8, last: u8)
    requires
        first == if start < 1 {
            1u8
        } else {
            start
        },
        last == if end > 63 {
            63u8
        } else {
            end
        },
        first <= last,
        mask == (u64::MAX << first) & if last >= 63 {
            u64::MAX
        } else {
            ((1u64 << ((last + 1) as u8)) - 1) as u64
        },
    ensures
        mask_matches(mask, start, end),
{
    assert forall|bit: u64| bit < 64 implies #[trigger] ((mask >> bit) & 1u64) == if 1 <= bit && bit
        <= 63 && start as u64 <= bit && bit <= end as u64 {
        1u64
    } else {
        0u64
    } by {
        assert(1 <= first <= last <= 63);
        assert(((mask >> bit) & 1u64) == if first as u64 <= bit && bit <= last as u64 {
            1u64
        } else {
            0u64
        }) by (bit_vector)
            requires
                bit < 64,
                1 <= first <= last <= 63,
                mask == (u64::MAX << first) & if last >= 63 {
                    u64::MAX
                } else {
                    ((1u64 << ((last + 1) as u8)) - 1) as u64
                },
        ;
    }
}

pub(crate) open spec fn pair_indices(pair_left: Seq<u16>, right_len: nat) -> bool {
    forall|i: int|
        0 <= i < pair_left.len() ==> #[trigger] pair_left[i] == u16::MAX || pair_left[i] < right_len
}

pub(crate) open spec fn marks_match(
    pair_left: Seq<u16>,
    distances: Seq<u16>,
    complete: bool,
    selected: Seq<bool>,
    excluded: Seq<bool>,
) -> bool {
    selected.len() == pair_left.len() && excluded.len() == distances.len() && (forall|i: int|
        0 <= i < selected.len() ==> #[trigger] selected[i] == (!complete && (pair_left[i]
            == u16::MAX || distances[pair_left[i] as int] == u16::MAX))) && (forall|i: int|
        0 <= i < excluded.len() ==> #[trigger] excluded[i] == (!complete && distances[i]
            == u16::MAX))
}

/// 数学匹配：任意两条不同边均不共享左端或右端。
pub(crate) open spec fn matching(edges: Set<(int, int)>) -> bool {
    forall|a: (int, int), b: (int, int)| #[trigger]
        edges.contains(a) && #[trigger] edges.contains(b) && (a.0 == b.0 || a.1 == b.1) ==> a == b
}

/// 左右覆盖集合至少包含每条边的一个端点。
pub(crate) open spec fn covers(edges: Set<(int, int)>, left: Set<int>, right: Set<int>) -> bool {
    forall|edge: (int, int)| #[trigger]
        edges.contains(edge) ==> left.contains(edge.0) || right.contains(edge.1)
}

/// 独立集与两侧节点域的补集构成顶点覆盖。
pub(crate) open spec fn independent(
    edges: Set<(int, int)>,
    left: Set<int>,
    right: Set<int>,
) -> bool {
    forall|edge: (int, int)| #[trigger]
        edges.contains(edge) ==> !(left.contains(edge.0) && right.contains(edge.1))
}

/// 弱对偶；递归仅存在于擦除的 proof，终止量为剩余匹配边数。
pub(crate) proof fn matching_cover_bound(edges: Set<(int, int)>, left: Set<int>, right: Set<int>)
    requires
        matching(edges),
        covers(edges, left, right),
    ensures
        edges.len() <= left.len() + right.len(),
    decreases edges.len(),
{
    if !edges.is_empty() {
        let edge = edges.choose();
        let rest = edges.remove(edge);
        assert(matching(rest));
        if left.contains(edge.0) {
            let smaller = left.remove(edge.0);
            assert(covers(rest, smaller, right)) by {
                assert forall|other: (int, int)| #[trigger]
                    rest.contains(other) implies smaller.contains(other.0) || right.contains(
                    other.1,
                ) by {
                    assert(other != edge);
                    assert(other.0 != edge.0);
                }
            }
            matching_cover_bound(rest, smaller, right);
        } else {
            assert(right.contains(edge.1));
            let smaller = right.remove(edge.1);
            assert(covers(rest, left, smaller)) by {
                assert forall|other: (int, int)| #[trigger]
                    rest.contains(other) implies left.contains(other.0) || smaller.contains(
                    other.1,
                ) by {
                    assert(other != edge);
                    assert(other.1 != edge.1);
                }
            }
            matching_cover_bound(rest, left, smaller);
        }
    }
}

/// 等大覆盖没有冗余端点：每个匹配对恰覆盖一端，未匹配顶点不在覆盖中。
pub(crate) proof fn matching_cover_tight(edges: Set<(int, int)>, left: Set<int>, right: Set<int>)
    requires
        matching(edges),
        covers(edges, left, right),
        edges.len() == left.len() + right.len(),
    ensures
        forall|edge: (int, int)| #[trigger]
            edges.contains(edge) ==> left.contains(edge.0) != right.contains(edge.1),
        forall|l: int| #[trigger]
            left.contains(l) ==> exists|edge: (int, int)| edges.contains(edge) && edge.0 == l,
        forall|r: int| #[trigger]
            right.contains(r) ==> exists|edge: (int, int)| edges.contains(edge) && edge.1 == r,
{
    assert forall|edge: (int, int)| #[trigger] edges.contains(edge) implies left.contains(edge.0)
        != right.contains(edge.1) by {
        if left.contains(edge.0) && right.contains(edge.1) {
            let smaller = left.remove(edge.0);
            assert(covers(edges, smaller, right)) by {
                assert forall|other: (int, int)| #[trigger]
                    edges.contains(other) implies smaller.contains(other.0) || right.contains(
                    other.1,
                ) by {
                    if other.0 == edge.0 {
                        assert(other == edge);
                    }
                }
            }
            matching_cover_bound(edges, smaller, right);
        }
    }
    assert forall|l: int| #[trigger] left.contains(l) implies exists|edge: (int, int)|
        edges.contains(edge) && edge.0 == l by {
        if !(exists|edge: (int, int)| edges.contains(edge) && edge.0 == l) {
            let smaller = left.remove(l);
            assert(covers(edges, smaller, right)) by {
                assert forall|edge: (int, int)| #[trigger]
                    edges.contains(edge) implies smaller.contains(edge.0) || right.contains(
                    edge.1,
                ) by {
                    assert(edge.0 != l);
                }
            }
            matching_cover_bound(edges, smaller, right);
        }
    }
    assert forall|r: int| #[trigger] right.contains(r) implies exists|edge: (int, int)|
        edges.contains(edge) && edge.1 == r by {
        if !(exists|edge: (int, int)| edges.contains(edge) && edge.1 == r) {
            let smaller = right.remove(r);
            assert(covers(edges, left, smaller)) by {
                assert forall|edge: (int, int)| #[trigger]
                    edges.contains(edge) implies left.contains(edge.0) || smaller.contains(
                    edge.1,
                ) by {
                    assert(edge.1 != r);
                }
            }
            matching_cover_bound(edges, left, smaller);
        }
    }
}

/// 与匹配等大的覆盖证书同时证明匹配最大；不假设 HKDW 的算法正确性。
pub(crate) proof fn matching_maximum_from_certificate(
    graph: Set<(int, int)>,
    pairs: Set<(int, int)>,
    cover_left: Set<int>,
    cover_right: Set<int>,
    other: Set<(int, int)>,
)
    requires
        pairs.subset_of(graph),
        matching(pairs),
        covers(graph, cover_left, cover_right),
        cover_left.len() + cover_right.len() == pairs.len(),
        other.subset_of(graph),
        matching(other),
    ensures
        other.len() <= pairs.len(),
{
    assert(covers(other, cover_left, cover_right));
    matching_cover_bound(other, cover_left, cover_right);
}

/// 对偶证书推出独立集的全局基数最优；调用者仍须从真实 CSR 与最终数组建立前提。
pub(crate) proof fn independent_maximum_from_certificate(
    graph: Set<(int, int)>,
    pairs: Set<(int, int)>,
    left_domain: Set<int>,
    right_domain: Set<int>,
    chosen_left: Set<int>,
    chosen_right: Set<int>,
    other_left: Set<int>,
    other_right: Set<int>,
)
    requires
        forall|edge: (int, int)| #[trigger]
            graph.contains(edge) ==> left_domain.contains(edge.0) && right_domain.contains(edge.1),
        pairs.subset_of(graph),
        matching(pairs),
        chosen_left.subset_of(left_domain),
        chosen_right.subset_of(right_domain),
        other_left.subset_of(left_domain),
        other_right.subset_of(right_domain),
        independent(graph, chosen_left, chosen_right),
        independent(graph, other_left, other_right),
        left_domain.difference(chosen_left).len() + right_domain.difference(chosen_right).len()
            == pairs.len(),
    ensures
        chosen_left.len() + chosen_right.len() >= other_left.len() + other_right.len(),
{
    let other_cover_left = left_domain.difference(other_left);
    let other_cover_right = right_domain.difference(other_right);
    assert(covers(pairs, other_cover_left, other_cover_right));
    matching_cover_bound(pairs, other_cover_left, other_cover_right);
    vstd::set_lib::lemma_set_difference_len(left_domain, chosen_left);
    vstd::set_lib::lemma_set_difference_len(right_domain, chosen_right);
    vstd::set_lib::lemma_set_difference_len(left_domain, other_left);
    vstd::set_lib::lemma_set_difference_len(right_domain, other_right);
    assert(left_domain.intersect(chosen_left) =~= chosen_left);
    assert(right_domain.intersect(chosen_right) =~= chosen_right);
    assert(left_domain.intersect(other_left) =~= other_left);
    assert(right_domain.intersect(other_right) =~= other_right);
}

} // verus!
}
