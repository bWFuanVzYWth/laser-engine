//! 稀疏冲突图构建：将 chord 列表转为 CSR 邻接。
use crate::optimal::matching::{
    ConflictFinalizeScratch, ConflictScratch, IMAGE64_AXIS_LIMIT, IMAGE64_MAX_CONFLICT_EDGES,
    SparseAdjacencyRef, SparseEdge, UNMATCHED_U16,
};
use crate::optimal::types::ValuedChord;
use crate::optimal::{copy, get_mut, slice, u16_index, u32_index};

use crate::chord_graph::internal_mask;

use vstd::prelude::*;

verus! {

const IMAGE64_INTERNAL_MIN: usize = 1;

const IMAGE64_INTERNAL_MAX: usize = IMAGE64_AXIS_LIMIT - 1;

/// 稳定计数排序右编号；位置等于更小度数总数加同度数的更小编号数。
pub(crate) fn sort_rights(right_degrees: &[u8], order: &mut [u32])
    requires
        proof::degree_domain(right_degrees@),
        old(order)@.len() == right_degrees@.len(),
        forall|i: int| 0 <= i < old(order)@.len() ==> old(order)@[i] < right_degrees@.len(),
    ensures
        proof::ordered(right_degrees@, final(order)@),
{
    let mut degree_offsets = [0usize;IMAGE64_AXIS_LIMIT];
    let mut right = 0;
    while right < right_degrees.len()
        invariant
            proof::degree_domain(right_degrees@),
            right <= right_degrees@.len(),
            proof::histogram(right_degrees@, degree_offsets@, right as int),
        decreases right_degrees@.len() - right,
    {
        let ghost before = degree_offsets@;
        let degree = usize::from(copy(right_degrees, right));
        proof {
            proof::count_bounds(right_degrees@, right as int, degree as int, degree as int);
        }
        *get_mut(&mut degree_offsets, degree) += 1;
        right += 1;
        proof {
            proof::histogram_step(right_degrees@, before, degree_offsets@, ((right - 1) as int));
        }
    }
    let mut degree = 0;
    let mut order_start = 0usize;
    proof {
        proof::count_bounds(right_degrees@, right_degrees@.len() as int, 0, 0);
    }
    while degree < degree_offsets.len()
        invariant
            proof::degree_domain(right_degrees@),
            degree <= 64,
            proof::prefix_histogram(right_degrees@, degree_offsets@, degree as int),
            order_start == proof::less(right_degrees@, right_degrees@.len() as int, degree as int),
        decreases 64 - degree,
    {
        let ghost before = degree_offsets@;
        proof {
            proof::count_bounds(
                right_degrees@,
                right_degrees@.len() as int,
                degree as int,
                degree as int + 1,
            );
        }
        let count = copy(&degree_offsets, degree);
        *get_mut(&mut degree_offsets, degree) = order_start;
        proof {
            proof::prefix_step(right_degrees@, before, degree_offsets@, degree as int);
        }
        order_start += count;
        degree += 1;
    }
    let mut right = 0;
    while right < right_degrees.len()
        invariant
            proof::degree_domain(right_degrees@),
            right <= right_degrees@.len(),
            proof::scatter_counters(right_degrees@, degree_offsets@, right as int),
            proof::order_prefix(right_degrees@, order@, right as int),
        decreases right_degrees@.len() - right,
    {
        let ghost before = degree_offsets@;
        let ghost order_before = order@;
        let degree = usize::from(copy(right_degrees, right));
        let slot = get_mut(&mut degree_offsets, degree);
        proof {
            proof::rank_bound(right_degrees@, right as int);
        }
        *get_mut(order, *slot) = u32_index(right);
        *slot += 1;
        right += 1;
        proof {
            proof::scatter_step(
                right_degrees@,
                before,
                degree_offsets@,
                order_before,
                order@,
                ((right - 1) as int),
            );
        }
    }
    proof {
        proof::complete_order(right_degrees@, order@);
    }
}

/// 按完整右编号排列散布源组，得到逐对出现次数精确的左 CSR。
/// 只要求源组/度数、已计算 offsets 与组起点正确，不要求目的边内容正确。
pub(crate) fn scatter_right_groups(
    edges: &[SparseEdge],
    right_degrees: &[u8],
    starts: &[u32],
    order: &[u32],
    offsets: &[u16],
    cursors: &mut [u16],
    output: &mut [u16],
)
    requires
        proof::csr_shape(edges@, right_degrees@, starts@, order@, offsets@, old(output)@.len()),
        old(cursors)@ == offsets@.take(offsets@.len() as int - 1),
    ensures
        proof::csr_exact(edges@, offsets@, final(output)@, right_degrees@.len()),
        final(cursors)@.len() == old(cursors)@.len(),
        forall|left: int|
            0 <= left < final(cursors)@.len() ==> final(cursors)@[left] == offsets@[left + 1],
{
    proof {
        proof::scatter_begin(edges@, right_degrees@, starts@, order@, offsets@, cursors@, output@);
    }
    let mut next = 0;
    while next < order.len()
        invariant
            proof::csr_shape(edges@, right_degrees@, starts@, order@, offsets@, output@.len()),
            proof::scattered(
                edges@,
                order@,
                offsets@,
                cursors@,
                output@,
                next as int,
                right_degrees@.len(),
            ),
        decreases order@.len() - next,
    {
        let ghost before = cursors@;
        let ghost previous = output@;
        let right = copy(order, next) as usize;
        let start = copy(starts, right) as usize;
        let end = start + usize::from(copy(right_degrees, right));
        proof {
            proof::scatter_ready(
                edges@,
                right_degrees@,
                starts@,
                order@,
                offsets@,
                cursors@,
                output@,
                next as int,
            );
        }
        crate::chord_graph::scatter_group(
            slice(edges, start..end),
            u16_index(right),
            offsets,
            cursors,
            output,
        );
        next += 1;
        proof {
            proof::scatter_next(
                edges@,
                right_degrees@,
                starts@,
                order@,
                offsets@,
                before,
                previous,
                cursors@,
                output@,
                ((next - 1) as int),
            );
        }
    }
    proof {
        proof::scatter_complete(
            edges@,
            right_degrees@,
            starts@,
            order@,
            offsets@,
            cursors@,
            output@,
        );
    }
}

/// 在同一借用内排序并散布，布局前半段的源组起点保持不变。
fn sort_and_scatter(
    edges: &[SparseEdge],
    right_degrees: &[u8],
    layout: &mut [u32],
    offsets: &[u16],
    cursors: &mut [u16],
    output: &mut [u16],
)
    requires
        proof::csr_source(edges@, right_degrees@, old(layout)@, offsets@, old(output)@.len()),
        old(cursors)@ == offsets@.take(offsets@.len() as int - 1),
    ensures
        proof::csr_exact(edges@, offsets@, final(output)@, right_degrees@.len()),
        crate::optimal::matching::proof::rows_valid(offsets@, final(output)@.len()),
        crate::optimal::matching::proof::degrees_exact(final(output)@, right_degrees@),
        forall|i: int| 0 <= i < final(output)@.len() ==> final(output)@[i] < right_degrees@.len(),
        final(layout)@.len() == old(layout)@.len(),
        final(cursors)@.len() == old(cursors)@.len(),
{
    let (starts, order) = layout.split_at_mut(right_degrees.len());
    proof {
        proof::starts_complete(edges@, right_degrees@, starts@);
    }
    sort_rights(right_degrees, order);
    scatter_right_groups(edges, right_degrees, starts, order, offsets, cursors, output);
    proof {
        crate::optimal::matching::proof::csr_degrees(edges@, right_degrees@, offsets@, output@);
    }
}

fn sum_right_degrees(degrees: &[u8]) -> (result: usize)
    requires
        proof::degree_domain(degrees@),
    ensures
        result == proof::degree_sum(degrees@, degrees@.len() as int),
{
    let mut end = 0;
    let mut sum = 0usize;
    while end < degrees.len()
        invariant
            proof::degree_domain(degrees@),
            end <= degrees@.len(),
            sum == proof::degree_sum(degrees@, end as int),
        decreases degrees@.len() - end,
    {
        proof {
            proof::degree_sum_bound(degrees@, end as int);
        }
        sum += usize::from(copy(degrees, end));
        end += 1;
    }
    sum
}

/// 利用按右顶点连续分组的 `edge_buffer`，在线性时间内构建有序左 CSR。
/// 每个左邻接表仍按 (右顶点度数, 右顶点编号) 排序。
#[verifier::spinoff_prover]
pub(super) fn build_sparse_adjacency_in_scratch(
    left_size: usize,
    right_size: usize,
    scratch: &mut ConflictFinalizeScratch,
) -> (result: (SparseAdjacencyRef<'_>, &[u8]))
    requires
        proof::finalize_input(old(scratch), left_size, right_size),
    ensures
        proof::csr_exact(
            old(scratch).edge_buffer@.take(old(scratch).edge_count as int),
            result.0.offsets@,
            result.0.edges@,
            right_size as nat,
        ),
        result.0.offsets@.len() == left_size + 1,
        result.0.edges@.len() == old(scratch).edge_count,
        crate::optimal::matching::proof::adjacency_valid(&result.0, right_size as nat),
        crate::optimal::matching::proof::degrees_exact(result.0.edges@, result.1@),
        result.1@ == old(scratch).right_degrees@,
        final(scratch).right_degrees@ == old(scratch).right_degrees@,
        final(scratch).edge_buffer == old(scratch).edge_buffer,
        final(scratch).edge_count == old(scratch).edge_count,
        final(scratch).horizontal_start_heads == old(scratch).horizontal_start_heads,
        final(scratch).horizontal_end_heads == old(scratch).horizontal_end_heads,
        final(scratch).vertical_query_heads == old(scratch).vertical_query_heads,
        final(scratch).active_horizontal == old(scratch).active_horizontal,
        proof::conflict_buffers_valid(final(scratch)),
{
    let edges = slice(&scratch.edge_buffer, 0..scratch.edge_count);
    let right_degrees = scratch.right_degrees.as_slice();
    debug_assert_eq!(right_degrees.len(), right_size);
    scratch.adjacency_offsets.clear();
    scratch.adjacency_offsets.resize(left_size + 1, 0);
    scratch.right_layout.clear();
    scratch.right_layout.resize(2 * right_size, 0);
    let layout = &mut scratch.right_layout;
    let offsets = &mut scratch.adjacency_offsets;
    proof {
        proof::groups_contiguous(edges@, right_degrees@);
    }
    crate::chord_graph::build_csr_layout(
        edges,
        offsets.as_mut_slice(),
        crate::optimal::slice_mut(layout.as_mut_slice(), 0..right_size),
    );

    scratch.next_offsets.clear();
    scratch.next_offsets.extend_from_slice(slice(offsets, 0..left_size));
    scratch.adjacency_edges.clear();
    scratch.adjacency_edges.resize(edges.len(), 0);
    let compact_edges = &mut scratch.adjacency_edges;
    proof {
        proof::groups_total(edges@, right_degrees@);
    }
    debug_assert_eq!(sum_right_degrees(right_degrees), edges.len());

    // 稳定计数排序给出全局右顶点顺序；散布后，各左邻接表自然有序。
    sort_and_scatter(
        edges,
        right_degrees,
        layout.as_mut_slice(),
        offsets.as_slice(),
        scratch.next_offsets.as_mut_slice(),
        compact_edges.as_mut_slice(),
    );
    proof {
        assert(offsets@.len() == left_size + 1);
        assert(compact_edges@.len() == edges@.len());
        crate::optimal::fixed::FixedVec::establish(&*offsets);
        crate::optimal::fixed::FixedVec::establish(&*compact_edges);
        crate::optimal::fixed::FixedVec::establish(&*layout);
        crate::optimal::fixed::FixedVec::establish(&scratch.next_offsets);
    }
    let adjacency = SparseAdjacencyRef {
        offsets: offsets.as_slice(),
        edges: compact_edges.as_slice(),
    };
    proof {
        assert(crate::optimal::matching::proof::adjacency_valid(&adjacency, right_size as nat));
    }
    (adjacency, right_degrees)
}

/// 验证目标：输入来自完整 chord 提取，同线同向闭段互不相交，端点均为内部格点。
/// 输出边当且仅当 `h.x1 <= v.x1 <= h.x2 ∧ v.y1 <= h.y1 <= v.y2`，无重复或遗漏。
/// CSR 满足 offsets 长度为 `|H|+1`、首项为 0、末项为 `|E|`、单调不减，
/// 邻接编号均小于 `|V|`，right_degrees 与实际右度数相同。
/// 几何上每条边唯一对应内部交点，故 `|E| <= 63² = 3969`、每个右度数至多 63；
/// 这些须由调用链证明，本接口不接受任意重叠线段构成的图。
#[inline(always)]
pub(super) fn build_sparse_conflict_graph_csr<'a>(
    horizontal_edges: &[ValuedChord],
    vertical_edges: &[ValuedChord],
    scratch: &'a mut ConflictScratch,
) -> (result: (SparseAdjacencyRef<'a>, &'a [u8]))
    requires
        proof::graph_chords_valid(horizontal_edges@, vertical_edges@),
        proof::conflict_buffers_valid(&old(scratch).finalize),
    ensures
        proof::conflict_buffers_valid(&final(scratch).finalize),
        proof::graph_exact(horizontal_edges@, vertical_edges@, result.0.offsets@, result.0.edges@),
        result.1@.len() == vertical_edges@.len(),
        crate::optimal::matching::proof::adjacency_valid(&result.0, vertical_edges@.len()),
        crate::optimal::matching::proof::degrees_exact(result.0.edges@, result.1@),
        forall|h: int, v: int|
            0 <= h < horizontal_edges@.len() && 0 <= v < vertical_edges@.len() ==> proof::row_count(
                result.0.edges@,
                result.0.offsets@[h] as int,
                result.0.offsets@[h + 1] as int,
                v,
            ) == if proof::closed_conflict(horizontal_edges@[h], vertical_edges@[v]) {
                1int
            } else {
                0int
            },
{
    build_sparse_conflict_graph_sweep(horizontal_edges, vertical_edges, &mut scratch.finalize);
    let ghost source = sweep::source(&scratch.finalize);
    let result = build_sparse_adjacency_in_scratch(
        horizontal_edges.len(),
        vertical_edges.len(),
        &mut scratch.finalize,
    );
    proof {
        sweep::csr_complete(
            horizontal_edges@,
            vertical_edges@,
            source,
            result.0.offsets@,
            result.0.edges@,
        );
    }
    result
}

/// x 事件桶和活跃 y 位图避免逐格展开水平 chord；总工作为 O(n + C + E)。
fn build_sparse_conflict_graph_sweep(
    horizontal_edges: &[ValuedChord],
    vertical_edges: &[ValuedChord],
    scratch: &mut ConflictFinalizeScratch,
)
    requires
        proof::graph_chords_valid(horizontal_edges@, vertical_edges@),
        proof::conflict_buffers_valid(old(scratch)),
    ensures
        proof::conflict_buffers_valid(final(scratch)),
        proof::finalize_input(
            final(scratch),
            horizontal_edges@.len() as usize,
            vertical_edges@.len() as usize,
        ),
        sweep::complete_edges(horizontal_edges@, vertical_edges@, sweep::source(final(scratch))),
{
    build_conflict_events(horizontal_edges, vertical_edges, scratch);
    sweep_conflict_events(horizontal_edges, vertical_edges, scratch);
    debug_assert!(scratch.edge_count <= IMAGE64_MAX_CONFLICT_EDGES);
}

fn build_conflict_events(
    horizontal_edges: &[ValuedChord],
    vertical_edges: &[ValuedChord],
    scratch: &mut ConflictFinalizeScratch,
)
    requires
        proof::graph_chords_valid(horizontal_edges@, vertical_edges@),
        proof::conflict_buffers_valid(old(scratch)),
    ensures
        sweep::events(horizontal_edges@, vertical_edges@, final(scratch)),
        proof::conflict_buffers_valid(final(scratch)),
        final(scratch).edge_count == 0,
        final(scratch).right_degrees@ == Seq::new(vertical_edges@.len(), |_: int| 0u8),
{
    proof {
        sweep::chord_capacity(horizontal_edges@, false);
        sweep::chord_capacity(vertical_edges@, true);
    }
    verus_std_ext::fill_u16(&mut scratch.horizontal_start_heads, UNMATCHED_U16);
    verus_std_ext::fill_u16(&mut scratch.horizontal_end_heads, UNMATCHED_U16);
    verus_std_ext::fill_u16(&mut scratch.vertical_query_heads, UNMATCHED_U16);
    scratch.right_layout.clear();
    scratch.right_layout.resize(horizontal_edges.len() + vertical_edges.len(), u32::MAX);
    scratch.edge_count = 0;
    scratch.right_degrees.clear();
    scratch.right_degrees.resize(vertical_edges.len(), 0);

    let mut index = 0;
    while index < horizontal_edges.len()
        invariant
            proof::graph_chords_valid(horizontal_edges@, vertical_edges@),
            horizontal_edges@.len() <= 1953,
            vertical_edges@.len() <= 1953,
            proof::conflict_buffers_valid(scratch),
            scratch.edge_count == 0,
            scratch.right_degrees@ == Seq::new(vertical_edges@.len(), |_: int| 0u8),
            index <= horizontal_edges@.len(),
            sweep::heads(horizontal_edges@, 0, index as int, scratch.horizontal_start_heads@),
            sweep::heads(horizontal_edges@, 1, index as int, scratch.horizontal_end_heads@),
            sweep::heads(vertical_edges@, 2, 0, scratch.vertical_query_heads@),
            sweep::links(
                horizontal_edges@,
                vertical_edges@,
                scratch.right_layout@,
                index as int,
                0,
            ),
        decreases horizontal_edges@.len() - index,
    {
        let ghost previous = scratch.right_layout@;
        let ghost starts = scratch.horizontal_start_heads@;
        let ghost ends = scratch.horizontal_end_heads@;
        proof {
            assert(horizontal_edges@[index as int].well_formed(false));
        }
        let horizontal = crate::optimal::get(horizontal_edges, index);
        let horizontal = horizontal.chord();
        debug_assert_eq!(horizontal.y1, horizontal.y2);
        let y = usize::from(horizontal.y1);
        debug_assert!((IMAGE64_INTERNAL_MIN..=IMAGE64_INTERNAL_MAX).contains(&y));
        let start = usize::from(horizontal.x1).max(IMAGE64_INTERNAL_MIN);
        let end = usize::from(horizontal.x2).min(IMAGE64_INTERNAL_MAX);
        if start > end {
            index += 1;
            continue;
        }
        // 两个横向事件的 next 编号打包到一个 u32，后续 CSR 复用这块存储。

        let start_next = copy(&scratch.horizontal_start_heads, start);
        let end_next = copy(&scratch.horizontal_end_heads, end);
        *get_mut(&mut scratch.right_layout, index) = u32::from(start_next) | (u32::from(end_next)
            << 16);
        *get_mut(&mut scratch.horizontal_start_heads, start) = u16_index(index);
        *get_mut(&mut scratch.horizontal_end_heads, end) = u16_index(index);
        index += 1;
        proof {
            crate::optimal::fixed::FixedVec::establish(&scratch.right_layout);
            sweep::horizontal_link(
                horizontal_edges@,
                vertical_edges@,
                previous,
                scratch.right_layout@,
                ((index - 1) as int),
                scratch.right_layout@[((index - 1) as int)],
            );
            sweep::heads_step(
                horizontal_edges@,
                0,
                ((index - 1) as int),
                starts,
                scratch.horizontal_start_heads@,
            );
            sweep::heads_step(
                horizontal_edges@,
                1,
                ((index - 1) as int),
                ends,
                scratch.horizontal_end_heads@,
            );
        }
    }

    let mut index = 0;
    while index < vertical_edges.len()
        invariant
            proof::graph_chords_valid(horizontal_edges@, vertical_edges@),
            horizontal_edges@.len() <= 1953,
            vertical_edges@.len() <= 1953,
            proof::conflict_buffers_valid(scratch),
            scratch.edge_count == 0,
            scratch.right_degrees@ == Seq::new(vertical_edges@.len(), |_: int| 0u8),
            index <= vertical_edges@.len(),
            sweep::heads(
                horizontal_edges@,
                0,
                horizontal_edges@.len() as int,
                scratch.horizontal_start_heads@,
            ),
            sweep::heads(
                horizontal_edges@,
                1,
                horizontal_edges@.len() as int,
                scratch.horizontal_end_heads@,
            ),
            sweep::heads(vertical_edges@, 2, index as int, scratch.vertical_query_heads@),
            sweep::links(
                horizontal_edges@,
                vertical_edges@,
                scratch.right_layout@,
                horizontal_edges@.len() as int,
                index as int,
            ),
        decreases vertical_edges@.len() - index,
    {
        let ghost previous = scratch.right_layout@;
        let ghost queries = scratch.vertical_query_heads@;
        proof {
            assert(vertical_edges@[index as int].well_formed(true));
        }
        let vertical = crate::optimal::get(vertical_edges, index);
        let vertical = vertical.chord();
        debug_assert_eq!(vertical.x1, vertical.x2);
        let x = usize::from(vertical.x1);
        debug_assert!((IMAGE64_INTERNAL_MIN..=IMAGE64_INTERNAL_MAX).contains(&x));
        *get_mut(&mut scratch.right_layout, horizontal_edges.len() + index) = u32::from(
            copy(&scratch.vertical_query_heads, x),
        );
        *get_mut(&mut scratch.vertical_query_heads, x) = u16_index(index);
        index += 1;
        proof {
            crate::optimal::fixed::FixedVec::establish(&scratch.right_layout);
            sweep::vertical_link(
                horizontal_edges@,
                vertical_edges@,
                previous,
                scratch.right_layout@,
                ((index - 1) as int),
                scratch.right_layout@[horizontal_edges@.len() as int + ((index - 1) as int)],
            );
            sweep::heads_step(
                vertical_edges@,
                2,
                ((index - 1) as int),
                queries,
                scratch.vertical_query_heads@,
            );
        }
    }
}

fn horizontal_event<const START: bool>(
    horizontal_edges: &[ValuedChord],
    scratch: &mut ConflictFinalizeScratch,
    active_y: &mut u64,
    current: u16,
    Ghost(vertical): Ghost<Seq<ValuedChord>>,
    Ghost(x): Ghost<usize>,
) -> (result: u16)
    requires
        sweep::events(horizontal_edges@, vertical, old(scratch)),
        proof::conflict_buffers_valid(old(scratch)),
        current < horizontal_edges@.len(),
        x <= 63,
        horizontal_edges@[current as int].line() < 64,
        sweep::coordinate(
            horizontal_edges@[current as int],
            if START {
                0
            } else {
                1
            },
        ) == x,
        sweep::active(
            horizontal_edges@,
            old(scratch).active_horizontal@,
            *old(active_y),
            x as int,
            if START {
                0
            } else {
                2
            },
            current as int,
        ),
    ensures
        sweep::events(horizontal_edges@, vertical, final(scratch)),
        proof::conflict_buffers_valid(final(scratch)),
        sweep::active_frame(old(scratch), final(scratch)),
        sweep::cursor(result) == sweep::last(
            horizontal_edges@,
            if START {
                0
            } else {
                1
            },
            current as int,
            x as int,
        ),
        sweep::cursor(result) < current,
        result != 65535 ==> sweep::coordinate(
            horizontal_edges@[result as int],
            if START {
                0
            } else {
                1
            },
        ) == x,
        sweep::active(
            horizontal_edges@,
            final(scratch).active_horizontal@,
            *final(active_y),
            x as int,
            if START {
                0
            } else {
                2
            },
            sweep::cursor(result),
        ),
{
    let index = usize::from(current);
    proof {
        assert(horizontal_edges@[index as int].well_formed(false));
        sweep::packed_next(horizontal_edges@, vertical, scratch, index as int, START);
        sweep::next_cursor(
            horizontal_edges@,
            if START {
                0
            } else {
                1
            },
            index as int,
            x as int,
        );
        if START {
            sweep::activation(
                horizontal_edges@,
                scratch.active_horizontal@,
                *active_y,
                x as int,
                index as int,
            );
        } else {
            sweep::deactivation(
                horizontal_edges@,
                scratch.active_horizontal@,
                *active_y,
                x as int,
                index as int,
            );
        }
        sweep::bit_and(*active_y, horizontal_edges@[index as int].line() as u32);
    }
    let y = usize::from(crate::optimal::get(horizontal_edges, index).chord().y1);
    if START {
        debug_assert_eq!(*active_y & (1u64 << y), 0);
        *active_y |= 1u64 << y;
        *get_mut(&mut scratch.active_horizontal, y) = current;
    } else {
        debug_assert_eq!(copy(&scratch.active_horizontal, y), current);
        *active_y &= !(1u64 << y);
    }
    let packed = copy(&scratch.right_layout, index);
    proof {
        assert((packed & 0xffff) <= 65535 && (packed >> 16) <= 65535) by (bit_vector);
    }
    if START {
        u16_index((packed & 0xffff) as usize)
    } else {
        u16_index((packed >> 16) as usize)
    }
}

#[cfg_attr(test, expect(clippy::too_many_arguments, reason = "three runtime arguments and five Verus ghost arguments"))]
fn emit_conflict(
    scratch: &mut ConflictFinalizeScratch,
    remaining: &mut u64,
    current: u16,
    Ghost(horizontal): Ghost<Seq<ValuedChord>>,
    Ghost(vertical): Ghost<Seq<ValuedChord>>,
    Ghost(x): Ghost<int>,
    Ghost(start): Ghost<int>,
    Ghost(mask): Ghost<u64>,
)
    requires
        sweep::events(horizontal, vertical, old(scratch)),
        proof::conflict_buffers_valid(old(scratch)),
        old(scratch).edge_count <= 3969,
        current < vertical.len(),
        vertical[current as int].line() == x,
        sweep::query_mask(
            horizontal,
            vertical,
            old(scratch).active_horizontal@,
            mask,
            x,
            current as int,
        ),
        sweep::partial(
            horizontal,
            vertical,
            sweep::source(old(scratch)),
            x,
            current as int,
            *old(remaining),
        ),
        sweep::partial_groups(
            sweep::source(old(scratch)),
            old(scratch).right_degrees@,
            current as int,
            start,
        ),
        *old(remaining) != 0,
        forall|y: int| 0 <= y < 64 && sweep::bit(*old(remaining), y) ==> sweep::bit(mask, y),
    ensures
        sweep::events(horizontal, vertical, final(scratch)),
        proof::conflict_buffers_valid(final(scratch)),
        sweep::query_frame(old(scratch), final(scratch)),
        final(scratch).right_degrees == old(scratch).right_degrees,
        final(scratch).edge_count == old(scratch).edge_count + 1,
        final(scratch).edge_count <= 3969,
        *final(remaining) == *old(remaining) & ((*old(remaining) - 1) as u64),
        *final(remaining) < *old(remaining),
        sweep::partial(
            horizontal,
            vertical,
            sweep::source(final(scratch)),
            x,
            current as int,
            *final(remaining),
        ),
        sweep::partial_groups(
            sweep::source(final(scratch)),
            final(scratch).right_degrees@,
            current as int,
            start,
        ),
        forall|y: int| 0 <= y < 64 && sweep::bit(*final(remaining), y) ==> sweep::bit(mask, y),
{
    proof {
        sweep::clear_lowest(*remaining);
    }
    let y = remaining.trailing_zeros() as usize;
    let left = copy(&scratch.active_horizontal, y);
    proof {
        sweep::append_edge(
            horizontal,
            vertical,
            scratch.active_horizontal@,
            mask,
            *remaining,
            sweep::source(old(scratch)),
            x,
            current as int,
            y as int,
        );
        sweep::group_append(
            sweep::source(old(scratch)),
            scratch.right_degrees@,
            current as int,
            start,
            SparseEdge { left, right: current },
        );
    }
    *get_mut(&mut scratch.edge_buffer, scratch.edge_count) = SparseEdge { left, right: current };
    scratch.edge_count += 1;
    proof {
        assert(sweep::source(scratch) =~= sweep::source(old(scratch)).push(
            SparseEdge { left, right: current },
        ));
    }
    *remaining &= *remaining - 1;
}

fn query_vertical(
    horizontal_edges: &[ValuedChord],
    vertical_edges: &[ValuedChord],
    scratch: &mut ConflictFinalizeScratch,
    active_y: u64,
    current: u16,
    Ghost(x): Ghost<int>,
) -> (result: u16)
    requires
        sweep::events(horizontal_edges@, vertical_edges@, old(scratch)),
        proof::conflict_buffers_valid(old(scratch)),
        old(scratch).edge_count <= 3969,
        current < vertical_edges@.len(),
        vertical_edges@[current as int].line() == x,
        sweep::active(horizontal_edges@, old(scratch).active_horizontal@, active_y, x, 1, 0),
        sweep::between(
            horizontal_edges@,
            vertical_edges@,
            sweep::source(old(scratch)),
            x,
            current as int,
        ),
        proof::source_groups(sweep::source(old(scratch)), old(scratch).right_degrees@),
        old(scratch).right_degrees@.len() == vertical_edges@.len(),
    ensures
        sweep::events(horizontal_edges@, vertical_edges@, final(scratch)),
        proof::conflict_buffers_valid(final(scratch)),
        sweep::query_frame(old(scratch), final(scratch)),
        final(scratch).edge_count <= 3969,
        final(scratch).right_degrees@.len() == vertical_edges@.len(),
        sweep::between(
            horizontal_edges@,
            vertical_edges@,
            sweep::source(final(scratch)),
            x,
            sweep::cursor(result),
        ),
        proof::source_groups(sweep::source(final(scratch)), final(scratch).right_degrees@),
        sweep::cursor(result) == sweep::last(vertical_edges@, 2, current as int, x),
        sweep::cursor(result) < current,
        result != 65535 ==> vertical_edges@[result as int].line() == x,
{
    let index = usize::from(current);
    proof {
        assert(vertical_edges@[index as int].well_formed(true));
    }
    let vertical = crate::optimal::get(vertical_edges, index).chord();
    let range = internal_mask(vertical.y1, vertical.y2);
    let mask = active_y & range;
    let mut conflicts = mask;
    let start = scratch.edge_count;
    proof {
        sweep::query_begin(
            horizontal_edges@,
            vertical_edges@,
            scratch.active_horizontal@,
            active_y,
            range,
            sweep::source(scratch),
            x,
            index as int,
        );
        sweep::unseen_query(
            horizontal_edges@,
            vertical_edges@,
            sweep::source(scratch),
            x,
            index as int,
        );
        sweep::group_begin(sweep::source(scratch), scratch.right_degrees@, index as int);
    }
    while conflicts != 0
        invariant
            sweep::events(horizontal_edges@, vertical_edges@, scratch),
            proof::conflict_buffers_valid(scratch),
            scratch.edge_count <= 3969,
            current < vertical_edges@.len(),
            vertical_edges@[current as int].line() == x,
            sweep::query_mask(
                horizontal_edges@,
                vertical_edges@,
                scratch.active_horizontal@,
                mask,
                x,
                current as int,
            ),
            sweep::partial(
                horizontal_edges@,
                vertical_edges@,
                sweep::source(scratch),
                x,
                current as int,
                conflicts,
            ),
            sweep::partial_groups(
                sweep::source(scratch),
                scratch.right_degrees@,
                current as int,
                start as int,
            ),
            scratch.right_degrees@.len() == vertical_edges@.len(),
            sweep::query_frame(old(scratch), scratch),
            forall|y: int| 0 <= y < 64 && sweep::bit(conflicts, y) ==> sweep::bit(mask, y),
        decreases conflicts,
    {
        emit_conflict(
            scratch,
            &mut conflicts,
            current,
            Ghost(horizontal_edges@),
            Ghost(vertical_edges@),
            Ghost(x),
            Ghost(start as int),
            Ghost(mask),
        );
    }
    proof {
        sweep::group_capacity(
            horizontal_edges@,
            vertical_edges@,
            sweep::source(scratch),
            index as int,
            start as int,
        );
        sweep::group_finish(
            sweep::source(scratch),
            scratch.right_degrees@,
            index as int,
            start as int,
        );
        sweep::query_end(
            horizontal_edges@,
            vertical_edges@,
            sweep::source(scratch),
            x,
            index as int,
        );
        sweep::next_cursor(vertical_edges@, 2, index as int, x);
    }
    *get_mut(&mut scratch.right_degrees, index) = (scratch.edge_count - start) as u8;
    proof {
        crate::optimal::fixed::FixedVec::establish(&scratch.right_degrees);
        sweep::vertical_next(horizontal_edges@, vertical_edges@, scratch, index as int);
    }
    u16_index(copy(&scratch.right_layout, horizontal_edges.len() + index) as usize)
}

fn sweep_conflict_events(
    horizontal_edges: &[ValuedChord],
    vertical_edges: &[ValuedChord],
    scratch: &mut ConflictFinalizeScratch,
)
    requires
        sweep::events(horizontal_edges@, vertical_edges@, old(scratch)),
        proof::conflict_buffers_valid(old(scratch)),
        old(scratch).edge_count == 0,
        old(scratch).right_degrees@ == Seq::new(vertical_edges@.len(), |_: int| 0u8),
    ensures
        sweep::events(horizontal_edges@, vertical_edges@, final(scratch)),
        proof::conflict_buffers_valid(final(scratch)),
        proof::finalize_input(
            final(scratch),
            horizontal_edges@.len() as usize,
            vertical_edges@.len() as usize,
        ),
        sweep::complete_edges(horizontal_edges@, vertical_edges@, sweep::source(final(scratch))),
{
    let mut active_y = 0u64;
    let mut x = IMAGE64_INTERNAL_MIN;
    proof {
        sweep::sweep_started(horizontal_edges@, vertical_edges@, scratch.active_horizontal@);
        assert(sweep::source(scratch) =~= Seq::<SparseEdge>::empty());
        assert(scratch.right_degrees@ == Seq::new(vertical_edges@.len(), |_: int| 0u8));
        assert(proof::source_groups(sweep::source(scratch), scratch.right_degrees@));
    }
    while x <= IMAGE64_INTERNAL_MAX
        invariant
            1 <= x <= 64,
            sweep::running(horizontal_edges@, vertical_edges@, scratch),
            sweep::active(
                horizontal_edges@,
                scratch.active_horizontal@,
                active_y,
                x as int,
                0,
                1953,
            ),
            sweep::between(
                horizontal_edges@,
                vertical_edges@,
                sweep::source(scratch),
                x as int,
                1953,
            ),
        decreases 64 - x,
    {
        // 闭端点：同一 x 的 start 先于 query，end 后于 query。
        let mut horizontal_index = copy(&scratch.horizontal_start_heads, x);
        proof {
            sweep::head_cursor(
                horizontal_edges@,
                0,
                horizontal_edges@.len() as int,
                x as int,
                horizontal_index,
            );
            sweep::phase_begin(
                horizontal_edges@,
                scratch.active_horizontal@,
                active_y,
                x as int,
                horizontal_index,
                true,
            );
        }
        while horizontal_index != UNMATCHED_U16
            invariant
                1 <= x <= 63,
                sweep::running(horizontal_edges@, vertical_edges@, scratch),
                sweep::active(
                    horizontal_edges@,
                    scratch.active_horizontal@,
                    active_y,
                    x as int,
                    0,
                    sweep::cursor(horizontal_index),
                ),
                sweep::between(
                    horizontal_edges@,
                    vertical_edges@,
                    sweep::source(scratch),
                    x as int,
                    1953,
                ),
                -1 <= sweep::cursor(horizontal_index) < horizontal_edges@.len(),
                horizontal_index != 65535 ==> horizontal_edges@[horizontal_index as int].start()
                    == x,
            decreases sweep::cursor(horizontal_index) + 1,
        {
            horizontal_index =
            horizontal_event::<true>(
                horizontal_edges,
                scratch,
                &mut active_y,
                horizontal_index,
                Ghost(vertical_edges@),
                Ghost(x),
            );
        }
        proof {
            sweep::phase_end(
                horizontal_edges@,
                scratch.active_horizontal@,
                active_y,
                x as int,
                true,
            );
        }

        let mut vertical_index = copy(&scratch.vertical_query_heads, x);
        proof {
            sweep::head_cursor(
                vertical_edges@,
                2,
                vertical_edges@.len() as int,
                x as int,
                vertical_index,
            );
            sweep::queries_begin(
                horizontal_edges@,
                vertical_edges@,
                sweep::source(scratch),
                x as int,
                vertical_index,
            );
        }
        while vertical_index != UNMATCHED_U16
            invariant
                1 <= x <= 63,
                sweep::running(horizontal_edges@, vertical_edges@, scratch),
                sweep::active(
                    horizontal_edges@,
                    scratch.active_horizontal@,
                    active_y,
                    x as int,
                    1,
                    0,
                ),
                sweep::between(
                    horizontal_edges@,
                    vertical_edges@,
                    sweep::source(scratch),
                    x as int,
                    sweep::cursor(vertical_index),
                ),
                -1 <= sweep::cursor(vertical_index) < vertical_edges@.len(),
                vertical_index != 65535 ==> vertical_edges@[vertical_index as int].line() == x,
            decreases sweep::cursor(vertical_index) + 1,
        {
            vertical_index =
            query_vertical(
                horizontal_edges,
                vertical_edges,
                scratch,
                active_y,
                vertical_index,
                Ghost(x as int),
            );
        }
        proof {
            sweep::queries_end(
                horizontal_edges@,
                vertical_edges@,
                sweep::source(scratch),
                x as int,
            );
        }

        horizontal_index = copy(&scratch.horizontal_end_heads, x);
        proof {
            sweep::head_cursor(
                horizontal_edges@,
                1,
                horizontal_edges@.len() as int,
                x as int,
                horizontal_index,
            );
            sweep::phase_begin(
                horizontal_edges@,
                scratch.active_horizontal@,
                active_y,
                x as int,
                horizontal_index,
                false,
            );
        }
        while horizontal_index != UNMATCHED_U16
            invariant
                1 <= x <= 63,
                sweep::running(horizontal_edges@, vertical_edges@, scratch),
                sweep::active(
                    horizontal_edges@,
                    scratch.active_horizontal@,
                    active_y,
                    x as int,
                    2,
                    sweep::cursor(horizontal_index),
                ),
                sweep::between(
                    horizontal_edges@,
                    vertical_edges@,
                    sweep::source(scratch),
                    x as int + 1,
                    1953,
                ),
                -1 <= sweep::cursor(horizontal_index) < horizontal_edges@.len(),
                horizontal_index != 65535 ==> horizontal_edges@[horizontal_index as int].end() == x,
            decreases sweep::cursor(horizontal_index) + 1,
        {
            horizontal_index =
            horizontal_event::<false>(
                horizontal_edges,
                scratch,
                &mut active_y,
                horizontal_index,
                Ghost(vertical_edges@),
                Ghost(x),
            );
        }
        x += 1;
        proof {
            sweep::phase_end(
                horizontal_edges@,
                scratch.active_horizontal@,
                active_y,
                ((x - 1) as int),
                false,
            );
        }
    }
    proof {
        sweep::sweep_finished(
            horizontal_edges@,
            vertical_edges@,
            sweep::source(scratch),
            scratch.active_horizontal@,
            active_y,
        );
        assert forall|p: int| 0 <= p < scratch.edge_count implies (
        #[trigger] scratch.edge_buffer@[p]).left < horizontal_edges@.len() by {
            assert(sweep::source(scratch)[p] == scratch.edge_buffer@[p]);
        }
    }
    debug_assert_eq!(active_y, 0);
}

} // verus!
#[cfg(verus_only)]
pub(crate) mod proof {
    //! 右度数计数排序及完整 CSR 的组合语义。
    use super::*;

    verus! {

broadcast use vstd::seq_lib::group_seq_properties;

pub(crate) open spec fn chords_valid(chords: Seq<ValuedChord>, vertical: bool) -> bool {
    (forall|i: int| 0 <= i < chords.len() ==> (#[trigger] chords[i]).well_formed(vertical))
        && forall|i: int, j: int|
        #![auto]
        0 <= i < j < chords.len() && chords[i].line() == chords[j].line() ==> chords[i].end()
            < chords[j].start() || chords[j].end() < chords[i].start()
}

pub(crate) open spec fn graph_chords_valid(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
) -> bool {
    chords_valid(horizontal, false) && chords_valid(vertical, true)
}

pub(crate) open spec fn closed_conflict(horizontal: ValuedChord, vertical: ValuedChord) -> bool {
    horizontal.start() <= vertical.line() <= horizontal.end() && vertical.start()
        <= horizontal.line() <= vertical.end()
}

pub(crate) open spec fn graph_exact(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    offsets: Seq<u16>,
    edges: Seq<u16>,
) -> bool {
    offsets.len() == horizontal.len() + 1 && forall|h: int, v: int|
        0 <= h < horizontal.len() && 0 <= v < vertical.len() ==> (
        #[trigger] crate::optimal::matching::proof::edge_in(offsets, edges, h, v)
            <==> closed_conflict(horizontal[h], vertical[v]))
}

pub(crate) open spec fn less(degrees: Seq<u8>, end: int, bound: int) -> nat
    recommends
        0 <= end <= degrees.len(),
    decreases end,
{
    if end <= 0 {
        0
    } else {
        less(degrees, end - 1, bound) + if degrees[end - 1] < bound {
            1nat
        } else {
            0nat
        }
    }
}

pub(crate) open spec fn equal(degrees: Seq<u8>, end: int, degree: int) -> nat
    recommends
        0 <= end <= degrees.len(),
    decreases end,
{
    if end <= 0 {
        0
    } else {
        equal(degrees, end - 1, degree) + if degrees[end - 1] == degree {
            1nat
        } else {
            0nat
        }
    }
}

pub(crate) open spec fn degree_domain(degrees: Seq<u8>) -> bool {
    degrees.len() <= 1953 && forall|i: int| 0 <= i < degrees.len() ==> #[trigger] degrees[i] < 64
}

pub(crate) open spec fn rank(degrees: Seq<u8>, right: int) -> int {
    (less(degrees, degrees.len() as int, degrees[right] as int) + equal(
        degrees,
        right,
        degrees[right] as int,
    )) as int
}

pub(crate) open spec fn histogram(degrees: Seq<u8>, counts: Seq<usize>, end: int) -> bool {
    0 < counts.len() <= 64 && 0 <= end <= degrees.len() && forall|d: int|
        0 <= d < counts.len() ==> #[trigger] counts[d] == equal(degrees, end, d)
}

pub(crate) open spec fn prefix_histogram(degrees: Seq<u8>, counts: Seq<usize>, next: int) -> bool {
    0 < counts.len() <= 64 && 0 <= next <= counts.len() && forall|d: int|
        0 <= d < counts.len() ==> #[trigger] counts[d] == if d < next {
            less(degrees, degrees.len() as int, d)
        } else {
            equal(degrees, degrees.len() as int, d)
        }
}

pub(crate) open spec fn scatter_counters(degrees: Seq<u8>, counts: Seq<usize>, end: int) -> bool {
    0 < counts.len() <= 64 && 0 <= end <= degrees.len() && forall|d: int|
        0 <= d < counts.len() ==> #[trigger] counts[d] == less(degrees, degrees.len() as int, d)
            + equal(degrees, end, d)
}

pub(crate) open spec fn order_prefix(degrees: Seq<u8>, order: Seq<u32>, end: int) -> bool {
    order.len() == degrees.len() && 0 <= end <= degrees.len() && (forall|i: int|
        0 <= i < order.len() ==> #[trigger] order[i] < degrees.len()) && (forall|right: int|
        0 <= right < end ==> #[trigger] order[rank(degrees, right)] == right)
}

pub(crate) open spec fn ordered(degrees: Seq<u8>, order: Seq<u32>) -> bool {
    order_prefix(degrees, order, degrees.len() as int) && order.no_duplicates() && forall|
        right: int,
    |
        0 <= right < degrees.len() ==> #[trigger] order.contains(right as u32)
}

pub(crate) proof fn count_bounds(degrees: Seq<u8>, end: int, first: int, last: int)
    requires
        0 <= end <= degrees.len(),
        first <= last,
    ensures
        less(degrees, end, first) <= less(degrees, end, last) <= end,
        equal(degrees, end, first) <= end,
        first <= 0 ==> less(degrees, end, first) == 0,
        less(degrees, end, first + 1) == less(degrees, end, first) + equal(degrees, end, first),
    decreases end,
{
    if end > 0 {
        count_bounds(degrees, end - 1, first, last);
    }
}

pub(crate) proof fn equal_monotone(degrees: Seq<u8>, start: int, end: int, degree: int)
    requires
        0 <= start <= end <= degrees.len(),
    ensures
        equal(degrees, start, degree) <= equal(degrees, end, degree),
    decreases end - start,
{
    if end > start {
        equal_monotone(degrees, start, end - 1, degree);
    }
}

pub(crate) proof fn rank_bound(degrees: Seq<u8>, right: int)
    requires
        0 <= right < degrees.len(),
    ensures
        0 <= rank(degrees, right) < degrees.len(),
{
    let d = degrees[right] as int;
    equal_monotone(degrees, right + 1, degrees.len() as int, d);
    count_bounds(degrees, degrees.len() as int, d, d + 1);
    reveal_with_fuel(equal, 1);
}

pub(crate) proof fn rank_distinct(degrees: Seq<u8>, first: int, second: int)
    requires
        0 <= first < second < degrees.len(),
    ensures
        rank(degrees, first) != rank(degrees, second),
{
    let a = degrees[first] as int;
    let b = degrees[second] as int;
    if a == b {
        equal_monotone(degrees, first + 1, second, a);
        reveal_with_fuel(equal, 1);
    } else if a < b {
        equal_monotone(degrees, first + 1, degrees.len() as int, a);
        count_bounds(degrees, degrees.len() as int, a, a + 1);
        count_bounds(degrees, degrees.len() as int, a + 1, b);
        reveal_with_fuel(equal, 1);
    } else {
        equal_monotone(degrees, second + 1, degrees.len() as int, b);
        count_bounds(degrees, degrees.len() as int, b, b + 1);
        count_bounds(degrees, degrees.len() as int, b + 1, a);
        reveal_with_fuel(equal, 1);
    }
}

pub(crate) proof fn histogram_step(
    degrees: Seq<u8>,
    before: Seq<usize>,
    after: Seq<usize>,
    end: int,
)
    requires
        histogram(degrees, before, end),
        end < degrees.len(),
        degrees[end] < before.len(),
        after == before.update(degrees[end] as int, (before[degrees[end] as int] + 1) as usize),
        before[degrees[end] as int] < usize::MAX,
    ensures
        histogram(degrees, after, end + 1),
{
    assert forall|d: int| 0 <= d < after.len() implies #[trigger] after[d] == equal(
        degrees,
        end + 1,
        d,
    ) by {
        reveal_with_fuel(equal, 1);
    }
}

pub(crate) proof fn prefix_step(degrees: Seq<u8>, before: Seq<usize>, after: Seq<usize>, next: int)
    requires
        prefix_histogram(degrees, before, next),
        next < before.len(),
        after == before.update(next, less(degrees, degrees.len() as int, next) as usize),
        degrees.len() <= 1953,
    ensures
        prefix_histogram(degrees, after, next + 1),
{
    count_bounds(degrees, degrees.len() as int, next, next);
    assert forall|d: int| 0 <= d < after.len() implies #[trigger] after[d] == if d < next + 1 {
        less(degrees, degrees.len() as int, d)
    } else {
        equal(degrees, degrees.len() as int, d)
    } by {}
}

pub(crate) proof fn scatter_step(
    degrees: Seq<u8>,
    before: Seq<usize>,
    after: Seq<usize>,
    order_before: Seq<u32>,
    order_after: Seq<u32>,
    right: int,
)
    requires
        degree_domain(degrees),
        scatter_counters(degrees, before, right),
        order_prefix(degrees, order_before, right),
        right < degrees.len(),
        degrees[right] < before.len(),
        after == before.update(degrees[right] as int, (before[degrees[right] as int] + 1) as usize),
        order_after == order_before.update(rank(degrees, right), right as u32),
        before[degrees[right] as int] < usize::MAX,
    ensures
        scatter_counters(degrees, after, right + 1),
        order_prefix(degrees, order_after, right + 1),
{
    rank_bound(degrees, right);
    assert forall|d: int| 0 <= d < after.len() implies #[trigger] after[d] == less(
        degrees,
        degrees.len() as int,
        d,
    ) + equal(degrees, right + 1, d) by {
        reveal_with_fuel(equal, 1);
    }
    assert forall|i: int| 0 <= i < right + 1 implies #[trigger] order_after[rank(degrees, i)]
        == i by {
        if i < right {
            rank_distinct(degrees, i, right);
        }
    }
}

pub(crate) proof fn complete_order(degrees: Seq<u8>, order: Seq<u32>)
    requires
        degree_domain(degrees),
        order_prefix(degrees, order, degrees.len() as int),
    ensures
        ordered(degrees, order),
{
    assert forall|right: int| 0 <= right < degrees.len() implies #[trigger] order.contains(
        right as u32,
    ) by {
        rank_bound(degrees, right);
        assert(order[rank(degrees, right)] == right as u32);
        assert(exists|i: int| 0 <= i < order.len() && order[i] == right as u32);
    }
    let ids = Seq::new(degrees.len(), |i: int| i as u32);
    assert(ids.no_duplicates());
    ids.unique_seq_to_set();
    assert(order.to_set() =~= ids.to_set()) by {
        assert forall|right: u32| order.to_set().contains(right) implies ids.to_set().contains(
            right,
        ) by {
            let i = choose|i: int| 0 <= i < order.len() && order[i] == right;
            assert(ids[right as int] == right);
        }
        assert forall|right: u32| ids.to_set().contains(right) implies order.to_set().contains(
            right,
        ) by {
            let i = choose|i: int| 0 <= i < ids.len() && ids[i] == right;
            assert(order.contains(right));
        }
    }
    order.lemma_no_dup_set_cardinality();
}

pub(crate) open spec fn source_run(
    edges: Seq<SparseEdge>,
    right: int,
    start: int,
    count: int,
) -> bool {
    0 <= start && 0 <= count && start + count <= edges.len() && (count == 0 ==> start == 0)
        && forall|i: int|
        0 <= i < edges.len() ==> ((#[trigger] edges[i]).right == right <==> start <= i < start
            + count)
}

pub(crate) open(super) spec fn finalize_input(
    scratch: &ConflictFinalizeScratch,
    left: usize,
    right: usize,
) -> bool {
    left <= 1953 && right <= 1953 && scratch.edge_count <= 3969 && conflict_buffers_valid(scratch)
        && scratch.right_degrees@.len() == right && source_groups(
        scratch.edge_buffer@.take(scratch.edge_count as int),
        scratch.right_degrees@,
    ) && forall|i: int|
        0 <= i < scratch.edge_count ==> (#[trigger] scratch.edge_buffer@[i]).left < left
}

pub(crate) open(in crate::optimal) spec fn conflict_buffers_valid(
    scratch: &ConflictFinalizeScratch,
) -> bool {
    scratch.right_degrees.valid() && scratch.adjacency_offsets.valid()
        && scratch.adjacency_edges.valid() && scratch.right_layout.valid()
        && scratch.next_offsets.valid()
}

pub(crate) open spec fn run_start(edges: Seq<SparseEdge>, right: int, count: int) -> int {
    choose|start: int| source_run(edges, right, start, count)
}

pub(crate) proof fn run_start_exists(edges: Seq<SparseEdge>, right: int, count: int)
    requires
        exists|start: int| #[trigger] source_run(edges, right, start, count),
    ensures
        source_run(edges, right, run_start(edges, right, count), count),
{
}

pub(crate) open spec fn source_groups(edges: Seq<SparseEdge>, degrees: Seq<u8>) -> bool {
    degree_domain(degrees) && (forall|i: int|
        0 <= i < edges.len() ==> (#[trigger] edges[i]).right < degrees.len()) && forall|right: int|
        0 <= right < degrees.len() ==> #[trigger] source_run(
            edges,
            right,
            run_start(edges, right, degrees[right] as int),
            (#[trigger] degrees[right]) as int,
        )
}

/// 选择规范起点与原存在式等价；不添加连续组假设。
pub(crate) proof fn run_start_equivalent(edges: Seq<SparseEdge>, right: int, count: int)
    ensures
        source_run(edges, right, run_start(edges, right, count), count) <==> exists|start: int|
         #[trigger]
            source_run(edges, right, start, count),
{
    hide(source_run);
    hide(run_start);
    if exists|start: int| #[trigger] source_run(edges, right, start, count) {
        run_start_exists(edges, right, count);
    }
}

pub(crate) proof fn group_at(edges: Seq<SparseEdge>, degrees: Seq<u8>, right: int)
    requires
        source_groups(edges, degrees),
        0 <= right < degrees.len(),
    ensures
        source_run(
            edges,
            right,
            run_start(edges, right, degrees[right] as int),
            degrees[right] as int,
        ),
{
    hide(run_start);
    hide(source_run);
    let count = degrees[right] as int;
    assert(count < 64);
}

pub(crate) open spec fn group_starts(
    edges: Seq<SparseEdge>,
    degrees: Seq<u8>,
    starts: Seq<u32>,
) -> bool {
    starts.len() == degrees.len() && forall|right: int|
        0 <= right < degrees.len() ==> source_run(
            edges,
            right,
            (#[trigger] starts[right]) as int,
            degrees[right] as int,
        )
}

pub(crate) proof fn starts_complete(edges: Seq<SparseEdge>, degrees: Seq<u8>, starts: Seq<u32>)
    requires
        source_groups(edges, degrees),
        starts.len() == degrees.len(),
        crate::chord_graph::proof::starts_match(edges, starts, edges.len() as int),
    ensures
        group_starts(edges, degrees, starts),
{
    assert forall|right: int| 0 <= right < degrees.len() implies source_run(
        edges,
        right,
        #[trigger] starts[right] as int,
        degrees[right] as int,
    ) by {
        let start = run_start(edges, right, degrees[right] as int);
        group_at(edges, degrees, right);
        if degrees[right] > 0 {
            assert(edges[start].right == right);
            assert(starts[right] <= start);
            assert(edges[starts[right] as int].right == right);
            assert(start <= starts[right]);
        } else {
            assert(forall|i: int| 0 <= i < edges.len() ==> (#[trigger] edges[i]).right != right);
            assert(starts[right] == 0);
        }
    }
}

pub(crate) proof fn groups_contiguous(edges: Seq<SparseEdge>, degrees: Seq<u8>)
    requires
        source_groups(edges, degrees),
    ensures
        crate::chord_graph::proof::grouped_right(edges),
{
    assert forall|i: int, j: int, k: int|
        #![auto]
        0 <= i < j < k < edges.len() && edges[i].right == edges[k].right implies edges[j].right
        == edges[i].right by {
        let r = edges[i].right as int;
        let start = run_start(edges, r, degrees[r] as int);
        group_at(edges, degrees, r);
    }
}

pub(crate) open spec fn pair_count(edges: Seq<SparseEdge>, end: int, left: int, right: int) -> int
    recommends
        0 <= end <= edges.len(),
    decreases end,
{
    if end <= 0 {
        0
    } else {
        pair_count(edges, end - 1, left, right) + if edges[end - 1].left == left && edges[end
            - 1].right == right {
            1int
        } else {
            0int
        }
    }
}

pub(crate) open spec fn picked(edges: Seq<SparseEdge>, end: int, done: Set<u32>, left: int) -> int
    recommends
        0 <= end <= edges.len(),
    decreases end,
{
    if end <= 0 {
        0
    } else {
        picked(edges, end - 1, done, left) + if edges[end - 1].left == left && done.contains(
            edges[end - 1].right as u32,
        ) {
            1int
        } else {
            0int
        }
    }
}

pub(crate) proof fn picked_bound(edges: Seq<SparseEdge>, end: int, done: Set<u32>, left: int)
    requires
        0 <= end <= edges.len(),
    ensures
        0 <= picked(edges, end, done, left) <= crate::chord_graph::proof::equal_count(
            edges,
            end,
            left,
        ),
    decreases end,
{
    if end > 0 {
        picked_bound(edges, end - 1, done, left);
    }
    reveal_with_fuel(crate::chord_graph::proof::count_below, 1);
}

pub(crate) proof fn picked_empty(edges: Seq<SparseEdge>, end: int, left: int)
    requires
        0 <= end <= edges.len(),
    ensures
        picked(edges, end, Set::empty(), left) == 0,
    decreases end,
{
    if end > 0 {
        picked_empty(edges, end - 1, left);
    }
}

pub(crate) proof fn picked_insert(
    edges: Seq<SparseEdge>,
    end: int,
    done: Set<u32>,
    left: int,
    right: u32,
)
    requires
        0 <= end <= edges.len(),
        !done.contains(right),
    ensures
        picked(edges, end, done.insert(right), left) == picked(edges, end, done, left) + pair_count(
            edges,
            end,
            left,
            right as int,
        ),
    decreases end,
{
    if end > 0 {
        picked_insert(edges, end - 1, done, left, right);
    }
}

pub(crate) proof fn picked_all(edges: Seq<SparseEdge>, end: int, done: Set<u32>, left: int)
    requires
        0 <= end <= edges.len(),
        forall|i: int| 0 <= i < end ==> done.contains((#[trigger] edges[i]).right as u32),
    ensures
        picked(edges, end, done, left) == crate::chord_graph::proof::equal_count(edges, end, left),
    decreases end,
{
    if end > 0 {
        picked_all(edges, end - 1, done, left);
    }
    reveal_with_fuel(crate::chord_graph::proof::count_below, 1);
}

pub(crate) proof fn pair_prefix(
    first: Seq<SparseEdge>,
    second: Seq<SparseEdge>,
    end: int,
    left: int,
    right: int,
)
    requires
        0 <= end <= first.len(),
        end <= second.len(),
        forall|i: int| 0 <= i < end ==> #[trigger] first[i] == #[trigger] second[i],
    ensures
        pair_count(first, end, left, right) == pair_count(second, end, left, right),
    decreases end,
{
    if end > 0 {
        pair_prefix(first, second, end - 1, left, right);
    }
}

pub(crate) proof fn pair_split(edges: Seq<SparseEdge>, end: int, split: int, left: int, right: int)
    requires
        0 <= split <= end <= edges.len(),
    ensures
        pair_count(edges, end, left, right) == pair_count(edges, split, left, right) + pair_count(
            edges.subrange(split, end),
            end - split,
            left,
            right,
        ),
    decreases end - split,
{
    if end > split {
        pair_split(edges, end - 1, split, left, right);
        let before = edges.subrange(split, end - 1);
        let current = edges.subrange(split, end);
        pair_prefix(before, current, end - split - 1, left, right);
        assert(current[end - split - 1] == edges[end - 1]);
    }
}

pub(crate) proof fn pair_same(edges: Seq<SparseEdge>, end: int, left: int, right: int, same: bool)
    requires
        0 <= end <= edges.len(),
        forall|i: int| 0 <= i < end ==> ((#[trigger] edges[i]).right == right) == same,
    ensures
        pair_count(edges, end, left, right) == if same {
            crate::chord_graph::proof::equal_count(edges, end, left)
        } else {
            0
        },
    decreases end,
{
    if end > 0 {
        pair_same(edges, end - 1, left, right, same);
    }
    reveal_with_fuel(crate::chord_graph::proof::count_below, 1);
}

pub(crate) proof fn group_count(
    edges: Seq<SparseEdge>,
    left: int,
    right: int,
    start: int,
    count: int,
)
    requires
        source_run(edges, right, start, count),
    ensures
        pair_count(edges, edges.len() as int, left, right)
            == crate::chord_graph::proof::equal_count(
            edges.subrange(start, start + count),
            count,
            left,
        ),
{
    let rest = edges.subrange(start, edges.len() as int);
    let group = edges.subrange(start, start + count);
    let before = edges.subrange(0, start);
    let after = edges.subrange(start + count, edges.len() as int);
    pair_split(edges, edges.len() as int, start, left, right);
    pair_split(rest, rest.len() as int, count, left, right);
    pair_split(edges, start, 0, left, right);
    assert(rest.subrange(0, count) =~= group);
    assert(rest.subrange(count, rest.len() as int) =~= after);
    pair_prefix(edges, before, start, left, right);
    pair_prefix(rest, group, count, left, right);
    assert forall|i: int| 0 <= i < before.len() implies (#[trigger] before[i]).right != right by {}
    assert forall|i: int| 0 <= i < group.len() implies (#[trigger] group[i]).right == right by {}
    assert forall|i: int| 0 <= i < after.len() implies (#[trigger] after[i]).right != right by {}
    pair_same(before, before.len() as int, left, right, false);
    pair_same(group, group.len() as int, left, right, true);
    pair_same(after, after.len() as int, left, right, false);
}

pub(crate) open spec fn row_count(values: Seq<u16>, begin: int, end: int, right: int) -> int
    recommends
        0 <= begin <= end <= values.len(),
    decreases end - begin,
{
    if end <= begin {
        0
    } else {
        row_count(values, begin, end - 1, right) + if values[end - 1] == right {
            1int
        } else {
            0int
        }
    }
}

pub(crate) proof fn row_prefix(before: Seq<u16>, after: Seq<u16>, begin: int, end: int, right: int)
    requires
        0 <= begin <= end <= before.len(),
        end <= after.len(),
        forall|i: int| begin <= i < end ==> #[trigger] before[i] == #[trigger] after[i],
    ensures
        row_count(before, begin, end, right) == row_count(after, begin, end, right),
    decreases end - begin,
{
    if end > begin {
        row_prefix(before, after, begin, end - 1, right);
    }
}

pub(crate) proof fn row_append(
    before: Seq<u16>,
    after: Seq<u16>,
    begin: int,
    middle: int,
    end: int,
    value: int,
    right: int,
)
    requires
        0 <= begin <= middle <= end <= before.len(),
        end <= after.len(),
        forall|i: int|
            begin <= i < end ==> #[trigger] after[i] == if middle <= i {
                value
            } else {
                before[i] as int
            },
    ensures
        row_count(after, begin, end, right) == row_count(before, begin, middle, right) + if right
            == value {
            end - middle
        } else {
            0
        },
    decreases end - middle,
{
    if end > middle {
        row_append(before, after, begin, middle, end - 1, value, right);
    } else {
        row_prefix(before, after, begin, middle, right);
    }
}

pub(crate) open spec fn csr_shape(
    edges: Seq<SparseEdge>,
    degrees: Seq<u8>,
    starts: Seq<u32>,
    order: Seq<u32>,
    offsets: Seq<u16>,
    length: nat,
) -> bool {
    edges.len() <= 3969 && offsets.len() > 0 && offsets.len() <= 1954 && length == edges.len()
        && source_groups(edges, degrees) && group_starts(edges, degrees, starts) && ordered(
        degrees,
        order,
    ) && (forall|i: int|
        0 <= i < edges.len() ==> (#[trigger] edges[i]).left as int + 1 < offsets.len())
        && crate::chord_graph::proof::offsets_match(edges, offsets)
        && crate::chord_graph::proof::offsets_shape(edges, offsets)
}

pub(crate) open spec fn csr_source(
    edges: Seq<SparseEdge>,
    degrees: Seq<u8>,
    layout: Seq<u32>,
    offsets: Seq<u16>,
    length: nat,
) -> bool {
    edges.len() <= 3969 && offsets.len() > 0 && offsets.len() <= 1954 && length == edges.len()
        && source_groups(edges, degrees) && layout.len() == 2 * degrees.len()
        && crate::chord_graph::proof::starts_match(
        edges,
        layout.take(degrees.len() as int),
        edges.len() as int,
    ) && (forall|i: int| degrees.len() <= i < layout.len() ==> #[trigger] layout[i] < degrees.len())
        && (forall|i: int|
        0 <= i < edges.len() ==> (#[trigger] edges[i]).left as int + 1 < offsets.len())
        && crate::chord_graph::proof::offsets_match(edges, offsets)
        && crate::chord_graph::proof::offsets_shape(edges, offsets)
}

pub(crate) open spec fn scattered(
    edges: Seq<SparseEdge>,
    order: Seq<u32>,
    offsets: Seq<u16>,
    cursors: Seq<u16>,
    output: Seq<u16>,
    next: int,
    right_size: nat,
) -> bool {
    0 <= next <= order.len() && offsets.len() == cursors.len() + 1 && output.len() == edges.len()
        && forall|left: int|
        0 <= left < cursors.len() ==> offsets[left] <= #[trigger] cursors[left] <= offsets[left + 1]
            && cursors[left] as int == offsets[left] as int + picked(
            edges,
            edges.len() as int,
            order.take(next).to_set(),
            left,
        ) && (forall|right: int|
            0 <= right < right_size ==> row_count(
                output,
                offsets[left] as int,
                cursors[left] as int,
                right,
            ) == if order.take(next).contains(right as u32) {
                pair_count(edges, edges.len() as int, left, right)
            } else {
                0
            }) && (forall|i: int|
            offsets[left] <= i < cursors[left] ==> #[trigger] output[i] < right_size)
}

pub(crate) open spec fn csr_exact(
    source: Seq<SparseEdge>,
    offsets: Seq<u16>,
    output: Seq<u16>,
    right_size: nat,
) -> bool {
    crate::chord_graph::proof::offsets_match(source, offsets)
        && crate::chord_graph::proof::offsets_shape(source, offsets) && output.len() == source.len()
        && forall|left: int|
        #![trigger offsets[left]]
        0 <= left < offsets.len() - 1 ==> (forall|right: int|
            0 <= right < right_size ==> row_count(
                output,
                offsets[left] as int,
                offsets[left + 1] as int,
                right,
            ) == pair_count(source, source.len() as int, left, right)) && (forall|i: int|
            offsets[left] <= i < offsets[left + 1] ==> #[trigger] output[i] < right_size)
}

pub(crate) proof fn offsets_bounded(edges: Seq<SparseEdge>, offsets: Seq<u16>)
    requires
        crate::chord_graph::proof::offsets_match(edges, offsets),
    ensures
        forall|i: int| 0 <= i < offsets.len() ==> #[trigger] offsets[i] <= edges.len(),
{
    assert forall|i: int| 0 <= i < offsets.len() implies #[trigger] offsets[i] <= edges.len() by {
        crate::chord_graph::proof::count_bound(edges, edges.len() as int, i);
    }
}

pub(crate) proof fn scatter_begin(
    edges: Seq<SparseEdge>,
    degrees: Seq<u8>,
    starts: Seq<u32>,
    order: Seq<u32>,
    offsets: Seq<u16>,
    cursors: Seq<u16>,
    output: Seq<u16>,
)
    requires
        csr_shape(edges, degrees, starts, order, offsets, output.len()),
        cursors == offsets.take(offsets.len() as int - 1),
    ensures
        scattered(edges, order, offsets, cursors, output, 0, degrees.len()),
{
    assert(order.take(0).to_set() =~= Set::<u32>::empty());
    assert forall|left: int| 0 <= left < cursors.len() implies cursors[left] as int
        == offsets[left] as int + picked(
        edges,
        edges.len() as int,
        order.take(0).to_set(),
        left,
    ) by {
        picked_empty(edges, edges.len() as int, left);
    }
}

pub(crate) proof fn scatter_ready(
    edges: Seq<SparseEdge>,
    degrees: Seq<u8>,
    starts: Seq<u32>,
    order: Seq<u32>,
    offsets: Seq<u16>,
    cursors: Seq<u16>,
    output: Seq<u16>,
    next: int,
)
    requires
        csr_shape(edges, degrees, starts, order, offsets, output.len()),
        scattered(edges, order, offsets, cursors, output, next, degrees.len()),
        next < order.len(),
    ensures
        crate::chord_graph::proof::scatter_inputs(
            edges.subrange(
                starts[order[next] as int] as int,
                starts[order[next] as int] as int + degrees[order[next] as int] as int,
            ),
            order[next] as u16,
            offsets,
            cursors,
            output.len(),
        ),
{
    let right = order[next] as int;
    let start = starts[right] as int;
    let count = degrees[right] as int;
    let done = order.take(next).to_set();
    let group = edges.subrange(start, start + count);
    offsets_bounded(edges, offsets);
    assert(!done.contains(right as u32));
    assert forall|i: int, j: int| 0 <= i <= j < offsets.len() implies #[trigger] offsets[i]
        <= #[trigger] offsets[j] by {
        crate::chord_graph::proof::count_monotone(edges, edges.len() as int, i, j);
    }
    assert forall|left: int| 0 <= left < cursors.len() implies offsets[left]
        <= #[trigger] cursors[left] && cursors[left] as int
        + crate::chord_graph::proof::equal_count(group, count, left) <= offsets[left + 1] by {
        picked_insert(edges, edges.len() as int, done, left, right as u32);
        picked_bound(edges, edges.len() as int, done.insert(right as u32), left);
        group_count(edges, left, right, start, count);
    }
}

pub(crate) proof fn scatter_next(
    edges: Seq<SparseEdge>,
    degrees: Seq<u8>,
    starts: Seq<u32>,
    order: Seq<u32>,
    offsets: Seq<u16>,
    before: Seq<u16>,
    previous: Seq<u16>,
    cursors: Seq<u16>,
    output: Seq<u16>,
    next: int,
)
    requires
        csr_shape(edges, degrees, starts, order, offsets, previous.len()),
        scattered(edges, order, offsets, before, previous, next, degrees.len()),
        next < order.len(),
        crate::chord_graph::proof::scatter_state(
            edges.subrange(
                starts[order[next] as int] as int,
                starts[order[next] as int] as int + degrees[order[next] as int] as int,
            ),
            order[next] as u16,
            offsets,
            before,
            previous,
            cursors,
            output,
            degrees[order[next] as int] as int,
        ),
    ensures
        scattered(edges, order, offsets, cursors, output, next + 1, degrees.len()),
{
    let right = order[next] as int;
    let start = starts[right] as int;
    let count = degrees[right] as int;
    let done = order.take(next).to_set();
    let group = edges.subrange(start, start + count);
    offsets_bounded(edges, offsets);
    assert(order.take(next + 1) =~= order.take(next).push(order[next]));
    assert(order.take(next + 1).to_set() =~= done.insert(right as u32));
    assert(!done.contains(right as u32));
    assert forall|left: int| 0 <= left < cursors.len() implies offsets[left]
        <= #[trigger] cursors[left] <= offsets[left + 1] && before[left] <= cursors[left]
        && cursors[left] as int == offsets[left] as int + picked(
        edges,
        edges.len() as int,
        order.take(next + 1).to_set(),
        left,
    ) by {
        group_count(edges, left, right, start, count);
        crate::chord_graph::proof::equal_count_monotone(group, 0, count, left);
        picked_insert(edges, edges.len() as int, done, left, right as u32);
        picked_bound(edges, edges.len() as int, done.insert(right as u32), left);
    }
    assert forall|left: int, query: int|
        0 <= left < cursors.len() && 0 <= query < degrees.len() implies #[trigger] row_count(
        output,
        offsets[left] as int,
        cursors[left] as int,
        query,
    ) == if order.take(next + 1).contains(query as u32) {
        pair_count(edges, edges.len() as int, left, query)
    } else {
        0
    } by {
        group_count(edges, left, right, start, count);
        assert(0 <= offsets[left] <= before[left] <= cursors[left] <= previous.len());
        assert forall|i: int| offsets[left] <= i < cursors[left] implies #[trigger] output[i]
            == if before[left] <= i {
            right
        } else {
            previous[i] as int
        } by {}
        row_append(
            previous,
            output,
            offsets[left] as int,
            before[left] as int,
            cursors[left] as int,
            right,
            query,
        );
    }
    assert forall|left: int, i: int|
        #![trigger cursors[left], output[i]]
        0 <= left < cursors.len() && offsets[left] <= i < cursors[left] implies output[i]
        < degrees.len() by {}
}

pub(crate) proof fn scatter_complete(
    edges: Seq<SparseEdge>,
    degrees: Seq<u8>,
    starts: Seq<u32>,
    order: Seq<u32>,
    offsets: Seq<u16>,
    cursors: Seq<u16>,
    output: Seq<u16>,
)
    requires
        csr_shape(edges, degrees, starts, order, offsets, output.len()),
        scattered(edges, order, offsets, cursors, output, order.len() as int, degrees.len()),
    ensures
        csr_exact(edges, offsets, output, degrees.len()),
        forall|left: int|
            0 <= left < cursors.len() ==> #[trigger] cursors[left] == offsets[left + 1],
{
    assert(order.take(order.len() as int) == order);
    assert forall|left: int| 0 <= left < cursors.len() implies #[trigger] cursors[left]
        == offsets[left + 1] by {
        assert forall|i: int| 0 <= i < edges.len() implies order.to_set().contains(
            (#[trigger] edges[i]).right as u32,
        ) by {}
        picked_all(edges, edges.len() as int, order.to_set(), left);
    }
    assert forall|left: int, right: int|
        0 <= left < offsets.len() - 1 && 0 <= right < degrees.len() implies #[trigger] row_count(
        output,
        offsets[left] as int,
        offsets[left + 1] as int,
        right,
    ) == pair_count(edges, edges.len() as int, left, right) by {
        assert(order.contains(right as u32));
        assert(cursors[left] == offsets[left + 1]);
        assert(row_count(output, offsets[left] as int, cursors[left] as int, right) == pair_count(
            edges,
            edges.len() as int,
            left,
            right,
        ));
    }
    assert forall|left: int, i: int|
        #![trigger offsets[left], output[i]]
        0 <= left < offsets.len() - 1 && offsets[left] <= i < offsets[left + 1] implies output[i]
        < degrees.len() by {
        assert(cursors[left] == offsets[left + 1]);
    }
}

pub(crate) open spec fn degree_sum(degrees: Seq<u8>, end: int) -> int
    recommends
        0 <= end <= degrees.len(),
    decreases end,
{
    if end <= 0 {
        0
    } else {
        degree_sum(degrees, end - 1) + degrees[end - 1] as int
    }
}

pub(crate) proof fn degree_sum_bound(degrees: Seq<u8>, end: int)
    requires
        degree_domain(degrees),
        0 <= end <= degrees.len(),
    ensures
        0 <= degree_sum(degrees, end) <= 63 * end,
    decreases end,
{
    if end > 0 {
        degree_sum_bound(degrees, end - 1);
    }
}

pub(crate) open spec fn right_count(edges: Seq<SparseEdge>, end: int, right: int) -> int
    recommends
        0 <= end <= edges.len(),
    decreases end,
{
    if end <= 0 {
        0
    } else {
        right_count(edges, end - 1, right) + if edges[end - 1].right == right {
            1int
        } else {
            0int
        }
    }
}

pub(crate) proof fn run_count(edges: Seq<SparseEdge>, right: int, start: int, count: int, end: int)
    requires
        source_run(edges, right, start, count),
        0 <= end <= edges.len(),
    ensures
        right_count(edges, end, right) == if end <= start {
            0
        } else if end <= start + count {
            end - start
        } else {
            count
        },
    decreases end,
{
    if end > 0 {
        run_count(edges, right, start, count, end - 1);
    }
}

pub(crate) open spec fn right_sum(edges: Seq<SparseEdge>, end: int, limit: int) -> int
    recommends
        0 <= end <= edges.len(),
        0 <= limit,
    decreases limit,
{
    if limit <= 0 {
        0
    } else {
        right_sum(edges, end, limit - 1) + right_count(edges, end, limit - 1)
    }
}

pub(crate) proof fn right_sum_step(edges: Seq<SparseEdge>, end: int, limit: int)
    requires
        0 <= end < edges.len(),
        0 <= limit,
    ensures
        right_sum(edges, end + 1, limit) == right_sum(edges, end, limit) + if edges[end].right
            < limit {
            1int
        } else {
            0int
        },
    decreases limit,
{
    if limit > 0 {
        right_sum_step(edges, end, limit - 1);
    }
}

pub(crate) proof fn right_sum_all(edges: Seq<SparseEdge>, end: int, limit: int)
    requires
        0 <= end <= edges.len(),
        0 <= limit,
        forall|i: int| 0 <= i < end ==> (#[trigger] edges[i]).right < limit,
    ensures
        right_sum(edges, end, limit) == end,
    decreases end,
{
    if end > 0 {
        right_sum_all(edges, end - 1, limit);
        right_sum_step(edges, end - 1, limit);
    } else {
        right_sum_zero(edges, limit);
    }
}

pub(crate) proof fn right_sum_zero(edges: Seq<SparseEdge>, limit: int)
    requires
        0 <= limit,
    ensures
        right_sum(edges, 0, limit) == 0,
    decreases limit,
{
    if limit > 0 {
        right_sum_zero(edges, limit - 1);
    }
}

pub(crate) proof fn degree_sum_source(edges: Seq<SparseEdge>, degrees: Seq<u8>, end: int)
    requires
        source_groups(edges, degrees),
        0 <= end <= degrees.len(),
    ensures
        degree_sum(degrees, end) == right_sum(edges, edges.len() as int, end),
    decreases end,
{
    if end > 0 {
        degree_sum_source(edges, degrees, end - 1);
        let start = run_start(edges, end - 1, degrees[end - 1] as int);
        run_count(edges, end - 1, start, degrees[end - 1] as int, edges.len() as int);
    }
}

pub(crate) proof fn groups_total(edges: Seq<SparseEdge>, degrees: Seq<u8>)
    requires
        source_groups(edges, degrees),
    ensures
        degree_sum(degrees, degrees.len() as int) == edges.len(),
{
    degree_sum_source(edges, degrees, degrees.len() as int);
    right_sum_all(edges, edges.len() as int, degrees.len() as int);
}

#[cfg(reject_csr_order_duplicate)]
fn reject_csr_order_duplicate() {
    let degrees = [2u8, 1, 2];
    let mut order = [0u32;3];
    sort_rights(&degrees, &mut order);
    assert(order[0] == order[1]);
}

fn csr_two_groups_with_unused_right() {
    let mut scratch = ConflictFinalizeScratch::new();
    scratch.right_degrees.push(1);
    scratch.right_degrees.push(0);
    scratch.right_degrees.push(1);
    scratch.edge_buffer[0] = SparseEdge { left: 0, right: 2 };
    scratch.edge_buffer[1] = SparseEdge { left: 1, right: 0 };
    scratch.edge_count = 2;
    #[cfg(reject_csr_wrong_degree)]
    {
        *get_mut(&mut scratch.right_degrees, 2) = 2;
    }
    let ghost source = scratch.edge_buffer@.take(2);
    assert(source_run(source, 0, 1, 1));
    assert(source_run(source, 1, 0, 0));
    assert(source_run(source, 2, 0, 1));
    assert forall|right: int| 0 <= right < 3 implies exists|start: int| #[trigger]
        source_run(source, right, start, (#[trigger] scratch.right_degrees@[right]) as int) by {
        if right == 0 {
            assert(source_run(source, right, 1, scratch.right_degrees@[right] as int));
        } else {
            assert(source_run(source, right, 0, scratch.right_degrees@[right] as int));
        }
    }
    assert(scratch.right_degrees@ =~= seq![1u8, 0, 1]);
    assert(source_groups(source, scratch.right_degrees@));
    assert(scratch.right_degrees.valid());
    assert(scratch.adjacency_offsets.valid());
    assert(scratch.adjacency_edges.valid());
    assert(scratch.right_layout.valid());
    assert(scratch.next_offsets.valid());
    assert(forall|i: int| 0 <= i < 2 ==> (#[trigger] scratch.edge_buffer@[i]).left < 2);
    assert(finalize_input(&scratch, 2, 3));
    let (csr, degrees) = build_sparse_adjacency_in_scratch(2, 3, &mut scratch);
    reveal_with_fuel(crate::chord_graph::proof::count_below, 3);
    assert(csr.offsets@.len() == 3);
    assert(csr.offsets[0] == 0);
    assert(csr.offsets[1] == 1);
    assert(csr.offsets[2] == 2);
    assert(csr.offsets@ =~= seq![0u16, 1, 2]);
    assert(degrees@ =~= seq![1u8, 0, 1]);
    assert(row_count(csr.edges@, 0, 1, 2) == pair_count(source, 2, 0, 2));
    assert(row_count(csr.edges@, 1, 2, 0) == pair_count(source, 2, 1, 0));
    reveal_with_fuel(pair_count, 3);
    reveal_with_fuel(row_count, 2);
    assert(csr.edges[0] == 2);
    assert(csr.edges[1] == 0);
    #[cfg(reject_csr_pair_loss)]
    assert(csr.edges[0] == 0);
    #[cfg(reject_csr_source_frame)]
    assert(scratch.edge_count == 0);
}

} // verus!
}

#[cfg(verus_only)]
pub(crate) mod sweep {
    //! 降序事件链、闭端点活跃 owner 与实际边前缀。

    use super::proof as graph;
    use super::{ConflictFinalizeScratch, SparseEdge, ValuedChord};
    use vstd::prelude::*;

    verus! {

broadcast use vstd::seq_lib::group_seq_properties;

pub(crate) open spec fn bit(mask: u64, y: int) -> bool {
    0 <= y < 64 && ((mask >> (y as u64)) & 1) == 1
}

pub(crate) proof fn same_line(chords: Seq<ValuedChord>, vertical: bool, a: int, b: int, t: int)
    requires
        graph::chords_valid(chords, vertical),
        0 <= a < chords.len(),
        0 <= b < chords.len(),
        chords[a].line() == chords[b].line(),
        chords[a].start() <= t <= chords[a].end(),
        chords[b].start() <= t <= chords[b].end(),
    ensures
        a == b,
{
    if a < b {
    } else if b < a {
    } else {
    }
}

pub(crate) proof fn chord_capacity(chords: Seq<ValuedChord>, vertical: bool)
    requires
        graph::chords_valid(chords, vertical),
    ensures
        chords.len() <= 1953,
{
    broadcast use vstd::set_lib::group_set_properties;
    broadcast use Set::lemma_map_contains;

    let input = Set::<int>::range(0, chords.len() as int);
    let f = |i: int| (chords[i].line() - 1) * 31 + (chords[i].start() - 1) / 2;
    let slots = Set::<int>::range(0, 1953);
    assert(input.injective_on(f)) by {
        assert forall|a: int, b: int|
            input.contains(a) && input.contains(b) && #[trigger] f(a) == #[trigger] f(b) implies a
            == b by {
            assert(chords[a].well_formed(vertical) && chords[b].well_formed(vertical));
            let sa = chords[a].start();
            let sb = chords[b].start();
            assert((sa - 1) / 2 < 31 && (sb - 1) / 2 < 31);
            assert(chords[a].line() == chords[b].line());
            if sa <= sb {
                same_line(chords, vertical, a, b, sb);
            } else {
                same_line(chords, vertical, a, b, sa);
            }
        }
    }
    let output = input.map(f);
    vstd::set_lib::lemma_int_range(0, chords.len() as int);
    vstd::set_lib::lemma_int_range(0, 1953);
    vstd::set_lib::lemma_map_size(input, output, f);
    assert(output.subset_of(slots)) by {
        assert forall|s: int| #[trigger] output.contains(s) implies slots.contains(s) by {
            let i = choose|i: int| input.contains(i) && #[trigger] f(i) == s;
            assert(chords[i].well_formed(vertical));
        }
    }
    vstd::set_lib::lemma_len_subset(output, slots);
}

pub(crate) open spec fn edges_valid(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    edges: Seq<SparseEdge>,
) -> bool {
    edges.no_duplicates() && forall|p: int|
        0 <= p < edges.len() ==> (#[trigger] edges[p]).left < horizontal.len() && edges[p].right
            < vertical.len() && graph::closed_conflict(
            horizontal[edges[p].left as int],
            vertical[edges[p].right as int],
        )
}

proof fn point_injective(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    a: SparseEdge,
    b: SparseEdge,
)
    requires
        graph::graph_chords_valid(horizontal, vertical),
        a.left < horizontal.len(),
        b.left < horizontal.len(),
        a.right < vertical.len(),
        b.right < vertical.len(),
        graph::closed_conflict(horizontal[a.left as int], vertical[a.right as int]),
        graph::closed_conflict(horizontal[b.left as int], vertical[b.right as int]),
        horizontal[a.left as int].line() == horizontal[b.left as int].line(),
        vertical[a.right as int].line() == vertical[b.right as int].line(),
    ensures
        a == b,
{
    same_line(horizontal, false, a.left as int, b.left as int, vertical[a.right as int].line());
    same_line(vertical, true, a.right as int, b.right as int, horizontal[a.left as int].line());
}

pub(crate) proof fn edge_capacity(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    edges: Seq<SparseEdge>,
)
    requires
        graph::graph_chords_valid(horizontal, vertical),
        edges_valid(horizontal, vertical, edges),
    ensures
        edges.len() <= 3969,
{
    broadcast use vstd::set_lib::group_set_properties;
    broadcast use Set::lemma_map_contains;

    let input = Set::<int>::range(0, edges.len() as int);
    let f = |p: int|
        (vertical[edges[p].right as int].line() - 1) * 63 + horizontal[edges[p].left as int].line()
            - 1;
    let slots = Set::<int>::range(0, 3969);
    let output = input.map(f);
    assert(input.injective_on(f)) by {
        assert forall|a: int, b: int|
            input.contains(a) && input.contains(b) && #[trigger] f(a) == #[trigger] f(b) implies a
            == b by {
            let ea = edges[a];
            let eb = edges[b];
            assert(horizontal[ea.left as int].well_formed(false)
                && horizontal[eb.left as int].well_formed(false));
            assert(vertical[ea.right as int].well_formed(true)
                && vertical[eb.right as int].well_formed(true));
            assert(horizontal[ea.left as int].line() == horizontal[eb.left as int].line());
            assert(vertical[ea.right as int].line() == vertical[eb.right as int].line());
            point_injective(horizontal, vertical, ea, eb);
        }
    }
    vstd::set_lib::lemma_int_range(0, edges.len() as int);
    vstd::set_lib::lemma_int_range(0, 3969);
    vstd::set_lib::lemma_map_size(input, output, f);
    assert(output.subset_of(slots)) by {
        assert forall|s: int| #[trigger] output.contains(s) implies slots.contains(s) by {
            let p = choose|p: int| input.contains(p) && #[trigger] f(p) == s;
            assert(horizontal[edges[p].left as int].well_formed(false));
            assert(vertical[edges[p].right as int].well_formed(true));
        }
    }
    vstd::set_lib::lemma_len_subset(output, slots);
}

/// kind=0/1 为水平 start/end，kind=2 为竖向 query。
pub(crate) open spec fn coordinate(chord: ValuedChord, kind: int) -> int {
    if kind == 0 {
        chord.start()
    } else if kind == 1 {
        chord.end()
    } else {
        chord.line()
    }
}

pub(crate) open spec fn last(chords: Seq<ValuedChord>, kind: int, count: int, x: int) -> int
    decreases count,
{
    if count <= 0 {
        -1
    } else if coordinate(chords[count - 1], kind) == x {
        count - 1
    } else {
        last(chords, kind, count - 1, x)
    }
}

pub(crate) proof fn last_properties(chords: Seq<ValuedChord>, kind: int, count: int, x: int)
    requires
        0 <= count <= chords.len(),
    ensures
        -1 <= last(chords, kind, count, x) < count,
        last(chords, kind, count, x) >= 0 ==> coordinate(chords[last(chords, kind, count, x)], kind)
            == x,
        forall|i: int|
            last(chords, kind, count, x) < i < count ==> #[trigger] coordinate(chords[i], kind)
                != x,
    decreases count,
{
    if count > 0 {
        last_properties(chords, kind, count - 1, x);
    }
}

pub(crate) open spec fn encoded(index: int) -> u16 {
    if index < 0 {
        65535u16
    } else {
        index as u16
    }
}

pub(crate) open spec fn cursor(index: u16) -> int {
    if index == 65535 {
        -1
    } else {
        index as int
    }
}

pub(crate) open spec fn heads(
    chords: Seq<ValuedChord>,
    kind: int,
    count: int,
    heads: Seq<u16>,
) -> bool {
    heads.len() == 65 && forall|x: int|
        0 <= x < 65 ==> #[trigger] heads[x] == encoded(last(chords, kind, count, x))
}

pub(crate) open spec fn links(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    layout: Seq<u32>,
    h: int,
    v: int,
) -> bool {
    layout.len() == horizontal.len() + vertical.len() && 0 <= h <= horizontal.len() && 0 <= v
        <= vertical.len() && (forall|i: int|
        0 <= i < h ==> #[trigger] layout[i] == ((encoded(
            last(horizontal, 0, i, horizontal[i].start()),
        ) as u32) | ((encoded(last(horizontal, 1, i, horizontal[i].end())) as u32) << 16))) && (
    forall|i: int|
        0 <= i < v ==> #[trigger] layout[horizontal.len() as int + i] == encoded(
            last(vertical, 2, i, vertical[i].line()),
        ) as u32)
}

pub(crate) open(in crate::optimal) spec fn events(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    scratch: &ConflictFinalizeScratch,
) -> bool {
    graph::graph_chords_valid(horizontal, vertical) && horizontal.len() <= 1953 && vertical.len()
        <= 1953 && scratch.right_layout.valid() && links(
        horizontal,
        vertical,
        scratch.right_layout@,
        horizontal.len() as int,
        vertical.len() as int,
    ) && heads(horizontal, 0, horizontal.len() as int, scratch.horizontal_start_heads@) && heads(
        horizontal,
        1,
        horizontal.len() as int,
        scratch.horizontal_end_heads@,
    ) && heads(vertical, 2, vertical.len() as int, scratch.vertical_query_heads@)
}

pub(crate) proof fn head_cursor(chords: Seq<ValuedChord>, kind: int, count: int, x: int, head: u16)
    requires
        0 <= count <= chords.len(),
        count <= 1953,
        head == encoded(last(chords, kind, count, x)),
    ensures
        -1 <= cursor(head) < count,
        head != 65535 ==> coordinate(chords[cursor(head)], kind) == x,
        forall|i: int| cursor(head) < i < count ==> #[trigger] coordinate(chords[i], kind) != x,
{
    last_properties(chords, kind, count, x);
}

pub(crate) proof fn next_cursor(chords: Seq<ValuedChord>, kind: int, current: int, x: int)
    requires
        0 <= current < chords.len(),
        current <= 1953,
        coordinate(chords[current], kind) == x,
    ensures
        -1 <= cursor(encoded(last(chords, kind, current, x))) < current,
        cursor(encoded(last(chords, kind, current, x))) >= 0 ==> coordinate(
            chords[cursor(encoded(last(chords, kind, current, x)))],
            kind,
        ) == x,
        forall|i: int|
            cursor(encoded(last(chords, kind, current, x))) < i < current ==> #[trigger] coordinate(
                chords[i],
                kind,
            ) != x,
{
    head_cursor(chords, kind, current, x, encoded(last(chords, kind, current, x)));
}

pub(crate) proof fn heads_step(
    chords: Seq<ValuedChord>,
    kind: int,
    count: int,
    before: Seq<u16>,
    after: Seq<u16>,
)
    requires
        heads(chords, kind, count, before),
        0 <= count < chords.len(),
        count < 1953,
        0 <= coordinate(chords[count], kind) < 65,
        after == before.update(coordinate(chords[count], kind), count as u16),
    ensures
        heads(chords, kind, count + 1, after),
{
    assert forall|x: int| 0 <= x < 65 implies #[trigger] after[x] == encoded(
        last(chords, kind, count + 1, x),
    ) by {
        reveal_with_fuel(last, 1);
    }
}

pub(crate) proof fn horizontal_link(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    before: Seq<u32>,
    after: Seq<u32>,
    count: int,
    value: u32,
)
    requires
        links(horizontal, vertical, before, count, 0),
        0 <= count < horizontal.len(),
        after == before.update(count, value),
        value == ((encoded(last(horizontal, 0, count, horizontal[count].start())) as u32) | ((
        encoded(last(horizontal, 1, count, horizontal[count].end())) as u32) << 16)),
    ensures
        links(horizontal, vertical, after, count + 1, 0),
{
}

pub(crate) proof fn vertical_link(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    before: Seq<u32>,
    after: Seq<u32>,
    count: int,
    value: u32,
)
    requires
        links(horizontal, vertical, before, horizontal.len() as int, count),
        0 <= count < vertical.len(),
        after == before.update(horizontal.len() as int + count, value),
        value == encoded(last(vertical, 2, count, vertical[count].line())) as u32,
    ensures
        links(horizontal, vertical, after, horizontal.len() as int, count + 1),
{
}

pub(crate) open spec fn live(
    chord: ValuedChord,
    index: int,
    x: int,
    phase: int,
    limit: int,
) -> bool {
    chord.start() <= x <= chord.end() && if phase == 0 {
        chord.start() < x || limit < index
    } else if phase == 1 {
        true
    } else {
        x < chord.end() || index <= limit
    }
}

pub(crate) open spec fn active(
    horizontal: Seq<ValuedChord>,
    owners: Seq<u16>,
    mask: u64,
    x: int,
    phase: int,
    limit: int,
) -> bool {
    owners.len() == 65 && 0 <= phase <= 2 && (forall|i: int|
        0 <= i < horizontal.len() && #[trigger] live(horizontal[i], i, x, phase, limit) ==> bit(
            mask,
            horizontal[i].line(),
        ) && owners[horizontal[i].line()] == i) && forall|y: int|
        0 <= y < 64 && #[trigger] bit(mask, y) ==> exists|i: int|
            0 <= i < horizontal.len() && horizontal[i].line() == y && live(
                horizontal[i],
                i,
                x,
                phase,
                limit,
            )
}

pub(crate) proof fn live_step(horizontal: Seq<ValuedChord>, x: int, current: int, phase: int)
    requires
        0 <= current < horizontal.len(),
        current <= 1953,
        phase == 0 || phase == 2,
        horizontal[current].well_formed(false),
        coordinate(
            horizontal[current],
            if phase == 0 {
                0
            } else {
                1
            },
        ) == x,
    ensures
        forall|i: int|
            #![trigger horizontal[i]]
            0 <= i < horizontal.len() ==> live(
                horizontal[i],
                i,
                x,
                phase,
                last(
                    horizontal,
                    if phase == 0 {
                        0
                    } else {
                        1
                    },
                    current,
                    x,
                ),
            ) == if phase == 0 {
                live(horizontal[i], i, x, phase, current) || i == current
            } else {
                live(horizontal[i], i, x, phase, current) && i != current
            },
{
    let kind = if phase == 0 {
        0
    } else {
        1
    };
    last_properties(horizontal, kind, current, x);
    assert forall|i: int| 0 <= i < horizontal.len() implies #[trigger] live(
        horizontal[i],
        i,
        x,
        phase,
        last(horizontal, kind, current, x),
    ) == if phase == 0 {
        live(horizontal[i], i, x, phase, current) || i == current
    } else {
        live(horizontal[i], i, x, phase, current) && i != current
    } by {
        if last(horizontal, kind, current, x) < i < current {
            assert(coordinate(horizontal[i], kind) != x);
        }
    }
}

pub(crate) proof fn set_bit(mask: u64, y: u32)
    requires
        y < 64,
    ensures
        forall|p: int|
            0 <= p < 64 ==> #[trigger] bit(mask | (1u64 << y), p) == (bit(mask, p) || p == y),
        forall|p: int|
            0 <= p < 64 ==> #[trigger] bit(mask & !(1u64 << y), p) == (bit(mask, p) && p != y),
{
    assert forall|p: int| 0 <= p < 64 implies #[trigger] bit(mask | (1u64 << y), p) == (bit(mask, p)
        || p == y) by {
        let q = p as u64;
        assert(((mask | (1u64 << y)) >> q) & 1 == if q == y as u64 {
            1u64
        } else {
            (mask >> q) & 1
        }) by (bit_vector)
            requires
                y < 64,
                q < 64,
        ;
    }
    assert forall|p: int| 0 <= p < 64 implies #[trigger] bit(mask & !(1u64 << y), p) == (bit(
        mask,
        p,
    ) && p != y) by {
        let q = p as u64;
        assert(((mask & !(1u64 << y)) >> q) & 1 == if q == y as u64 {
            0u64
        } else {
            (mask >> q) & 1
        }) by (bit_vector)
            requires
                y < 64,
                q < 64,
        ;
    }
}

pub(crate) proof fn bit_and(mask: u64, y: u32)
    requires
        y < 64,
    ensures
        (mask & (1u64 << y) != 0) <==> bit(mask, y as int),
{
    assert((mask & (1u64 << y) != 0) <==> ((mask >> (y as u64)) & 1) == 1) by (bit_vector)
        requires
            y < 64,
    ;
}

pub(crate) proof fn activation(
    horizontal: Seq<ValuedChord>,
    owners: Seq<u16>,
    mask: u64,
    x: int,
    current: int,
)
    requires
        graph::chords_valid(horizontal, false),
        horizontal.len() <= 1953,
        0 <= current < horizontal.len(),
        horizontal[current].start() == x,
        active(horizontal, owners, mask, x, 0, current),
    ensures
        !bit(mask, horizontal[current].line()),
        active(
            horizontal,
            owners.update(horizontal[current].line(), current as u16),
            mask | (1u64 << (horizontal[current].line() as u32)),
            x,
            0,
            last(horizontal, 0, current, x),
        ),
{
    let y = horizontal[current].line();
    assert(horizontal[current].well_formed(false));
    live_step(horizontal, x, current, 0);
    set_bit(mask, y as u32);
    if bit(mask, y) {
        let i = choose|i: int|
            0 <= i < horizontal.len() && horizontal[i].line() == y && live(
                horizontal[i],
                i,
                x,
                0,
                current,
            );
        same_line(horizontal, false, current, i, x);
        assert(!live(horizontal[current], current, x, 0, current));
    }
    let after = owners.update(y, current as u16);
    let result = mask | (1u64 << (y as u32));
    assert forall|i: int|
        0 <= i < horizontal.len() && #[trigger] live(
            horizontal[i],
            i,
            x,
            0,
            last(horizontal, 0, current, x),
        ) implies bit(result, horizontal[i].line()) && after[horizontal[i].line()] == i by {
        if i != current && horizontal[i].line() == y {
            same_line(horizontal, false, current, i, x);
        }
    }
    assert forall|p: int| 0 <= p < 64 && #[trigger] bit(result, p) implies exists|i: int|
        0 <= i < horizontal.len() && horizontal[i].line() == p && live(
            horizontal[i],
            i,
            x,
            0,
            last(horizontal, 0, current, x),
        ) by {
        if p == y {
            assert(live(horizontal[current], current, x, 0, last(horizontal, 0, current, x)));
        } else {
            let i = choose|i: int|
                0 <= i < horizontal.len() && horizontal[i].line() == p && live(
                    horizontal[i],
                    i,
                    x,
                    0,
                    current,
                );
        }
    }
}

pub(crate) proof fn deactivation(
    horizontal: Seq<ValuedChord>,
    owners: Seq<u16>,
    mask: u64,
    x: int,
    current: int,
)
    requires
        graph::chords_valid(horizontal, false),
        horizontal.len() <= 1953,
        0 <= current < horizontal.len(),
        horizontal[current].end() == x,
        active(horizontal, owners, mask, x, 2, current),
    ensures
        bit(mask, horizontal[current].line()),
        owners[horizontal[current].line()] == current,
        active(
            horizontal,
            owners,
            mask & !(1u64 << (horizontal[current].line() as u32)),
            x,
            2,
            last(horizontal, 1, current, x),
        ),
{
    let y = horizontal[current].line();
    assert(horizontal[current].well_formed(false));
    assert(live(horizontal[current], current, x, 2, current));
    live_step(horizontal, x, current, 2);
    set_bit(mask, y as u32);
    let result = mask & !(1u64 << (y as u32));
    assert forall|i: int|
        0 <= i < horizontal.len() && #[trigger] live(
            horizontal[i],
            i,
            x,
            2,
            last(horizontal, 1, current, x),
        ) implies bit(result, horizontal[i].line()) && owners[horizontal[i].line()] == i by {
        if horizontal[i].line() == y {
            same_line(horizontal, false, current, i, x);
        }
    }
    assert forall|p: int| 0 <= p < 64 && #[trigger] bit(result, p) implies exists|i: int|
        0 <= i < horizontal.len() && horizontal[i].line() == p && live(
            horizontal[i],
            i,
            x,
            2,
            last(horizontal, 1, current, x),
        ) by {
        let i = choose|i: int|
            0 <= i < horizontal.len() && horizontal[i].line() == p && live(
                horizontal[i],
                i,
                x,
                2,
                current,
            );
        assert(i != current);
    }
}

pub(crate) proof fn phase_begin(
    horizontal: Seq<ValuedChord>,
    owners: Seq<u16>,
    mask: u64,
    x: int,
    head: u16,
    starting: bool,
)
    requires
        graph::chords_valid(horizontal, false),
        horizontal.len() <= 1953,
        head == encoded(
            last(
                horizontal,
                if starting {
                    0
                } else {
                    1
                },
                horizontal.len() as int,
                x,
            ),
        ),
        if starting {
            active(horizontal, owners, mask, x, 0, 1953)
        } else {
            active(horizontal, owners, mask, x, 1, 0)
        },
    ensures
        active(
            horizontal,
            owners,
            mask,
            x,
            if starting {
                0
            } else {
                2
            },
            cursor(head),
        ),
{
    let kind = if starting {
        0
    } else {
        1
    };
    head_cursor(horizontal, kind, horizontal.len() as int, x, head);
    assert forall|i: int| #![trigger horizontal[i]] 0 <= i < horizontal.len() implies live(
        horizontal[i],
        i,
        x,
        if starting {
            0
        } else {
            2
        },
        cursor(head),
    ) == live(
        horizontal[i],
        i,
        x,
        if starting {
            0
        } else {
            1
        },
        if starting {
            1953
        } else {
            0
        },
    ) by {
        if cursor(head) < i {
            assert(coordinate(horizontal[i], kind) != x);
        }
    }
}

pub(crate) proof fn phase_end(
    horizontal: Seq<ValuedChord>,
    owners: Seq<u16>,
    mask: u64,
    x: int,
    starting: bool,
)
    requires
        graph::chords_valid(horizontal, false),
        horizontal.len() <= 1953,
        active(
            horizontal,
            owners,
            mask,
            x,
            if starting {
                0
            } else {
                2
            },
            -1,
        ),
    ensures
        if starting {
            active(horizontal, owners, mask, x, 1, 0)
        } else {
            active(horizontal, owners, mask, x + 1, 0, 1953)
        },
{
    assert forall|i: int| #![trigger horizontal[i]] 0 <= i < horizontal.len() implies live(
        horizontal[i],
        i,
        x,
        if starting {
            0
        } else {
            2
        },
        -1,
    ) == if starting {
        live(horizontal[i], i, x, 1, 0)
    } else {
        live(horizontal[i], i, x + 1, 0, 1953)
    } by {}
}

pub(in crate::optimal) proof fn packed_next(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    scratch: &ConflictFinalizeScratch,
    current: int,
    starting: bool,
)
    requires
        events(horizontal, vertical, scratch),
        0 <= current < horizontal.len(),
    ensures
        cursor(
            if starting {
                (scratch.right_layout@[current] & 0xffff) as u16
            } else {
                (scratch.right_layout@[current] >> 16) as u16
            },
        ) == last(
            horizontal,
            if starting {
                0
            } else {
                1
            },
            current,
            coordinate(
                horizontal[current],
                if starting {
                    0
                } else {
                    1
                },
            ),
        ),
{
    let first = encoded(last(horizontal, 0, current, horizontal[current].start()));
    let end = encoded(last(horizontal, 1, current, horizontal[current].end()));
    last_properties(horizontal, 0, current, horizontal[current].start());
    last_properties(horizontal, 1, current, horizontal[current].end());
    let value = scratch.right_layout@[current];
    assert((value & 0xffff) as u16 == first && (value >> 16) as u16 == end) by (bit_vector)
        requires
            value == (first as u32) | ((end as u32) << 16),
    ;
}

pub(crate) open(in crate::optimal) spec fn active_frame(
    before: &ConflictFinalizeScratch,
    after: &ConflictFinalizeScratch,
) -> bool {
    before.right_layout == after.right_layout && before.right_degrees == after.right_degrees
        && before.adjacency_offsets == after.adjacency_offsets && before.adjacency_edges
        == after.adjacency_edges && before.next_offsets == after.next_offsets && before.edge_buffer
        == after.edge_buffer && before.edge_count == after.edge_count
        && before.horizontal_start_heads == after.horizontal_start_heads
        && before.horizontal_end_heads == after.horizontal_end_heads && before.vertical_query_heads
        == after.vertical_query_heads
}

pub(crate) open spec fn between(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    edges: Seq<SparseEdge>,
    x: int,
    limit: int,
) -> bool {
    edges_valid(horizontal, vertical, edges) && forall|h: int, v: int|
        0 <= h < horizontal.len() && 0 <= v < vertical.len() && graph::closed_conflict(
            horizontal[h],
            vertical[v],
        ) ==> (#[trigger] edges.contains(SparseEdge { left: h as u16, right: v as u16 })
            <==> vertical[v].line() < x || vertical[v].line() == x && limit < v)
}

pub(crate) open spec fn partial(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    edges: Seq<SparseEdge>,
    x: int,
    current: int,
    remaining: u64,
) -> bool {
    edges_valid(horizontal, vertical, edges) && forall|h: int, v: int|
        0 <= h < horizontal.len() && 0 <= v < vertical.len() && graph::closed_conflict(
            horizontal[h],
            vertical[v],
        ) ==> (#[trigger] edges.contains(SparseEdge { left: h as u16, right: v as u16 })
            <==> vertical[v].line() < x || vertical[v].line() == x && (current < v || v == current
            && !bit(remaining, horizontal[h].line())))
}

pub(crate) open spec fn query_mask(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    owners: Seq<u16>,
    mask: u64,
    x: int,
    current: int,
) -> bool {
    owners.len() == 65 && (forall|y: int|
        0 <= y < 64 && #[trigger] bit(mask, y) ==> 1 <= y <= 63 && 0 <= owners[y] < horizontal.len()
            && horizontal[owners[y] as int].line() == y && graph::closed_conflict(
            horizontal[owners[y] as int],
            vertical[current],
        )) && forall|h: int|
        0 <= h < horizontal.len() && #[trigger] graph::closed_conflict(
            horizontal[h],
            vertical[current],
        ) ==> bit(mask, horizontal[h].line()) && owners[horizontal[h].line()] == h
}

pub(crate) proof fn query_begin(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    owners: Seq<u16>,
    active_y: u64,
    range: u64,
    edges: Seq<SparseEdge>,
    x: int,
    current: int,
)
    requires
        graph::graph_chords_valid(horizontal, vertical),
        horizontal.len() <= 1953,
        vertical.len() <= 1953,
        active(horizontal, owners, active_y, x, 1, 0),
        0 <= current < vertical.len(),
        vertical[current].line() == x,
        crate::chord_graph::proof::mask_matches(
            range,
            vertical[current].chord.y1,
            vertical[current].chord.y2,
        ),
        between(horizontal, vertical, edges, x, current),
    ensures
        partial(horizontal, vertical, edges, x, current, active_y & range),
        query_mask(horizontal, vertical, owners, active_y & range, x, current),
{
    let mask = active_y & range;
    assert(vertical[current].well_formed(true));
    assert forall|y: int| 0 <= y < 64 implies #[trigger] bit(mask, y) == (bit(active_y, y) && bit(
        range,
        y,
    )) by {
        let p = y as u64;
        assert((((active_y & range) >> p) & 1 == 1) <==> (((active_y >> p) & 1 == 1) && ((range
            >> p) & 1 == 1))) by (bit_vector)
            requires
                p < 64,
        ;
    }
    assert forall|y: int| 0 <= y < 64 && #[trigger] bit(mask, y) implies 1 <= y <= 63 && 0
        <= owners[y] < horizontal.len() && horizontal[owners[y] as int].line() == y
        && graph::closed_conflict(horizontal[owners[y] as int], vertical[current]) by {
        let i = choose|i: int|
            0 <= i < horizontal.len() && horizontal[i].line() == y && live(
                horizontal[i],
                i,
                x,
                1,
                0,
            );
        assert(owners[y] == i);
        assert(horizontal[i].well_formed(false));
    }
    assert forall|h: int|
        0 <= h < horizontal.len() && #[trigger] graph::closed_conflict(
            horizontal[h],
            vertical[current],
        ) implies bit(mask, horizontal[h].line()) && owners[horizontal[h].line()] == h by {
        assert(horizontal[h].well_formed(false));
        assert(live(horizontal[h], h, x, 1, 0));
        assert(bit(range, horizontal[h].line()));
    }
}

pub(crate) proof fn clear_lowest(mask: u64)
    requires
        mask != 0,
    ensures
        0 <= vstd::std_specs::bits::u64_trailing_zeros(mask) < 64,
        bit(mask, vstd::std_specs::bits::u64_trailing_zeros(mask) as int),
        mask & ((mask - 1) as u64) < mask,
        forall|y: int|
            0 <= y < 64 ==> #[trigger] bit(mask & ((mask - 1) as u64), y) == (bit(mask, y) && y
                != vstd::std_specs::bits::u64_trailing_zeros(mask)),
{
    vstd::std_specs::bits::axiom_u64_trailing_zeros(mask);
    let low = vstd::std_specs::bits::u64_trailing_zeros(mask);
    assert(mask & ((mask - 1) as u64) < mask) by (bit_vector)
        requires
            mask != 0,
    ;
    assert forall|y: int| 0 <= y < 64 implies #[trigger] bit(mask & ((mask - 1) as u64), y) == (bit(
        mask,
        y,
    ) && y != low) by {
        let p = y as u64;
        if p < low {
            assert((mask >> p) & 1 == 0);
            assert(((mask & ((mask - 1) as u64)) >> p) & 1 == 0) by (bit_vector)
                requires
                    (mask >> p) & 1 == 0,
            ;
        } else {
            assert(((((mask & ((mask - 1) as u64)) >> p) & 1) == 1) <==> (((mask >> p) & 1 == 1)
                && p != low as u64)) by (bit_vector)
                requires
                    low as u64 <= p < 64,
                    low < 64,
                    (mask >> low) & 1 == 1,
                    mask << ((64 - low) as u64) == 0,
            ;
        }
    }
}

pub(crate) proof fn append_edge(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    owners: Seq<u16>,
    mask: u64,
    remaining: u64,
    edges: Seq<SparseEdge>,
    x: int,
    current: int,
    y: int,
)
    requires
        graph::graph_chords_valid(horizontal, vertical),
        horizontal.len() <= 1953,
        vertical.len() <= 1953,
        0 <= current < vertical.len(),
        vertical[current].line() == x,
        query_mask(horizontal, vertical, owners, mask, x, current),
        0 <= y < 64,
        bit(remaining, y),
        forall|p: int| 0 <= p < 64 && #[trigger] bit(remaining, p) ==> bit(mask, p),
        partial(horizontal, vertical, edges, x, current, remaining),
        remaining != 0,
        y == vstd::std_specs::bits::u64_trailing_zeros(remaining),
    ensures
        edges.len() < 3969,
        partial(
            horizontal,
            vertical,
            edges.push(SparseEdge { left: owners[y], right: current as u16 }),
            x,
            current,
            remaining & ((remaining - 1) as u64),
        ),
{
    broadcast use vstd::seq_lib::group_seq_properties;

    clear_lowest(remaining);
    let added = SparseEdge { left: owners[y], right: current as u16 };
    let result = edges.push(added);
    assert(bit(mask, y));
    assert(0 <= added.left < horizontal.len());
    assert(graph::closed_conflict(horizontal[added.left as int], vertical[current]));
    assert(horizontal[added.left as int].line() == y);
    partial_pair(horizontal, vertical, edges, x, current, remaining, added.left as int, current);
    assert(edges.contains(SparseEdge { left: added.left, right: current as u16 })
        <==> vertical[current].line() < x || vertical[current].line() == x && (current < current
        || !bit(remaining, horizontal[added.left as int].line())));
    assert(!edges.contains(added));
    assert(result.no_duplicates());
    assert forall|p: int| 0 <= p < result.len() implies (#[trigger] result[p]).left
        < horizontal.len() && result[p].right < vertical.len() && graph::closed_conflict(
        horizontal[result[p].left as int],
        vertical[result[p].right as int],
    ) by {
        if p < edges.len() {
            assert(result[p] == edges[p]);
        }
    }
    assert(edges_valid(horizontal, vertical, result));
    edge_capacity(horizontal, vertical, result);
    assert forall|h: int, v: int|
        0 <= h < horizontal.len() && 0 <= v < vertical.len() && graph::closed_conflict(
            horizontal[h],
            vertical[v],
        ) implies (#[trigger] result.contains(SparseEdge { left: h as u16, right: v as u16 })
        <==> vertical[v].line() < x || vertical[v].line() == x && (current < v || v == current
        && !bit(remaining & ((remaining - 1) as u64), horizontal[h].line()))) by {
        assert(horizontal[h].well_formed(false));
        if v == current && horizontal[h].line() == y {
            assert(owners[y] == h);
        }
    }
}

pub(crate) proof fn partial_pair(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    edges: Seq<SparseEdge>,
    x: int,
    current: int,
    remaining: u64,
    h: int,
    v: int,
)
    requires
        partial(horizontal, vertical, edges, x, current, remaining),
        0 <= h < horizontal.len(),
        0 <= v < vertical.len(),
        graph::closed_conflict(horizontal[h], vertical[v]),
    ensures
        edges.contains(SparseEdge { left: h as u16, right: v as u16 }) <==> vertical[v].line() < x
            || vertical[v].line() == x && (current < v || v == current && !bit(
            remaining,
            horizontal[h].line(),
        )),
{
}

pub(crate) proof fn query_end(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    edges: Seq<SparseEdge>,
    x: int,
    current: int,
)
    requires
        graph::graph_chords_valid(horizontal, vertical),
        vertical.len() <= 1953,
        0 <= current < vertical.len(),
        vertical[current].line() == x,
        partial(horizontal, vertical, edges, x, current, 0),
    ensures
        between(horizontal, vertical, edges, x, last(vertical, 2, current, x)),
{
    last_properties(vertical, 2, current, x);
    assert forall|h: int, v: int|
        0 <= h < horizontal.len() && 0 <= v < vertical.len() && graph::closed_conflict(
            horizontal[h],
            vertical[v],
        ) implies (#[trigger] edges.contains(SparseEdge { left: h as u16, right: v as u16 })
        <==> vertical[v].line() < x || vertical[v].line() == x && last(vertical, 2, current, x)
        < v) by {
        if last(vertical, 2, current, x) < v < current {
            assert(coordinate(vertical[v], 2) != x);
            assert(vertical[v].line() != x);
        }
        zero_bit(horizontal[h].line());
    }
}

pub(crate) proof fn zero_bit(y: int)
    ensures
        !bit(0, y),
{
    let p = y as u64;
    assert((0u64 >> p) & 1 == 0) by (bit_vector);
}

pub(crate) open spec fn partial_groups(
    edges: Seq<SparseEdge>,
    degrees: Seq<u8>,
    current: int,
    begin: int,
) -> bool {
    graph::degree_domain(degrees) && 0 <= current < degrees.len() && 0 <= begin <= edges.len() && (
    forall|p: int| 0 <= p < edges.len() ==> (#[trigger] edges[p]).right < degrees.len()) && (forall|
        v: int,
    |
        0 <= v < degrees.len() && v != current ==> #[trigger] graph::source_run(
            edges,
            v,
            graph::run_start(edges, v, degrees[v] as int),
            (#[trigger] degrees[v]) as int,
        )) && forall|p: int|
        0 <= p < edges.len() ==> ((#[trigger] edges[p]).right == current <==> begin <= p)
}

pub(crate) proof fn group_begin(edges: Seq<SparseEdge>, degrees: Seq<u8>, current: int)
    requires
        graph::source_groups(edges, degrees),
        0 <= current < degrees.len(),
        forall|p: int| 0 <= p < edges.len() ==> (#[trigger] edges[p]).right != current,
    ensures
        partial_groups(edges, degrees, current, edges.len() as int),
{
    hide(graph::source_run);
    hide(graph::run_start);
    reveal(partial_groups);
    reveal(graph::source_groups);
    assert(graph::degree_domain(degrees));
}

pub(crate) proof fn group_witness(edges: Seq<SparseEdge>, degrees: Seq<u8>, v: int)
    requires
        graph::source_groups(edges, degrees),
        0 <= v < degrees.len(),
    ensures
        exists|start: int| #[trigger] graph::source_run(edges, v, start, degrees[v] as int),
{
    hide(graph::source_run);
    hide(graph::run_start);
    reveal(graph::source_groups);
    let count = degrees[v] as int;
    assert(count < 64);
    assert(graph::source_run(edges, v, graph::run_start(edges, v, count), count));
    assert(exists|start: int| #[trigger] graph::source_run(edges, v, start, degrees[v] as int));
    let start = choose|start: int| #[trigger] graph::source_run(edges, v, start, degrees[v] as int);
    assert(graph::source_run(edges, v, start, degrees[v] as int));
}

pub(crate) proof fn group_append(
    edges: Seq<SparseEdge>,
    degrees: Seq<u8>,
    current: int,
    begin: int,
    added: SparseEdge,
)
    requires
        partial_groups(edges, degrees, current, begin),
        added.right == current,
    ensures
        partial_groups(edges.push(added), degrees, current, begin),
{
    hide(graph::source_run);
    hide(graph::run_start);
    reveal(partial_groups);
    let after = edges.push(added);
    assert forall|p: int| 0 <= p < after.len() implies (#[trigger] after[p]).right
        < degrees.len() by {
        if p < edges.len() {
            assert(after[p] == edges[p]);
        }
    }
    assert forall|p: int| 0 <= p < after.len() implies ((#[trigger] after[p]).right == current
        <==> begin <= p) by {
        if p < edges.len() {
            assert(after[p] == edges[p]);
        }
    }
    assert forall|v: int|
        0 <= v < degrees.len() && v != current implies #[trigger] graph::source_run(
        after,
        v,
        graph::run_start(after, v, degrees[v] as int),
        (#[trigger] degrees[v]) as int,
    ) by {
        let start = graph::run_start(edges, v, degrees[v] as int);
        assert(graph::source_run(edges, v, start, degrees[v] as int));
        assert(graph::source_run(after, v, start, degrees[v] as int)) by {
            reveal(graph::source_run);
        }
        graph::run_start_exists(after, v, degrees[v] as int);
    }
}

pub(crate) proof fn group_finish(edges: Seq<SparseEdge>, degrees: Seq<u8>, current: int, begin: int)
    requires
        partial_groups(edges, degrees, current, begin),
        edges.len() - begin <= 63,
    ensures
        graph::source_groups(edges, degrees.update(current, (edges.len() - begin) as u8)),
{
    hide(graph::source_run);
    hide(graph::run_start);
    reveal(partial_groups);
    reveal(graph::source_groups);
    let count = edges.len() - begin;
    let after = degrees.update(current, count as u8);
    assert(0 <= count <= 63);
    assert forall|v: int| 0 <= v < after.len() implies #[trigger] after[v] < 64 by {
        if v != current {
            assert(after[v] == degrees[v]);
        }
    }
    assert(graph::degree_domain(after));
    assert forall|v: int| 0 <= v < after.len() implies #[trigger] graph::source_run(
        edges,
        v,
        graph::run_start(edges, v, after[v] as int),
        (#[trigger] after[v]) as int,
    ) by {
        if v == current {
            let start = if count == 0 {
                0
            } else {
                begin
            };
            assert(graph::source_run(edges, v, start, count)) by {
                reveal(graph::source_run);
            }
            assert(graph::source_run(edges, v, start, after[v] as int));
        } else {
            assert(after[v] == degrees[v]);
            let start = graph::run_start(edges, v, degrees[v] as int);
            assert(graph::source_run(edges, v, start, degrees[v] as int));
            assert(graph::source_run(edges, v, start, after[v] as int));
        }
        graph::run_start_exists(edges, v, after[v] as int);
    }
}

pub(crate) proof fn group_capacity(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    edges: Seq<SparseEdge>,
    current: int,
    begin: int,
)
    requires
        graph::graph_chords_valid(horizontal, vertical),
        edges_valid(horizontal, vertical, edges),
        0 <= current < vertical.len(),
        0 <= begin <= edges.len(),
        forall|p: int| begin <= p < edges.len() ==> (#[trigger] edges[p]).right == current,
    ensures
        edges.len() - begin <= 63,
{
    broadcast use vstd::set_lib::group_set_properties;
    broadcast use Set::lemma_map_contains;

    let input = Set::<int>::range(begin, edges.len() as int);
    let f = |p: int| horizontal[edges[p].left as int].line() - 1;
    let output = input.map(f);
    let slots = Set::<int>::range(0, 63);
    assert(input.injective_on(f)) by {
        assert forall|a: int, b: int|
            input.contains(a) && input.contains(b) && #[trigger] f(a) == #[trigger] f(b) implies a
            == b by {
            point_injective(horizontal, vertical, edges[a], edges[b]);
        }
    }
    vstd::set_lib::lemma_int_range(begin, edges.len() as int);
    vstd::set_lib::lemma_int_range(0, 63);
    vstd::set_lib::lemma_map_size(input, output, f);
    assert(output.subset_of(slots)) by {
        assert forall|s: int| #[trigger] output.contains(s) implies slots.contains(s) by {
            let p = choose|p: int| input.contains(p) && #[trigger] f(p) == s;
            assert(horizontal[edges[p].left as int].well_formed(false));
        }
    }
    vstd::set_lib::lemma_len_subset(output, slots);
}

pub(crate) proof fn unseen_query(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    edges: Seq<SparseEdge>,
    x: int,
    current: int,
)
    requires
        horizontal.len() <= 1953,
        vertical.len() <= 1953,
        0 <= current < vertical.len(),
        vertical[current].line() == x,
        between(horizontal, vertical, edges, x, current),
    ensures
        forall|p: int| 0 <= p < edges.len() ==> (#[trigger] edges[p]).right != current,
{
    broadcast use vstd::seq_lib::group_seq_properties;

    assert forall|p: int| 0 <= p < edges.len() implies (#[trigger] edges[p]).right != current by {
        if edges[p].right == current {
            let h = edges[p].left as int;
            assert(edges.contains(SparseEdge { left: h as u16, right: current as u16 }));
        }
    }
}

pub(crate) open(in crate::optimal) spec fn source(scratch: &ConflictFinalizeScratch) -> Seq<
    SparseEdge,
> {
    scratch.edge_buffer@.take(scratch.edge_count as int)
}

pub(crate) open(in crate::optimal) spec fn query_frame(
    before: &ConflictFinalizeScratch,
    after: &ConflictFinalizeScratch,
) -> bool {
    before.right_layout == after.right_layout && before.adjacency_offsets == after.adjacency_offsets
        && before.adjacency_edges == after.adjacency_edges && before.next_offsets
        == after.next_offsets && before.horizontal_start_heads == after.horizontal_start_heads
        && before.horizontal_end_heads == after.horizontal_end_heads && before.vertical_query_heads
        == after.vertical_query_heads && before.active_horizontal == after.active_horizontal
}

pub(in crate::optimal) proof fn vertical_next(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    scratch: &ConflictFinalizeScratch,
    current: int,
)
    requires
        events(horizontal, vertical, scratch),
        0 <= current < vertical.len(),
    ensures
        scratch.right_layout@[horizontal.len() as int + current] <= 65535,
        cursor(scratch.right_layout@[horizontal.len() as int + current] as u16) == last(
            vertical,
            2,
            current,
            vertical[current].line(),
        ),
{
    last_properties(vertical, 2, current, vertical[current].line());
}

pub(crate) proof fn sweep_started(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    owners: Seq<u16>,
)
    requires
        graph::graph_chords_valid(horizontal, vertical),
        horizontal.len() <= 1953,
        vertical.len() <= 1953,
        owners.len() == 65,
    ensures
        active(horizontal, owners, 0, 1, 0, 1953),
        between(horizontal, vertical, Seq::empty(), 1, 1953),
        graph::source_groups(Seq::empty(), Seq::new(vertical.len(), |_: int| 0u8)),
{
    broadcast use vstd::seq_lib::group_seq_properties;

    assert forall|y: int| 0 <= y < 64 implies !#[trigger] bit(0, y) by {
        zero_bit(y);
    }
    assert forall|i: int| 0 <= i < horizontal.len() implies !#[trigger] live(
        horizontal[i],
        i,
        1,
        0,
        1953,
    ) by {
        assert(horizontal[i].well_formed(false));
    }
    let degrees = Seq::new(vertical.len(), |_: int| 0u8);
    let edges = Seq::<SparseEdge>::empty();
    assert forall|v: int| 0 <= v < degrees.len() implies #[trigger] graph::source_run(
        edges,
        v,
        graph::run_start(edges, v, degrees[v] as int),
        (#[trigger] degrees[v]) as int,
    ) by {
        assert(graph::source_run(edges, v, 0, 0));
        graph::run_start_exists(edges, v, 0);
    }
    assert forall|h: int, v: int|
        0 <= h < horizontal.len() && 0 <= v < vertical.len() && graph::closed_conflict(
            horizontal[h],
            vertical[v],
        ) implies (#[trigger] edges.contains(SparseEdge { left: h as u16, right: v as u16 })
        <==> vertical[v].line() < 1 || vertical[v].line() == 1 && 1953 < v) by {
        assert(vertical[v].well_formed(true));
    }
}

pub(crate) proof fn queries_begin(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    edges: Seq<SparseEdge>,
    x: int,
    head: u16,
)
    requires
        vertical.len() <= 1953,
        head == encoded(last(vertical, 2, vertical.len() as int, x)),
        between(horizontal, vertical, edges, x, 1953),
    ensures
        between(horizontal, vertical, edges, x, cursor(head)),
{
    head_cursor(vertical, 2, vertical.len() as int, x, head);
    assert forall|h: int, v: int|
        0 <= h < horizontal.len() && 0 <= v < vertical.len() && graph::closed_conflict(
            horizontal[h],
            vertical[v],
        ) implies (#[trigger] edges.contains(SparseEdge { left: h as u16, right: v as u16 })
        <==> vertical[v].line() < x || vertical[v].line() == x && cursor(head) < v) by {
        if cursor(head) < v {
            assert(coordinate(vertical[v], 2) != x);
        }
    }
}

pub(crate) proof fn queries_end(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    edges: Seq<SparseEdge>,
    x: int,
)
    requires
        vertical.len() <= 1953,
        between(horizontal, vertical, edges, x, -1),
    ensures
        between(horizontal, vertical, edges, x + 1, 1953),
{
}

pub(crate) open spec fn complete_edges(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    edges: Seq<SparseEdge>,
) -> bool {
    edges_valid(horizontal, vertical, edges) && forall|h: int, v: int|
        0 <= h < horizontal.len() && 0 <= v < vertical.len() ==> (#[trigger] edges.contains(
            SparseEdge { left: h as u16, right: v as u16 },
        ) <==> graph::closed_conflict(horizontal[h], vertical[v]))
}

pub(crate) proof fn sweep_finished(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    edges: Seq<SparseEdge>,
    owners: Seq<u16>,
    mask: u64,
)
    requires
        graph::graph_chords_valid(horizontal, vertical),
        horizontal.len() <= 1953,
        vertical.len() <= 1953,
        between(horizontal, vertical, edges, 64, 1953),
        active(horizontal, owners, mask, 64, 0, 1953),
    ensures
        complete_edges(horizontal, vertical, edges),
        mask == 0,
{
    broadcast use vstd::seq_lib::group_seq_properties;

    assert forall|h: int, v: int| 0 <= h < horizontal.len() && 0 <= v < vertical.len() implies (
    #[trigger] edges.contains(SparseEdge { left: h as u16, right: v as u16 })
        <==> graph::closed_conflict(horizontal[h], vertical[v])) by {
        assert(vertical[v].well_formed(true));
        if edges.contains(SparseEdge { left: h as u16, right: v as u16 }) {
            let p = choose|p: int|
                0 <= p < edges.len() && #[trigger] edges[p] == SparseEdge {
                    left: h as u16,
                    right: v as u16,
                };
        }
    }
    if mask != 0 {
        vstd::std_specs::bits::axiom_u64_trailing_zeros(mask);
        let y = vstd::std_specs::bits::u64_trailing_zeros(mask) as int;
        assert(bit(mask, y));
        let i = choose|i: int|
            0 <= i < horizontal.len() && horizontal[i].line() == y && live(
                horizontal[i],
                i,
                64,
                0,
                1953,
            );
        assert(horizontal[i].well_formed(false));
    }
}

pub(crate) open(in crate::optimal) spec fn running(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    scratch: &ConflictFinalizeScratch,
) -> bool {
    events(horizontal, vertical, scratch) && graph::conflict_buffers_valid(scratch)
        && scratch.edge_count <= 3969 && scratch.right_degrees@.len() == vertical.len()
        && graph::source_groups(source(scratch), scratch.right_degrees@)
}

pub(crate) proof fn pair_membership(edges: Seq<SparseEdge>, end: int, left: u16, right: u16)
    requires
        0 <= end <= edges.len(),
    ensures
        0 <= graph::pair_count(edges, end, left as int, right as int) <= end,
        (graph::pair_count(edges, end, left as int, right as int) > 0 <==> edges.take(end).contains(
            SparseEdge { left, right },
        )),
        edges.no_duplicates() ==> graph::pair_count(edges, end, left as int, right as int) <= 1,
    decreases end,
{
    if end > 0 {
        pair_membership(edges, end - 1, left, right);
        assert(edges.take(end) =~= edges.take(end - 1).push(edges[end - 1]));
        if edges.no_duplicates() && edges[end - 1].left == left && edges[end - 1].right == right {
            assert(!edges.take(end - 1).contains(SparseEdge { left, right }));
        }
    }
}

pub(crate) proof fn row_membership(values: Seq<u16>, begin: int, end: int, right: u16)
    requires
        0 <= begin <= end <= values.len(),
    ensures
        0 <= graph::row_count(values, begin, end, right as int) <= end - begin,
        (graph::row_count(values, begin, end, right as int) > 0 <==> values.subrange(
            begin,
            end,
        ).contains(right)),
    decreases end - begin,
{
    if end > begin {
        row_membership(values, begin, end - 1, right);
        assert(values.subrange(begin, end) =~= values.subrange(begin, end - 1).push(
            values[end - 1],
        ));
    } else {
        assert(values.subrange(begin, end) =~= Seq::<u16>::empty());
    }
}

pub(crate) proof fn csr_pair(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    source: Seq<SparseEdge>,
    offsets: Seq<u16>,
    edges: Seq<u16>,
    h: int,
    v: int,
)
    requires
        horizontal.len() <= 1953,
        vertical.len() <= 1953,
        complete_edges(horizontal, vertical, source),
        graph::csr_exact(source, offsets, edges, vertical.len()),
        offsets.len() == horizontal.len() + 1,
        crate::optimal::matching::proof::rows_valid(offsets, edges.len()),
        0 <= h < horizontal.len(),
        0 <= v < vertical.len(),
    ensures
        (crate::optimal::matching::proof::edge_in(offsets, edges, h, v) <==> graph::closed_conflict(
            horizontal[h],
            vertical[v],
        )),
        graph::row_count(edges, offsets[h] as int, offsets[h + 1] as int, v)
            == if graph::closed_conflict(horizontal[h], vertical[v]) {
            1int
        } else {
            0int
        },
{
    hide(graph::row_count);
    hide(graph::pair_count);
    pair_membership(source, source.len() as int, h as u16, v as u16);
    row_membership(edges, offsets[h] as int, offsets[h + 1] as int, v as u16);
    assert(source.take(source.len() as int) =~= source);
}

pub(crate) proof fn csr_complete(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    source: Seq<SparseEdge>,
    offsets: Seq<u16>,
    edges: Seq<u16>,
)
    requires
        horizontal.len() <= 1953,
        vertical.len() <= 1953,
        complete_edges(horizontal, vertical, source),
        graph::csr_exact(source, offsets, edges, vertical.len()),
        offsets.len() == horizontal.len() + 1,
        crate::optimal::matching::proof::rows_valid(offsets, edges.len()),
    ensures
        graph::graph_exact(horizontal, vertical, offsets, edges),
        forall|h: int, v: int|
            0 <= h < horizontal.len() && 0 <= v < vertical.len() ==> #[trigger] graph::row_count(
                edges,
                offsets[h] as int,
                offsets[h + 1] as int,
                v,
            ) == if graph::closed_conflict(horizontal[h], vertical[v]) {
                1int
            } else {
                0int
            },
{
    hide(graph::row_count);
    hide(graph::pair_count);
    hide(complete_edges);
    hide(edges_valid);
    hide(graph::csr_exact);
    hide(crate::optimal::matching::proof::rows_valid);
    hide(crate::optimal::matching::proof::edge_in);
    hide(graph::closed_conflict);
    assert forall|h: int, v: int| 0 <= h < horizontal.len() && 0 <= v < vertical.len() implies (
    #[trigger] crate::optimal::matching::proof::edge_in(offsets, edges, h, v)
        <==> graph::closed_conflict(horizontal[h], vertical[v])) by {
        csr_pair(horizontal, vertical, source, offsets, edges, h, v);
    }
    assert forall|h: int, v: int|
        0 <= h < horizontal.len() && 0 <= v < vertical.len() implies #[trigger] graph::row_count(
        edges,
        offsets[h] as int,
        offsets[h + 1] as int,
        v,
    ) == if graph::closed_conflict(horizontal[h], vertical[v]) {
        1int
    } else {
        0int
    } by {
        csr_pair(horizontal, vertical, source, offsets, edges, h, v);
    }
}

#[cfg(any(reject_sweep_closed_start,reject_sweep_closed_end))]
fn reject_closed_endpoint() {
    let horizontal = [ValuedChord::on_axis::<true>(2, 1, 3, 7)];
    let x = if cfg!(reject_sweep_closed_start) {
        1u8
    } else {
        3u8
    };
    let vertical = [ValuedChord::on_axis::<false>(x, 1, 3, 7)];
    let mut scratch = super::ConflictScratch { finalize: ConflictFinalizeScratch::new() };
    assert(graph::graph_chords_valid(horizontal@, vertical@));
    let (adjacency, _degrees) = super::build_sparse_conflict_graph_csr(
        &horizontal,
        &vertical,
        &mut scratch,
    );
    assert(!crate::optimal::matching::proof::edge_in(adjacency.offsets@, adjacency.edges@, 0, 0));
}

#[cfg(reject_sweep_lost_chain)]
fn reject_lost_chain() {
    let horizontal = [
        ValuedChord::on_axis::<true>(2, 1, 3, 7),
        ValuedChord::on_axis::<true>(3, 1, 3, 7),
    ];
    let vertical = [ValuedChord::on_axis::<false>(2, 1, 4, 7)];
    let mut scratch = super::ConflictScratch { finalize: ConflictFinalizeScratch::new() };
    assert(graph::graph_chords_valid(horizontal@, vertical@));
    let (adjacency, _degrees) = super::build_sparse_conflict_graph_csr(
        &horizontal,
        &vertical,
        &mut scratch,
    );
    assert(!crate::optimal::matching::proof::edge_in(adjacency.offsets@, adjacency.edges@, 0, 0));
}

#[cfg(reject_sweep_duplicate_edge)]
fn reject_duplicate_edge() {
    let horizontal = [ValuedChord::on_axis::<true>(2, 1, 3, 7)];
    let vertical = [ValuedChord::on_axis::<false>(2, 1, 3, 7)];
    let mut scratch = super::ConflictScratch { finalize: ConflictFinalizeScratch::new() };
    assert(graph::graph_chords_valid(horizontal@, vertical@));
    let (adjacency, _degrees) = super::build_sparse_conflict_graph_csr(
        &horizontal,
        &vertical,
        &mut scratch,
    );
    assert(graph::row_count(
        adjacency.edges@,
        adjacency.offsets@[0] as int,
        adjacency.offsets@[1] as int,
        0,
    ) == 2);
}

} // verus!
}
