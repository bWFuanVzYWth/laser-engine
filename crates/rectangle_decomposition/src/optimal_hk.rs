//! 先从较小一侧做有限轮不限层增广，再用反向 BFS 和最短路 DFS 完成匹配。
//! 预增广的每次改配都保持匹配合法，最终从固定方向恢复规范覆盖。
use crate::optimal::fixed::FixedVec;
use crate::optimal::matching::{
    ChordBuffer, DfsFrame, HkScratch, IMAGE64_MAX_CONFLICT_EDGES, SparseAdjacencyRef, UNMATCHED_U16,
};

use crate::optimal::{copy, get_mut, u16_index};

#[cfg(verus_only)]
use crate::optimal::matching::proof;
use vstd::prelude::*;

verus! {

/// 输入为有效 CSR，每侧至多 1953 点，全图至多 3969 边。
/// 两次扫线给出的邻接表满足 `r ∈ neighbors(l) ⇔ l ∈ transpose_neighbors(r)`。
/// pair 数组长度等于对应顶点数；`pair_left[l] = r` 当且仅当 `pair_right[r] = l`，
/// 每对都是输入边，未匹配项为 `UNMATCHED_U16`。初始化及增广均保持此不变量。
/// 结束时由最终标记生成的独立集补集是与匹配等大的顶点覆盖，给出最优性证书。
/// 每次成功 BFS 后至少增广一次，匹配数严格增加且至多为两侧较小顶点数；
/// 单轮 DFS 每左点至多入栈一次，queue 每右点至多一次，允许重复的 shortest_roots 至多 |E|。
pub(super) fn maximum_matching(
    adjacency: &SparseAdjacencyRef<'_>,
    right_size: usize,
    scratch: &mut HkScratch,
)
    requires
        proof::buffers_valid(old(scratch)),
        proof::adjacency_valid(adjacency, right_size as nat),
        proof::transposed(
            adjacency.offsets@,
            adjacency.edges@,
            old(scratch).transpose_offsets@,
            old(scratch).transpose_edges@,
            right_size as nat,
        ),
    ensures
        phase_proof::completed(adjacency, final(scratch)),
        proof::buffers_valid(final(scratch)),
        final(scratch).pair_right@.len() == right_size,
        proof::marks_certificate(
            adjacency.offsets@,
            adjacency.edges@,
            final(scratch).pair_left@,
            final(scratch).pair_right@,
            final(scratch).reachable_left@,
            final(scratch).reachable_right@,
        ),
        crate::chord_graph::proof::marks_match(
            final(scratch).pair_left@,
            final(scratch).right_distance@,
            final(scratch).unmatched_lefts@.len() == 0,
            final(scratch).reachable_left@,
            final(scratch).reachable_right@,
        ),
{
    initialize_matching(adjacency, right_size, scratch);
    let rev = SparseAdjacencyRef {
        offsets: scratch.transpose_offsets.as_slice(),
        edges: scratch.transpose_edges.as_slice(),
    };
    if scratch.pair_right.len() <= scratch.pair_left.len() {
        prepass(&rev, scratch.pair_right.as_mut_slice(), scratch.pair_left.as_mut_slice());
    } else {
        prepass(adjacency, scratch.pair_left.as_mut_slice(), scratch.pair_right.as_mut_slice());
    }
    initialize_search(scratch);
    augment_until_complete(adjacency, scratch);
    collect_independent_set_marks(adjacency, scratch);
}

// 预增广只交接合法匹配。每一步把一个左点改配到空闲右点，释放原配偶。
// 即使搜索预算耗尽，当前配对仍对称，分层阶段可从此处继续。
#[inline]
fn rotate(
    Ghost(graph): Ghost<(Seq<u16>, Seq<u16>)>,
    left: &mut [u16],
    right: &mut [u16],
    x: usize,
    y: usize,
) -> (old_y: u16)
    requires
        proof::matching_valid(graph.0, graph.1, old(left)@, old(right)@),
        x < old(left)@.len(),
        y < old(right)@.len(),
        old(right)@[y as int] == u16::MAX,
        proof::edge_in(graph.0, graph.1, x as int, y as int),
    ensures
        proof::matching_valid(graph.0, graph.1, final(left)@, final(right)@),
        final(left)@.len() == old(left)@.len(),
        final(right)@.len() == old(right)@.len(),
        forall|i: int|
            0 <= i < old(left)@.len() && i != x ==> #[trigger] final(left)@[i] == old(left)@[i],
        old_y == old(left)@[x as int],
        final(left)@[x as int] == y,
        final(right)@[y as int] == x,
        old_y != u16::MAX ==> old_y < final(right)@.len() && final(right)@[old_y as int]
            == u16::MAX,
{
    let prev = left[x];
    if prev != u16::MAX {
        proof {
            assert(right@[prev as int] == x);
        }
        right[prev as usize] = u16::MAX;
    }
    left[x] = y as u16;
    right[y] = x as u16;
    prev
}

spec fn parents(
    o: Seq<u16>,
    e: Seq<u16>,
    seen: Seq<u8>,
    parent: Seq<u16>,
    round: u8,
    size: nat,
) -> bool {
    forall|y: int|
        0 <= y < size && #[trigger] seen[y] == round ==> parent[y] < o.len() - 1 && proof::edge_in(
            o,
            e,
            parent[y] as int,
            y,
        )
}

#[allow(clippy::too_many_arguments, reason = "两侧匹配分别独占借用，图参数仅供验证器读取")]
#[inline]
fn flip(
    Ghost(graph): Ghost<(Seq<u16>, Seq<u16>)>,
    left: &mut [u16],
    right: &mut [u16],
    seen: &[u8; 1953],
    parent: &[u16; 1953],
    round: u8,
    terminal: usize,
    fuel: &mut usize,
)
    requires
        proof::matching_valid(graph.0, graph.1, old(left)@, old(right)@),
        parents(graph.0, graph.1, seen@, parent@, round, old(right)@.len()),
        terminal < old(right)@.len(),
        old(right)@[terminal as int] == u16::MAX,
    ensures
        proof::matching_valid(graph.0, graph.1, final(left)@, final(right)@),
        final(left)@.len() == old(left)@.len(),
        final(right)@.len() == old(right)@.len(),
        *final(fuel) <= *old(fuel),
{
    let mut y = terminal;
    while *fuel > 0 && seen[y] == round
        invariant
            proof::matching_valid(graph.0, graph.1, left@, right@),
            parents(graph.0, graph.1, seen@, parent@, round, right@.len()),
            left@.len() == old(left)@.len(),
            right@.len() == old(right)@.len(),
            y < right@.len(),
            right@[y as int] == u16::MAX,
            *fuel <= *old(fuel),
        decreases *fuel,
    {
        *fuel -= 1;
        let x = usize::from(parent[y]);
        let prev = rotate(Ghost(graph), left, right, x, y);
        if prev == u16::MAX {
            return;
        }
        y = usize::from(prev);
    }
}

/// 同轮所有根共用右点访问标记。栈只存待展开的匹配左点，父指针按右点索引。
fn prepass(adj: &SparseAdjacencyRef<'_>, left: &mut [u16], right: &mut [u16])
    requires
        proof::matching_valid(adj.offsets@, adj.edges@, old(left)@, old(right)@),
        proof::adjacency_valid(adj, old(right)@.len()),
    ensures
        proof::matching_valid(adj.offsets@, adj.edges@, final(left)@, final(right)@),
        final(left)@.len() == old(left)@.len(),
        final(right)@.len() == old(right)@.len(),
{
    let mut seen = [0u8;1953];
    let mut parent = [0u16;1953];
    let mut stack = [0u16;1953];
    let mut round = 0u8;
    while round < 6
        invariant
            proof::matching_valid(adj.offsets@, adj.edges@, left@, right@),
            left@.len() == old(left)@.len(),
            right@.len() == old(right)@.len(),
            proof::adjacency_valid(adj, right@.len()),
            forall|y: int| 0 <= y < right@.len() ==> #[trigger] seen@[y] <= round,
        decreases 6 - round,
    {
        round += 1;
        let mut root = 0;
        let mut found = false;
        // 每轮对展开和改配分别扣一次预算。标记与父指针只在本轮有效。
        let mut fuel = 3906usize;
        while root < left.len()
            invariant
                proof::matching_valid(adj.offsets@, adj.edges@, left@, right@),
                left@.len() == old(left)@.len(),
                right@.len() == old(right)@.len(),
                proof::adjacency_valid(adj, right@.len()),
                root <= left@.len(),
                parents(adj.offsets@, adj.edges@, seen@, parent@, round, right@.len()),
                forall|y: int| 0 <= y < right@.len() ==> #[trigger] seen@[y] <= round,
            decreases left@.len() - root,
        {
            let mut i = root;
            root += 1;
            if left[i] != u16::MAX || adj.offsets[i] == adj.offsets[i + 1] {
                continue;
            }
            let mut n = 0usize;
            loop
                invariant
                    proof::matching_valid(adj.offsets@, adj.edges@, left@, right@),
                    left@.len() == old(left)@.len(),
                    right@.len() == old(right)@.len(),
                    proof::adjacency_valid(adj, right@.len()),
                    parents(adj.offsets@, adj.edges@, seen@, parent@, round, right@.len()),
                    forall|y: int| 0 <= y < right@.len() ==> #[trigger] seen@[y] <= round,
                    n <= 1953,
                    i < left@.len(),
                    forall|k: int| 0 <= k < n ==> #[trigger] stack@[k] < left@.len(),
                decreases fuel,
            {
                if fuel == 0 {
                    return;
                }
                fuel -= 1;
                let mut k = usize::from(adj.offsets[i]);
                let end = usize::from(adj.offsets[i + 1]);
                proof {
                    proof::row_bounds(adj.offsets@, adj.edges@.len(), i as int);
                }
                let mut terminal = u16::MAX;
                while k < end
                    invariant
                        proof::matching_valid(adj.offsets@, adj.edges@, left@, right@),
                        proof::adjacency_valid(adj, right@.len()),
                        i < left@.len(),
                        parents(adj.offsets@, adj.edges@, seen@, parent@, round, right@.len()),
                        forall|y: int| 0 <= y < right@.len() ==> #[trigger] seen@[y] <= round,
                        n <= 1953,
                        forall|p: int| 0 <= p < n ==> #[trigger] stack@[p] < left@.len(),
                        adj.offsets@[i as int] <= k <= end == adj.offsets@[i as int + 1],
                        end <= adj.edges@.len(),
                        terminal == u16::MAX || (terminal < right@.len() && right@[terminal as int]
                            == u16::MAX),
                    decreases end - k,
                {
                    let y = usize::from(adj.edges[k]);
                    proof {
                        proof::edge_at(adj.offsets@, adj.edges@, i as int, k as int);
                    }
                    k += 1;
                    if seen[y] == round {
                        continue;
                    }
                    seen[y] = round;
                    parent[y] = i as u16;
                    let x = right[y];
                    if x == u16::MAX {
                        terminal = y as u16;
                        break;
                    }
                    if n < 1953 {
                        stack[n] = x;
                        n += 1;
                    }
                }
                if terminal != u16::MAX {
                    flip(
                        Ghost((adj.offsets@, adj.edges@)),
                        left,
                        right,
                        &seen,
                        &parent,
                        round,
                        terminal as usize,
                        &mut fuel,
                    );
                    found = true;
                    break;
                }
                if n == 0 {
                    break;
                }
                n -= 1;
                i = stack[n] as usize;
            }
        }
        if !found {
            break;
        }
    }
}

fn augment_until_complete(adjacency: &SparseAdjacencyRef<'_>, scratch: &mut HkScratch)
    requires
        phase_proof::ready(adjacency, old(scratch)),
    ensures
        phase_proof::completed(adjacency, final(scratch)),
        final(scratch).pair_left@.len() == old(scratch).pair_left@.len(),
        final(scratch).pair_right@.len() == old(scratch).pair_right@.len(),
{
    proof {
        reveal(phase_proof::completed);
    }
    proof {
        phase_proof::count_bound(scratch.pair_left@, scratch.pair_left@.len() as int);
    }
    while !scratch.unmatched_lefts.is_empty()
        invariant
            phase_proof::ready(adjacency, scratch),
            scratch.pair_left@.len() == old(scratch).pair_left@.len(),
            scratch.pair_right@.len() == old(scratch).pair_right@.len(),
            proof::matched_count(scratch.pair_left@, scratch.pair_left@.len() as int)
                <= scratch.pair_left@.len(),
        decreases
                scratch.pair_left@.len() - proof::matched_count(
                    scratch.pair_left@,
                    scratch.pair_left@.len() as int,
                ),
    {
        let Some(shortest_depth) = build_reverse_levels(scratch) else {
            proof {
                reveal(phase_proof::completed);
            }
            return;
        };
        proof {
            phase_proof::levels_certificate(adjacency, scratch, shortest_depth);
        }
        augment_phase(adjacency, scratch, shortest_depth);
        proof {
            proof::reverse_from_transpose(
                adjacency.offsets@,
                adjacency.edges@,
                scratch.pair_left@,
                scratch.pair_right@,
                scratch.transpose_offsets@,
                scratch.transpose_edges@,
            );
            phase_proof::count_bound(scratch.pair_left@, scratch.pair_left@.len() as int);
        }
    }
    proof {
        reveal(phase_proof::completed);
    }
}

fn initialize_matching(
    adjacency: &SparseAdjacencyRef<'_>,
    right_size: usize,
    scratch: &mut HkScratch,
)
    requires
        proof::buffers_valid(old(scratch)),
        proof::adjacency_valid(adjacency, right_size as nat),
        proof::transposed(
            adjacency.offsets@,
            adjacency.edges@,
            old(scratch).transpose_offsets@,
            old(scratch).transpose_edges@,
            right_size as nat,
        ),
    ensures
        proof::buffers_valid(final(scratch)),
        proof::matching_valid(
            adjacency.offsets@,
            adjacency.edges@,
            final(scratch).pair_left@,
            final(scratch).pair_right@,
        ),
        final(scratch).pair_right@.len() == right_size,
        proof::transposed(
            adjacency.offsets@,
            adjacency.edges@,
            final(scratch).transpose_offsets@,
            final(scratch).transpose_edges@,
            right_size as nat,
        ),
        levels_proof::reverse_arrays(
            final(scratch).transpose_offsets@,
            final(scratch).transpose_edges@,
            final(scratch).pair_left@,
            final(scratch).pair_right@,
        ),
        final(scratch).right_distance == old(scratch).right_distance,
        final(scratch).queue == old(scratch).queue,
        final(scratch).unmatched_lefts == old(scratch).unmatched_lefts,
        final(scratch).shortest_roots == old(scratch).shortest_roots,
        final(scratch).reachable_left == old(scratch).reachable_left,
        final(scratch).reachable_right == old(scratch).reachable_right,
        final(scratch).dfs_stack == old(scratch).dfs_stack,
{
    let left_size = adjacency.offsets.len().saturating_sub(1);
    scratch.pair_left.clear();
    scratch.pair_left.resize(left_size, UNMATCHED_U16);
    scratch.pair_right.clear();
    scratch.pair_right.resize(right_size, UNMATCHED_U16);
    let rev = SparseAdjacencyRef {
        offsets: scratch.transpose_offsets.as_slice(),
        edges: scratch.transpose_edges.as_slice(),
    };
    crate::optimal::greedy::greedy_pairs(
        adjacency,
        &rev,
        scratch.pair_left.as_mut_slice(),
        scratch.pair_right.as_mut_slice(),
    );
    proof {
        proof::reverse_from_transpose(
            adjacency.offsets@,
            adjacency.edges@,
            scratch.pair_left@,
            scratch.pair_right@,
            scratch.transpose_offsets@,
            scratch.transpose_edges@,
        );
    }
}

fn initialize_search(scratch: &mut HkScratch)
    requires
        proof::buffers_valid(old(scratch)),
        old(scratch).pair_left@.len() <= 1953,
        old(scratch).pair_right@.len() <= 1953,
    ensures
        proof::buffers_valid(final(scratch)),
        proof::free_lefts(final(scratch).pair_left@, final(scratch).unmatched_lefts@),
        final(scratch).right_distance@ == Seq::new(
            old(scratch).pair_right@.len(),
            |_: int| u16::MAX,
        ),
        final(scratch).reachable_left@ == Seq::new(old(scratch).pair_left@.len(), |_: int| false),
        final(scratch).reachable_right@ == Seq::new(old(scratch).pair_right@.len(), |_: int| false),
        final(scratch).pair_left == old(scratch).pair_left,
        final(scratch).pair_right == old(scratch).pair_right,
        final(scratch).queue == old(scratch).queue,
        final(scratch).shortest_roots == old(scratch).shortest_roots,
        final(scratch).transpose_offsets == old(scratch).transpose_offsets,
        final(scratch).transpose_edges == old(scratch).transpose_edges,
        final(scratch).dfs_stack == old(scratch).dfs_stack,
{
    crate::optimal::search::initialize(
        scratch.pair_left.as_slice(),
        scratch.pair_right.len(),
        &mut scratch.right_distance,
        &mut scratch.reachable_left,
        &mut scratch.reachable_right,
        &mut scratch.unmatched_lefts,
    );
    proof {
        assert forall|i: int| 0 <= i < scratch.unmatched_lefts@.len() implies (
        #[trigger] scratch.unmatched_lefts@[i]) < scratch.pair_left@.len()
            && scratch.pair_left@[scratch.unmatched_lefts@[i] as int] == u16::MAX by {
            assert(scratch.unmatched_lefts@.contains(scratch.unmatched_lefts@[i]));
        }
        assert forall|left: int| 0 <= left < scratch.pair_left@.len() implies (
        scratch.pair_left@[left] == u16::MAX <==> #[trigger] scratch.unmatched_lefts@.contains(
            left as u16,
        )) by {
            assert((left as u16) as int == left);
        }
    }
}

#[inline]
fn fill_search<T: Copy>(values: &mut [T], value: T)
    ensures
        final(values)@ == Seq::new(old(values)@.len(), |_: int| value),
{
    let mut next = 0;
    while next < values.len()
        invariant
            next <= values@.len(),
            values@.len() == old(values)@.len(),
            forall|i: int|
                0 <= i < values@.len() ==> values@[i] == if i < next {
                    value
                } else {
                    old(values)@[i]
                },
        decreases values@.len() - next,
    {
        *get_mut(values, next) = value;
        next += 1;
    }
}

/// 只读匹配上的反向 BFS；队列和允许重复的根分别由顶点与边预算约束。
/// `Some` 的最短层、完整最短根和 `None` 的可达闭包由逐边闭包与路径见证连接。
fn reverse_levels(
    transpose: &SparseAdjacencyRef<'_>,
    pair_left: &[u16],
    pair_right: &[u16],
    distance: &mut [u16],
    left_seen: &mut [bool],
    queue: &mut ChordBuffer<u16>,
    roots: &mut FixedVec<u16, IMAGE64_MAX_CONFLICT_EDGES>,
) -> (result: Option<u16>)
    requires
        levels_proof::reverse_domain(transpose, pair_left@, pair_right@),
        old(distance)@.len() == pair_right@.len(),
        old(left_seen)@.len() == pair_left@.len(),
        old(queue).valid(),
        old(roots).valid(),
    ensures
        final(queue).valid(),
        final(roots).valid(),
        levels_proof::queued(final(distance)@, final(queue)@),
        final(distance)@.len() == pair_right@.len(),
        final(roots)@.len() <= transpose.edges@.len(),
        levels_proof::roots_free(final(roots)@, pair_left@),
        levels_proof::distance_witness(
            transpose.offsets@,
            transpose.edges@,
            pair_left@,
            pair_right@,
            final(distance)@,
        ),
        levels_proof::roots_sound(
            transpose.offsets@,
            transpose.edges@,
            pair_left@,
            final(distance)@,
            final(roots)@,
            match result {
                Some(depth) => depth,
                None => u16::MAX,
            },
        ),
        levels_proof::global_closed(
            transpose.offsets@,
            transpose.edges@,
            pair_left@,
            final(distance)@,
            final(roots)@,
            match result {
                Some(depth) => depth,
                None => u16::MAX,
            },
        ),
        forall|right: int|
            0 <= right < final(distance)@.len() && final(distance)@[right] != u16::MAX
                ==> final(distance)@[right] < pair_right@.len(),
        match result {
            Some(depth) => forall|right: int|
                0 <= right < final(distance)@.len() && final(distance)@[right] != u16::MAX
                    ==> final(distance)@[right] <= depth as int + 1,
            None => true,
        },
        final(left_seen)@ == Seq::new(pair_left@.len(), |_: int| false),
        forall|right: int|
            0 <= right < pair_right@.len() && pair_right@[right] == u16::MAX
                ==> final(distance)@[right] == 0,
        match result {
            Some(depth) => depth < pair_right@.len() && final(roots)@.len() > 0,
            None => final(roots)@.len() == 0,
        },
{
    fill_search(distance, UNMATCHED_U16);
    fill_search(left_seen, false);
    queue.clear();
    roots.clear();
    let mut right = 0;
    while right < pair_right.len()
        invariant
            levels_proof::reverse_domain(transpose, pair_left@, pair_right@),
            queue.valid(),
            roots.valid(),
            roots@.len() == 0,
            queue@.len() <= right,
            levels_proof::queued(distance@, queue@),
            levels_proof::seed_distance(distance@, pair_right@, right as int),
        decreases pair_right@.len() - right,
    {
        if copy(pair_right, right) == UNMATCHED_U16 {
            proof {
                levels_proof::queue_pushed(distance@, queue@, right as u16, 0);
            }
            *get_mut(distance, right) = 0;
            queue.push(u16_index(right));
        }
        right += 1;
    }
    proof {
        levels_proof::seed_layered(distance@, queue@, pair_right@);
        levels_proof::seed_witness(
            transpose.offsets@,
            transpose.edges@,
            pair_left@,
            pair_right@,
            distance@,
        );
        levels_proof::roots_start(
            transpose.offsets@,
            transpose.edges@,
            pair_left@,
            distance@,
            roots@,
        );
    }
    let mut head = 0;
    let mut shortest = UNMATCHED_U16;
    while head < queue.len()
        invariant
            levels_proof::reverse_domain(transpose, pair_left@, pair_right@),
            distance@.len() == pair_right@.len(),
            queue.valid(),
            roots.valid(),
            levels_proof::queued(distance@, queue@),
            head <= queue@.len(),
            levels_proof::layered(distance@, queue@, head as int),
            levels_proof::distance_witness(
                transpose.offsets@,
                transpose.edges@,
                pair_left@,
                pair_right@,
                distance@,
            ),
            levels_proof::roots_sound(
                transpose.offsets@,
                transpose.edges@,
                pair_left@,
                distance@,
                roots@,
                shortest,
            ),
            levels_proof::scanned_rows(
                transpose.offsets@,
                transpose.edges@,
                pair_left@,
                distance@,
                queue@,
                roots@,
                shortest,
                head as int,
            ),
            levels_proof::roots_free(roots@, pair_left@),
            roots@.len() <= levels_proof::selected_sum(
                levels_proof::row_weights(transpose.offsets@),
                queue@,
                head as int,
            ),
            shortest == u16::MAX <==> roots@.len() == 0,
            shortest == u16::MAX || shortest < pair_right@.len(),
            shortest == u16::MAX || head > 0 && shortest <= distance@[queue@[head as int
                - 1] as int],
            shortest != u16::MAX ==> levels_proof::queue_ceiling(
                distance@,
                queue@,
                shortest as int + 1,
            ),
            forall|r: int|
                0 <= r < pair_right@.len() && pair_right@[r] == u16::MAX ==> distance@[r] == 0,
        decreases pair_right@.len() - head,
    {
        proof {
            levels_proof::current_layer(distance@, queue@, head as int);
        }
        let right = usize::from(copy(queue, head));
        head += 1;
        let depth = copy(distance, right);
        if depth > shortest {
            proof {
                levels_proof::queue_budget(
                    transpose.offsets@,
                    transpose.edges@.len(),
                    queue@,
                    head as int - 1,
                );
                levels_proof::finish_layer(distance@, queue@, head as int - 1);
                levels_proof::scanned_skipped(
                    transpose,
                    pair_left@,
                    pair_right@,
                    distance@,
                    queue@,
                    roots@,
                    shortest,
                    head as int,
                );
            }
            continue;
        }
        let start = usize::from(copy(transpose.offsets, right));
        let end = usize::from(copy(transpose.offsets, right + 1));
        let mut edge = start;
        while edge < end
            invariant
                levels_proof::reverse_domain(transpose, pair_left@, pair_right@),
                distance@.len() == pair_right@.len(),
                queue.valid(),
                roots.valid(),
                levels_proof::queued(distance@, queue@),
                0 < head <= queue@.len(),
                levels_proof::sorted_queue(distance@, queue@),
                levels_proof::queue_ceiling(distance@, queue@, depth as int + 1),
                levels_proof::distance_witness(
                    transpose.offsets@,
                    transpose.edges@,
                    pair_left@,
                    pair_right@,
                    distance@,
                ),
                levels_proof::roots_sound(
                    transpose.offsets@,
                    transpose.edges@,
                    pair_left@,
                    distance@,
                    roots@,
                    shortest,
                ),
                levels_proof::scanned_prefix(
                    transpose.offsets@,
                    transpose.edges@,
                    pair_left@,
                    distance@,
                    queue@,
                    roots@,
                    shortest,
                    head as int,
                    edge as int,
                ),
                right == queue@[head as int - 1],
                depth == distance@[right as int],
                depth <= head - 1,
                start == transpose.offsets@[right as int],
                end == transpose.offsets@[right as int + 1],
                start <= edge <= end,
                levels_proof::roots_free(roots@, pair_left@),
                roots@.len() <= levels_proof::selected_sum(
                    levels_proof::row_weights(transpose.offsets@),
                    queue@,
                    head as int - 1,
                ) + edge - start,
                shortest == u16::MAX <==> roots@.len() == 0,
                shortest == u16::MAX || shortest < pair_right@.len(),
                shortest == u16::MAX || shortest == depth,
                forall|r: int|
                    0 <= r < pair_right@.len() && pair_right@[r] == u16::MAX ==> distance@[r] == 0,
            decreases end - edge,
        {
            let left = copy(transpose.edges, edge);
            let matched = copy(pair_left, usize::from(left));
            proof {
                if matched != UNMATCHED_U16 && !(depth < shortest && distance@[matched as int]
                    == UNMATCHED_U16) {
                    if depth < shortest {
                        levels_proof::queued_ceiling(
                            distance@,
                            queue@,
                            depth as int + 1,
                            matched as int,
                        );
                    }
                    levels_proof::scanned_step(
                        transpose.offsets@,
                        transpose.edges@,
                        pair_left@,
                        distance@,
                        distance@,
                        queue@,
                        queue@,
                        roots@,
                        roots@,
                        shortest,
                        shortest,
                        head as int,
                        edge as int,
                    );
                }
            }
            if matched == UNMATCHED_U16 {
                proof {
                    levels_proof::roots_room(
                        transpose.offsets@,
                        transpose.edges@.len(),
                        queue@,
                        head as int,
                        edge as int,
                        roots@.len() as int,
                    );
                    levels_proof::roots_pushed(
                        transpose.offsets@,
                        transpose.edges@,
                        pair_left@,
                        distance@,
                        roots@,
                        shortest,
                        right as int,
                        edge as int,
                    );
                    levels_proof::monotone_root(
                        distance@,
                        queue@,
                        roots@,
                        shortest,
                        depth,
                        head as int,
                        left,
                    );
                    levels_proof::free_slot(
                        transpose.edges@,
                        pair_left@,
                        distance@,
                        roots@,
                        right as int,
                        edge as int,
                    );
                    levels_proof::scanned_step(
                        transpose.offsets@,
                        transpose.edges@,
                        pair_left@,
                        distance@,
                        distance@,
                        queue@,
                        queue@,
                        roots@,
                        roots@.push(left),
                        shortest,
                        depth,
                        head as int,
                        edge as int,
                    );
                }
                shortest = depth;
                roots.push(left);
            } else if depth < shortest && copy(distance, usize::from(matched)) == UNMATCHED_U16 {
                let next_depth = depth + 1;
                proof {
                    levels_proof::queue_pushed(distance@, queue@, matched, next_depth);
                    levels_proof::pushed_layers(distance@, queue@, matched, next_depth);
                    levels_proof::selected_pushed(
                        levels_proof::row_weights(transpose.offsets@),
                        queue@,
                        head as int - 1,
                        matched,
                    );
                    levels_proof::witness_pushed(
                        transpose.offsets@,
                        transpose.edges@,
                        pair_left@,
                        pair_right@,
                        distance@,
                        right as int,
                        edge as int,
                        matched,
                        next_depth,
                    );
                    levels_proof::roots_distance_changed(
                        transpose.offsets@,
                        transpose.edges@,
                        pair_left@,
                        distance@,
                        roots@,
                        shortest,
                        matched,
                        next_depth,
                    );
                    levels_proof::monotone_discovery(
                        distance@,
                        queue@,
                        roots@,
                        shortest,
                        head as int,
                        matched,
                        next_depth,
                    );
                    levels_proof::scanned_step(
                        transpose.offsets@,
                        transpose.edges@,
                        pair_left@,
                        distance@,
                        distance@.update(matched as int, next_depth),
                        queue@,
                        queue@.push(matched),
                        roots@,
                        roots@,
                        shortest,
                        shortest,
                        head as int,
                        edge as int,
                    );
                }
                *get_mut(distance, usize::from(matched)) = next_depth;
                queue.push(matched);
            }
            edge += 1;
        }
        proof {
            levels_proof::finish_layer(distance@, queue@, head as int - 1);
            levels_proof::scanned_finished(
                transpose.offsets@,
                transpose.edges@,
                pair_left@,
                distance@,
                queue@,
                roots@,
                shortest,
                head as int,
            );
        }
    }
    proof {
        levels_proof::final_scanned(
            transpose.offsets@,
            transpose.edges@,
            pair_left@,
            distance@,
            queue@,
            roots@,
            shortest,
        );
        levels_proof::final_cut_bound(distance@, queue@, shortest);
        levels_proof::queue_budget(transpose.offsets@, transpose.edges@.len(), queue@, head as int);
    }
    if shortest == UNMATCHED_U16 {
        None
    } else {
        Some(shortest)
    }
}

/// 从空闲右顶点反向遍历交替路径，记录最短层上的空闲左顶点。
/// `right_distance` 以匹配边数计数，最短增广路径有 2 * depth + 1 条边。
fn build_reverse_levels(scratch: &mut HkScratch) -> (result: Option<u16>)
    requires
        proof::buffers_valid(old(scratch)),
        levels_proof::reverse_arrays(
            old(scratch).transpose_offsets@,
            old(scratch).transpose_edges@,
            old(scratch).pair_left@,
            old(scratch).pair_right@,
        ),
        old(scratch).right_distance@.len() == old(scratch).pair_right@.len(),
        old(scratch).reachable_left@.len() == old(scratch).pair_left@.len(),
    ensures
        proof::buffers_valid(final(scratch)),
        levels_proof::queued(final(scratch).right_distance@, final(scratch).queue@),
        final(scratch).right_distance@.len() == old(scratch).pair_right@.len(),
        final(scratch).shortest_roots@.len() <= old(scratch).transpose_edges@.len(),
        levels_proof::roots_free(final(scratch).shortest_roots@, old(scratch).pair_left@),
        levels_proof::distance_witness(
            old(scratch).transpose_offsets@,
            old(scratch).transpose_edges@,
            old(scratch).pair_left@,
            old(scratch).pair_right@,
            final(scratch).right_distance@,
        ),
        levels_proof::roots_sound(
            old(scratch).transpose_offsets@,
            old(scratch).transpose_edges@,
            old(scratch).pair_left@,
            final(scratch).right_distance@,
            final(scratch).shortest_roots@,
            match result {
                Some(depth) => depth,
                None => u16::MAX,
            },
        ),
        levels_proof::global_closed(
            old(scratch).transpose_offsets@,
            old(scratch).transpose_edges@,
            old(scratch).pair_left@,
            final(scratch).right_distance@,
            final(scratch).shortest_roots@,
            match result {
                Some(depth) => depth,
                None => u16::MAX,
            },
        ),
        final(scratch).reachable_left@ == Seq::new(old(scratch).pair_left@.len(), |_: int| false),
        forall|right: int|
            0 <= right < old(scratch).pair_right@.len() && old(scratch).pair_right@[right]
                == u16::MAX ==> final(scratch).right_distance@[right] == 0,
        forall|right: int|
            0 <= right < final(scratch).right_distance@.len()
                && final(scratch).right_distance@[right] != u16::MAX
                ==> final(scratch).right_distance@[right] < old(scratch).pair_right@.len(),
        match result {
            Some(depth) => depth < old(scratch).pair_right@.len()
                && final(scratch).shortest_roots@.len() > 0 && (forall|right: int|
                0 <= right < final(scratch).right_distance@.len()
                    && final(scratch).right_distance@[right] != u16::MAX
                    ==> final(scratch).right_distance@[right] <= depth as int + 1),
            None => final(scratch).shortest_roots@.len() == 0,
        },
        final(scratch).pair_left == old(scratch).pair_left,
        final(scratch).pair_right == old(scratch).pair_right,
        final(scratch).transpose_offsets == old(scratch).transpose_offsets,
        final(scratch).transpose_edges == old(scratch).transpose_edges,
        final(scratch).unmatched_lefts == old(scratch).unmatched_lefts,
        final(scratch).reachable_right == old(scratch).reachable_right,
        final(scratch).dfs_stack == old(scratch).dfs_stack,
{
    {
        let transpose = SparseAdjacencyRef {
            offsets: scratch.transpose_offsets.as_slice(),
            edges: scratch.transpose_edges.as_slice(),
        };
        reverse_levels(
            &transpose,
            scratch.pair_left.as_slice(),
            scratch.pair_right.as_slice(),
            scratch.right_distance.as_mut_slice(),
            scratch.reachable_left.as_mut_slice(),
            &mut scratch.queue,
            &mut scratch.shortest_roots,
        )
    }
}

fn augment_phase(
    adjacency: &SparseAdjacencyRef<'_>,
    scratch: &mut HkScratch,
    shortest_depth: u16,
) -> (result: usize)
    requires
        proof::buffers_valid(old(scratch)),
        phase_proof::certificate(
            adjacency.offsets@,
            adjacency.edges@,
            old(scratch).transpose_offsets@,
            old(scratch).transpose_edges@,
            old(scratch).pair_left@,
            old(scratch).pair_right@,
            old(scratch).right_distance@,
            old(scratch).shortest_roots@,
            shortest_depth,
        ),
        old(scratch).reachable_left@ == Seq::new(old(scratch).pair_left@.len(), |_: int| false),
        proof::free_lefts(old(scratch).pair_left@, old(scratch).unmatched_lefts@),
    ensures
        proof::buffers_valid(final(scratch)),
        0 < result <= old(scratch).pair_left@.len(),
        proof::matching_valid(
            adjacency.offsets@,
            adjacency.edges@,
            final(scratch).pair_left@,
            final(scratch).pair_right@,
        ),
        proof::matched_preserved(old(scratch).pair_left@, final(scratch).pair_left@),
        proof::matched_preserved(old(scratch).pair_right@, final(scratch).pair_right@),
        proof::matched_count(final(scratch).pair_left@, final(scratch).pair_left@.len() as int)
            == proof::matched_count(old(scratch).pair_left@, old(scratch).pair_left@.len() as int)
            + result,
        proof::free_lefts(final(scratch).pair_left@, final(scratch).unmatched_lefts@),
        final(scratch).reachable_left@.len() == old(scratch).reachable_left@.len(),
        final(scratch).transpose_offsets == old(scratch).transpose_offsets,
        final(scratch).transpose_edges == old(scratch).transpose_edges,
        final(scratch).right_distance == old(scratch).right_distance,
        final(scratch).queue == old(scratch).queue,
        final(scratch).shortest_roots == old(scratch).shortest_roots,
        final(scratch).reachable_right == old(scratch).reachable_right,
{
    let augmentations = augment_roots(
        adjacency,
        scratch.pair_left.as_mut_slice(),
        scratch.pair_right.as_mut_slice(),
        scratch.right_distance.as_slice(),
        scratch.shortest_roots.as_slice(),
        shortest_depth,
        scratch.reachable_left.as_mut_slice(),
        &mut scratch.dfs_stack,
        Ghost(scratch.transpose_offsets@),
        Ghost(scratch.transpose_edges@),
    );
    proof {
        phase_proof::filtered_free(
            old(scratch).pair_left@,
            scratch.pair_left@,
            scratch.unmatched_lefts@,
        );
    }
    crate::optimal::search::remove_matched(&scratch.pair_left, &mut scratch.unmatched_lefts);
    augmentations
}

/// 根列表只负责调度；路径搜索和配对提交各自独占所修改的缓冲。
#[allow(clippy::too_many_arguments, reason = "匹配、分层和搜索缓冲分别借用")]
fn augment_roots(
    adjacency: &SparseAdjacencyRef<'_>,
    pair_left: &mut [u16],
    pair_right: &mut [u16],
    distance: &[u16],
    roots: &[u16],
    shortest_depth: u16,
    seen: &mut [bool],
    stack: &mut ChordBuffer<DfsFrame>,
    Ghost(transpose_offsets): Ghost<Seq<u16>>,
    Ghost(transpose_edges): Ghost<Seq<u16>>,
) -> (result: usize)
    requires
        phase_proof::certificate(
            adjacency.offsets@,
            adjacency.edges@,
            transpose_offsets,
            transpose_edges,
            old(pair_left)@,
            old(pair_right)@,
            distance@,
            roots@,
            shortest_depth,
        ),
        old(seen)@ == Seq::new(old(pair_left)@.len(), |_: int| false),
        old(stack).valid(),
    ensures
        final(stack).valid(),
        0 < result <= old(pair_left)@.len(),
        final(seen)@.len() == old(seen)@.len(),
        path_proof::domain(
            adjacency.offsets@,
            adjacency.edges@,
            final(pair_left)@,
            final(pair_right)@,
            distance@,
            shortest_depth,
        ),
        proof::matching_valid(
            adjacency.offsets@,
            adjacency.edges@,
            final(pair_left)@,
            final(pair_right)@,
        ),
        proof::matched_preserved(old(pair_left)@, final(pair_left)@),
        proof::matched_preserved(old(pair_right)@, final(pair_right)@),
        proof::matched_count(final(pair_left)@, final(pair_left)@.len() as int)
            == proof::matched_count(old(pair_left)@, old(pair_left)@.len() as int) + result,
{
    proof {
        phase_proof::certificate_fields(
            adjacency.offsets@,
            adjacency.edges@,
            transpose_offsets,
            transpose_edges,
            pair_left@,
            pair_right@,
            distance@,
            roots@,
            shortest_depth,
        );
    }
    let mut augmentations = 0usize;
    let mut index = 0;
    while index < roots.len()
        invariant
            index <= roots@.len(),
            stack.valid(),
            phase_proof::certificate(
                adjacency.offsets@,
                adjacency.edges@,
                transpose_offsets,
                transpose_edges,
                old(pair_left)@,
                old(pair_right)@,
                distance@,
                roots@,
                shortest_depth,
            ),
            levels_proof::roots_free(roots@, old(pair_left)@),
            roots@.len() > 0,
            seen@.len() == old(pair_left)@.len(),
            old(pair_left)@.len() <= 1953,
            path_proof::domain(
                adjacency.offsets@,
                adjacency.edges@,
                pair_left@,
                pair_right@,
                distance@,
                shortest_depth,
            ),
            proof::matching_valid(adjacency.offsets@, adjacency.edges@, pair_left@, pair_right@),
            proof::matched_preserved(old(pair_left)@, pair_left@),
            proof::matched_preserved(old(pair_right)@, pair_right@),
            proof::matched_count(pair_left@, pair_left@.len() as int) == proof::matched_count(
                old(pair_left)@,
                old(pair_left)@.len() as int,
            ) + augmentations,
            augmentations <= index,
            index > 0 ==> augmentations > 0,
            index == 0 ==> pair_left@ == old(pair_left)@ && pair_right@ == old(pair_right)@ && seen@
                == Seq::new(old(pair_left)@.len(), |_: int| false),
        decreases roots@.len() - index,
    {
        let left = usize::from(copy(roots, index));
        if !copy(seen, left) && copy(pair_left, left) == UNMATCHED_U16 {
            let found = dfs(
                left,
                adjacency,
                pair_left,
                pair_right,
                distance,
                shortest_depth,
                seen,
                stack,
            );
            if found {
                augmentations += 1;
                proof {
                    phase_proof::count_bound(pair_left@, pair_left@.len() as int);
                }
            }
            proof {
                if !found && index == 0 {
                    assert(stack@ =~= Seq::<DfsFrame>::empty());
                    phase_proof::first_failure(
                        adjacency.offsets@,
                        adjacency.edges@,
                        transpose_offsets,
                        transpose_edges,
                        old(pair_left)@,
                        old(pair_right)@,
                        distance@,
                        roots@,
                        shortest_depth,
                        seen@,
                    );
                }
            }
        }
        index += 1;
    }
    proof {
        phase_proof::count_bound(pair_left@, pair_left@.len() as int);
    }
    augmentations
}

#[allow(
    clippy::too_many_arguments,
    reason = "路径搜索和配对提交独占各自输出缓冲"
)]
#[inline(always)]
fn dfs(
    start_left: usize,
    adjacency: &SparseAdjacencyRef<'_>,
    pair_left: &mut [u16],
    pair_right: &mut [u16],
    distance: &[u16],
    shortest_depth: u16,
    seen: &mut [bool],
    stack: &mut ChordBuffer<DfsFrame>,
) -> (result: bool)
    requires
        path_proof::domain(
            adjacency.offsets@,
            adjacency.edges@,
            old(pair_left)@,
            old(pair_right)@,
            distance@,
            shortest_depth,
        ),
        old(seen)@.len() == old(pair_left)@.len(),
        start_left < old(pair_left)@.len(),
        old(pair_left)@[start_left as int] == u16::MAX,
        !old(seen)@[start_left as int],
        old(stack).valid(),
    ensures
        final(stack).valid(),
        path_proof::state(
            adjacency.offsets@,
            adjacency.edges@,
            old(pair_left)@,
            old(pair_right)@,
            distance@,
            shortest_depth,
            old(seen)@,
            final(seen)@,
            final(stack)@,
            start_left as int,
        ),
        path_proof::domain(
            adjacency.offsets@,
            adjacency.edges@,
            final(pair_left)@,
            final(pair_right)@,
            distance@,
            shortest_depth,
        ),
        path_proof::increased(old(seen)@, final(seen)@),
        final(seen)@[start_left as int],
        proof::matching_valid(
            adjacency.offsets@,
            adjacency.edges@,
            final(pair_left)@,
            final(pair_right)@,
        ),
        proof::matched_preserved(old(pair_left)@, final(pair_left)@),
        proof::matched_preserved(old(pair_right)@, final(pair_right)@),
        proof::matched_count(final(pair_left)@, final(pair_left)@.len() as int)
            == proof::matched_count(old(pair_left)@, old(pair_left)@.len() as int) + if result {
            1nat
        } else {
            0nat
        },
        !result ==> final(pair_left)@ == old(pair_left)@ && final(pair_right)@ == old(pair_right)@
            && final(stack)@.len() == 0,
        result ==> proof::path_state(
            old(pair_left)@,
            old(pair_right)@,
            final(pair_left)@,
            final(pair_right)@,
            adjacency.edges@,
            final(stack)@,
            final(pair_left)@[final(stack)@.last().left as int],
            0,
        ),
        result ==> proof::path_links(
            adjacency.offsets@,
            adjacency.edges@,
            old(pair_left)@,
            old(pair_right)@,
            final(stack)@,
            final(pair_left)@[final(stack)@.last().left as int],
        ) && (final(stack)@.len() == shortest_depth as int + 1),
{
    let terminal = find_path(
        start_left,
        adjacency,
        pair_right,
        distance,
        shortest_depth,
        seen,
        stack,
        Ghost(pair_left@),
    );
    proof {
        path_proof::observed(
            adjacency.offsets@,
            adjacency.edges@,
            pair_left@,
            pair_right@,
            distance@,
            shortest_depth,
            old(seen)@,
            seen@,
            stack@,
            start_left as int,
        );
    }
    if let Some(right) = terminal {
        crate::optimal::matching::commit_path(
            adjacency,
            stack.as_slice(),
            usize::from(right),
            pair_left,
            pair_right,
        );
        proof {
            path_proof::after_commit(
                adjacency.offsets@,
                adjacency.edges@,
                old(pair_left)@,
                old(pair_right)@,
                distance@,
                shortest_depth,
                pair_left@,
                pair_right@,
            );
            path_proof::last_assigned(
                old(pair_left)@,
                old(pair_right)@,
                pair_left@,
                pair_right@,
                adjacency.edges@,
                stack@,
                right,
            );
        }
        true
    } else {
        proof {
            path_proof::unmodified(
                adjacency.offsets@,
                adjacency.edges@,
                pair_left@,
                pair_right@,
                distance@,
                shortest_depth,
            );
        }
        false
    }
}

/// 在只读匹配上找交替路径；只走本轮最短层，成功的栈直接交给配对提交核。
#[allow(
    clippy::too_many_arguments,
    reason = "只读图、匹配及分层参数与搜索缓冲分别借用"
)]
#[inline(always)]
fn find_path(
    start_left: usize,
    adjacency: &SparseAdjacencyRef<'_>,
    pair_right: &[u16],
    distance: &[u16],
    shortest_depth: u16,
    seen: &mut [bool],
    stack: &mut ChordBuffer<DfsFrame>,
    Ghost(pair_left): Ghost<Seq<u16>>,
) -> (result: Option<u16>)
    requires
        path_proof::domain(
            adjacency.offsets@,
            adjacency.edges@,
            pair_left,
            pair_right@,
            distance@,
            shortest_depth,
        ),
        old(seen)@.len() == pair_left.len(),
        start_left < pair_left.len(),
        pair_left[start_left as int] == u16::MAX,
        !old(seen)@[start_left as int],
        old(stack).valid(),
    ensures
        final(stack).valid(),
        path_proof::state(
            adjacency.offsets@,
            adjacency.edges@,
            pair_left,
            pair_right@,
            distance@,
            shortest_depth,
            old(seen)@,
            final(seen)@,
            final(stack)@,
            start_left as int,
        ),
        match result {
            Some(right) => proof::path_links(
                adjacency.offsets@,
                adjacency.edges@,
                pair_left,
                pair_right@,
                final(stack)@,
                right,
            ) && (final(stack)@.len() == shortest_depth as int + 1),
            None => final(stack)@.len() == 0,
        },
{
    proof {
        path_proof::bounds(
            adjacency.offsets@,
            adjacency.edges@,
            pair_left,
            pair_right@,
            distance@,
            shortest_depth,
        );
        path_proof::start(
            adjacency.offsets@,
            adjacency.edges@,
            pair_left,
            pair_right@,
            distance@,
            shortest_depth,
            seen@,
            start_left as int,
        );
    }
    stack.clear();
    stack.push(
        DfsFrame { left: u16_index(start_left), next_edge: copy(adjacency.offsets, start_left) },
    );
    *get_mut(seen, start_left) = true;
    while !stack.is_empty()
        invariant
            old(seen)@ == old(seen)@,
            stack.valid(),
            path_proof::state(
                adjacency.offsets@,
                adjacency.edges@,
                pair_left,
                pair_right@,
                distance@,
                shortest_depth,
                old(seen)@,
                seen@,
                stack@,
                start_left as int,
            ),
        decreases path_proof::work(seen@, stack@),
    {
        proof {
            path_proof::at(
                adjacency.offsets@,
                adjacency.edges@,
                pair_left,
                pair_right@,
                distance@,
                shortest_depth,
                old(seen)@,
                seen@,
                stack@,
                start_left as int,
            );
        }
        let ghost prior_work = path_proof::work(seen@, stack@);
        let top = stack.len() - 1;
        let frame = copy(stack.as_slice(), top);
        let left = frame.left;
        let mut edge = frame.next_edge;
        let left = usize::from(left);
        let mut descended = false;
        let end = copy(adjacency.offsets, left + 1);
        while edge < end && !descended
            invariant
                old(seen)@ == old(seen)@,
                stack.valid(),
                path_proof::state(
                    adjacency.offsets@,
                    adjacency.edges@,
                    pair_left,
                    pair_right@,
                    distance@,
                    shortest_depth,
                    old(seen)@,
                    seen@,
                    stack@,
                    start_left as int,
                ),
                path_proof::domain(
                    adjacency.offsets@,
                    adjacency.edges@,
                    pair_left,
                    pair_right@,
                    distance@,
                    shortest_depth,
                ),
                seen@.len() == pair_left.len(),
                pair_left.len() <= 1953,
                pair_right@.len() <= 1953,
                0 < stack@.len(),
                left < pair_left.len(),
                adjacency.offsets@.len() == pair_left.len() + 1,
                end == adjacency.offsets@[left as int + 1],
                adjacency.offsets@[left as int] <= edge <= end,
                end <= adjacency.edges@.len(),
                adjacency.edges@.len() <= 3969,
                !descended ==> path_proof::work(seen@, stack@) == prior_work,
                descended ==> path_proof::work(seen@, stack@) < prior_work,
                !descended ==> top + 1 == stack@.len() && left == stack@[top as int].left
                    && path_proof::closed(
                    adjacency.offsets@,
                    adjacency.edges@,
                    pair_left,
                    pair_right@,
                    distance@,
                    shortest_depth,
                    seen@,
                    left as int,
                    edge as int,
                ) && (path_proof::rank(pair_left, distance@, shortest_depth, left as int)
                    == shortest_depth as int + 2 - stack@.len()),
            decreases end - edge,
        {
            proof {
                path_proof::slot(
                    adjacency.offsets@,
                    adjacency.edges@,
                    pair_left,
                    pair_right@,
                    distance@,
                    shortest_depth,
                    left as int,
                    edge as int,
                );
            }
            let current = edge;
            let right = usize::from(copy(adjacency.edges, usize::from(current)));
            edge += 1;
            if usize::from(copy(distance, right)) + stack.len() != usize::from(shortest_depth) + 1 {
                proof {
                    path_proof::scan(
                        adjacency.offsets@,
                        adjacency.edges@,
                        pair_left,
                        pair_right@,
                        distance@,
                        shortest_depth,
                        seen@,
                        left as int,
                        current as int,
                    );
                }
                continue;
            }
            let matched = copy(pair_right, right);
            if matched == UNMATCHED_U16 {
                proof {
                    path_proof::found(
                        adjacency.offsets@,
                        adjacency.edges@,
                        pair_left,
                        pair_right@,
                        distance@,
                        shortest_depth,
                        old(seen)@,
                        seen@,
                        stack@,
                        start_left as int,
                        current as int,
                    );
                }
                return Some(u16_index(right));
            }
            let next_left = usize::from(matched);
            proof {
                if seen@[next_left as int] {
                    path_proof::scan(
                        adjacency.offsets@,
                        adjacency.edges@,
                        pair_left,
                        pair_right@,
                        distance@,
                        shortest_depth,
                        seen@,
                        left as int,
                        current as int,
                    );
                }
            }
            if !copy(seen, next_left) {
                proof {
                    path_proof::descend(
                        adjacency.offsets@,
                        adjacency.edges@,
                        pair_left,
                        pair_right@,
                        distance@,
                        shortest_depth,
                        old(seen)@,
                        seen@,
                        stack@,
                        start_left as int,
                        current as int,
                    );
                }
                {
                    get_mut(stack.as_mut_slice(), top).next_edge = edge;
                }
                *get_mut(seen, next_left) = true;
                stack.push(
                    DfsFrame { left: matched, next_edge: copy(adjacency.offsets, next_left) },
                );
                descended = true;
            }
        }
        if !descended {
            proof {
                path_proof::ascend(
                    adjacency.offsets@,
                    adjacency.edges@,
                    pair_left,
                    pair_right@,
                    distance@,
                    shortest_depth,
                    old(seen)@,
                    seen@,
                    stack@,
                    start_left as int,
                );
            }
            stack.pop();
        }
    }
    None
}

/// 将最终反向 BFS 的对偶覆盖编码为左侧选中、右侧排除标记。
///
/// 若左侧已全部匹配，右侧全体就是最大独立集，不能读取成功 BFS 的旧层次。
/// 否则最后一次 BFS 必须失败：没有最短深度截断，`right_distance` 恰好记录
/// 从空闲右顶点出发的完整交替可达集 `Z_R`。此时 `Z_L` 中的每个左顶点均已匹配，
/// 且其匹配右顶点也在 `Z_R`；反过来也成立。因此最大独立集为 `(L \ Z_L) ∪ Z_R`。
/// 保留调用方现有的布尔编码，避免再从空闲左顶点扫描一次冲突边。
fn collect_independent_set_marks(_adjacency: &SparseAdjacencyRef<'_>, scratch: &mut HkScratch)
    requires
        phase_proof::completed(_adjacency, old(scratch)),
    ensures
        phase_proof::completed(_adjacency, final(scratch)),
        proof::buffers_valid(final(scratch)),
        final(scratch).pair_left == old(scratch).pair_left,
        final(scratch).pair_right == old(scratch).pair_right,
        proof::marks_certificate(
            _adjacency.offsets@,
            _adjacency.edges@,
            final(scratch).pair_left@,
            final(scratch).pair_right@,
            final(scratch).reachable_left@,
            final(scratch).reachable_right@,
        ),
        crate::chord_graph::proof::marks_match(
            final(scratch).pair_left@,
            final(scratch).right_distance@,
            final(scratch).unmatched_lefts@.len() == 0,
            final(scratch).reachable_left@,
            final(scratch).reachable_right@,
        ),
{
    proof {
        reveal(phase_proof::completed);
    }
    if scratch.unmatched_lefts.is_empty() {
        fill_search(scratch.reachable_left.as_mut_slice(), false);
        fill_search(scratch.reachable_right.as_mut_slice(), false);
        proof {
            cover_proof::collect_certificate(
                _adjacency,
                scratch,
                scratch.reachable_left@,
                scratch.reachable_right@,
            );
        }
        return;
    }
    crate::chord_graph::mark_independent_set(
        scratch.pair_left.as_slice(),
        scratch.right_distance.as_slice(),
        false,
        scratch.reachable_left.as_mut_slice(),
        scratch.reachable_right.as_mut_slice(),
    );
    proof {
        cover_proof::collect_certificate(
            _adjacency,
            scratch,
            scratch.reachable_left@,
            scratch.reachable_right@,
        );
    }
}

} // verus!
#[cfg(verus_only)]
pub(super) mod levels_proof {
    //! 反向 BFS 的唯一队列、行扫描预算与层次证明。
    use super::*;

    verus! {

broadcast use vstd::seq_lib::group_seq_properties;

pub(crate) open spec fn bounded_ids(ids: Seq<u16>, limit: nat) -> bool {
    ids.no_duplicates() && forall|i: int| 0 <= i < ids.len() ==> #[trigger] ids[i] < limit
}

pub(crate) proof fn ids_subset(ids: Seq<u16>, limit: nat)
    requires
        bounded_ids(ids, limit),
        limit <= 1953,
    ensures
        Seq::new(limit, |i: int| i as u16).no_duplicates(),
        ids.to_set().subset_of(Seq::new(limit, |i: int| i as u16).to_set()),
{
    let all = Seq::new(limit, |i: int| i as u16);
    assert(all.no_duplicates());
    assert(ids.to_set().subset_of(all.to_set())) by {
        assert forall|id: u16| ids.to_set().contains(id) implies all.to_set().contains(id) by {
            let i = choose|i: int| 0 <= i < ids.len() && ids[i] == id;
            assert(all[id as int] == id);
        }
    }
}

pub(crate) proof fn ids_bound(ids: Seq<u16>, limit: nat)
    requires
        bounded_ids(ids, limit),
        limit <= 1953,
    ensures
        ids.len() <= limit,
{
    ids_subset(ids, limit);
    let all = Seq::new(limit, |i: int| i as u16);
    ids.unique_seq_to_set();
    all.unique_seq_to_set();
    vstd::set_lib::lemma_len_subset(ids.to_set(), all.to_set());
}

pub(crate) proof fn ids_room(ids: Seq<u16>, limit: nat, id: u16)
    requires
        bounded_ids(ids, limit),
        limit <= 1953,
        id < limit,
        !ids.contains(id),
    ensures
        ids.len() < limit,
{
    ids_subset(ids, limit);
    let all = Seq::new(limit, |i: int| i as u16);
    ids.unique_seq_to_set();
    all.unique_seq_to_set();
    assert(all[id as int] == id);
    ids.to_set().lemma_subset_not_in_lt(all.to_set(), id);
}

pub(crate) open spec fn weights_sum(weights: Seq<int>, end: int) -> int
    recommends
        0 <= end <= weights.len(),
    decreases end,
{
    if end <= 0 {
        0
    } else {
        weights_sum(weights, end - 1) + weights[end - 1]
    }
}

pub(crate) open spec fn selected_sum(weights: Seq<int>, ids: Seq<u16>, end: int) -> int
    recommends
        0 <= end <= ids.len(),
    decreases end,
{
    if end <= 0 {
        0
    } else {
        selected_sum(weights, ids, end - 1) + weights[ids[end - 1] as int]
    }
}

pub(crate) proof fn weights_nonnegative(weights: Seq<int>, end: int)
    requires
        0 <= end <= weights.len(),
        forall|i: int| 0 <= i < end ==> #[trigger] weights[i] >= 0,
    ensures
        weights_sum(weights, end) >= 0,
    decreases end,
{
    if end > 0 {
        weights_nonnegative(weights, end - 1);
    }
}

pub(crate) proof fn weight_removed(weights: Seq<int>, changed: int, end: int)
    requires
        0 <= changed < weights.len(),
        0 <= end <= weights.len(),
    ensures
        weights_sum(weights.update(changed, 0), end) == weights_sum(weights, end) - if changed
            < end {
            weights[changed]
        } else {
            0
        },
    decreases end,
{
    if end > 0 {
        weight_removed(weights, changed, end - 1);
    }
}

pub(crate) proof fn selected_removed(weights: Seq<int>, ids: Seq<u16>, changed: int, end: int)
    requires
        0 <= changed < weights.len(),
        0 <= end <= ids.len(),
        forall|i: int| 0 <= i < end ==> (#[trigger] ids[i]) < weights.len() && ids[i] != changed,
    ensures
        selected_sum(weights.update(changed, 0), ids, end) == selected_sum(weights, ids, end),
    decreases end,
{
    if end > 0 {
        selected_removed(weights, ids, changed, end - 1);
    }
}

pub(crate) proof fn selected_bound(weights: Seq<int>, ids: Seq<u16>, end: int)
    requires
        0 <= end <= ids.len(),
        ids.no_duplicates(),
        forall|i: int| 0 <= i < weights.len() ==> #[trigger] weights[i] >= 0,
        forall|i: int| 0 <= i < ids.len() ==> #[trigger] ids[i] < weights.len(),
    ensures
        0 <= selected_sum(weights, ids, end) <= weights_sum(weights, weights.len() as int),
    decreases end,
{
    if end > 0 {
        let id = ids[end - 1] as int;
        let reduced = weights.update(id, 0);
        selected_bound(reduced, ids, end - 1);
        assert(forall|i: int| 0 <= i < end - 1 ==> (#[trigger] ids[i]) != id);
        selected_removed(weights, ids, id, end - 1);
        weight_removed(weights, id, weights.len() as int);
    } else {
        weights_nonnegative(weights, weights.len() as int);
    }
}

pub(crate) open spec fn row_weights(offsets: Seq<u16>) -> Seq<int> {
    Seq::new((offsets.len() - 1) as nat, |i: int| offsets[i + 1] as int - offsets[i] as int)
}

pub(crate) proof fn row_weights_sum(offsets: Seq<u16>, length: nat, end: int)
    requires
        proof::rows_valid(offsets, length),
        0 <= end < offsets.len(),
    ensures
        weights_sum(row_weights(offsets), end) == offsets[end],
    decreases end,
{
    if end > 0 {
        row_weights_sum(offsets, length, end - 1);
    }
}

pub(crate) proof fn queue_budget(offsets: Seq<u16>, length: nat, ids: Seq<u16>, end: int)
    requires
        proof::rows_valid(offsets, length),
        bounded_ids(ids, (offsets.len() - 1) as nat),
        0 <= end <= ids.len(),
    ensures
        0 <= selected_sum(row_weights(offsets), ids, end) <= length,
{
    let weights = row_weights(offsets);
    assert(forall|i: int| 0 <= i < weights.len() ==> #[trigger] weights[i] >= 0);
    row_weights_sum(offsets, length, offsets.len() as int - 1);
    selected_bound(weights, ids, end);
}

pub(crate) proof fn selected_pushed(weights: Seq<int>, ids: Seq<u16>, end: int, id: u16)
    requires
        0 <= end <= ids.len(),
    ensures
        selected_sum(weights, ids.push(id), end) == selected_sum(weights, ids, end),
    decreases end,
{
    if end > 0 {
        selected_pushed(weights, ids, end - 1, id);
    }
}

pub(crate) proof fn roots_room(
    offsets: Seq<u16>,
    length: nat,
    ids: Seq<u16>,
    head: int,
    edge: int,
    roots: int,
)
    requires
        proof::rows_valid(offsets, length),
        bounded_ids(ids, (offsets.len() - 1) as nat),
        0 < head <= ids.len(),
        offsets[ids[head - 1] as int] <= edge < offsets[ids[head - 1] as int + 1],
        roots <= selected_sum(row_weights(offsets), ids, head - 1) + edge - offsets[ids[head
            - 1] as int],
    ensures
        roots < length <= 3969,
{
    queue_budget(offsets, length, ids, head);
}

pub(crate) open spec fn queued(distance: Seq<u16>, queue: Seq<u16>) -> bool {
    distance.len() <= 1953 && bounded_ids(queue, distance.len()) && queue.len() <= distance.len()
        && (forall|right: int|
        0 <= right < distance.len() ==> ((#[trigger] distance[right]) != u16::MAX
            <==> queue.contains(right as u16))) && forall|i: int|
        0 <= i < queue.len() ==> #[trigger] distance[queue[i] as int] <= i
}

pub(crate) proof fn queue_pushed(distance: Seq<u16>, queue: Seq<u16>, right: u16, depth: u16)
    requires
        queued(distance, queue),
        right < distance.len(),
        distance[right as int] == u16::MAX,
        depth <= queue.len(),
    ensures
        queued(distance.update(right as int, depth), queue.push(right)),
        queue.len() < distance.len(),
{
    assert(!queue.contains(right));
    ids_room(queue, distance.len(), right);
    assert forall|r: int| 0 <= r < distance.len() implies (#[trigger] distance.update(
        right as int,
        depth,
    )[r]) != u16::MAX <==> queue.push(right).contains(r as u16) by {}
    assert(queue.push(right).no_duplicates());
    assert forall|i: int| 0 <= i < queue.push(right).len() implies #[trigger] queue.push(right)[i]
        < distance.len() by {}
    assert(bounded_ids(queue.push(right), distance.len()));
    assert forall|i: int| 0 <= i < queue.push(right).len() implies #[trigger] distance.update(
        right as int,
        depth,
    )[queue.push(right)[i] as int] <= i by {
        if i < queue.len() {
            assert(queue[i] != right);
        }
    }
}

pub(crate) open spec fn reverse_arrays(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
) -> bool {
    proof::rows_valid(offsets, edges.len()) && offsets.len() == rights.len() + 1 && lefts.len()
        <= 1953 && rights.len() <= 1953 && (forall|i: int|
        0 <= i < edges.len() ==> #[trigger] edges[i] < lefts.len()) && (forall|left: int|
        0 <= left < lefts.len() ==> (#[trigger] lefts[left]) == u16::MAX || lefts[left]
            < rights.len())
}

pub(crate) open(in crate::optimal) spec fn reverse_domain(
    transpose: &SparseAdjacencyRef,
    lefts: Seq<u16>,
    rights: Seq<u16>,
) -> bool {
    reverse_arrays(transpose.offsets@, transpose.edges@, lefts, rights)
}

pub(crate) open spec fn roots_free(roots: Seq<u16>, lefts: Seq<u16>) -> bool {
    forall|i: int|
        0 <= i < roots.len() ==> (#[trigger] roots[i]) < lefts.len() && lefts[roots[i] as int]
            == u16::MAX
}

pub(crate) open spec fn seed_distance(distance: Seq<u16>, rights: Seq<u16>, end: int) -> bool {
    distance.len() == rights.len() && 0 <= end <= rights.len() && forall|right: int|
        0 <= right < distance.len() ==> #[trigger] distance[right] == if right < end
            && rights[right] == u16::MAX {
            0u16
        } else {
            u16::MAX
        }
}

pub(crate) open spec fn sorted_queue(distance: Seq<u16>, queue: Seq<u16>) -> bool {
    forall|i: int, j: int|
        0 <= i < j < queue.len() ==> #[trigger] distance[queue[i] as int]
            <= #[trigger] distance[queue[j] as int]
}

pub(crate) open spec fn queue_ceiling(distance: Seq<u16>, queue: Seq<u16>, ceiling: int) -> bool {
    forall|i: int| 0 <= i < queue.len() ==> #[trigger] distance[queue[i] as int] <= ceiling
}

pub(crate) open spec fn layered(distance: Seq<u16>, queue: Seq<u16>, head: int) -> bool {
    sorted_queue(distance, queue) && 0 <= head <= queue.len() && (head < queue.len() ==> forall|
        i: int,
    |
        head <= i < queue.len() ==> #[trigger] distance[queue[i] as int]
            <= distance[queue[head] as int] as int + 1)
}

pub(crate) proof fn seed_layered(distance: Seq<u16>, queue: Seq<u16>, rights: Seq<u16>)
    requires
        queued(distance, queue),
        seed_distance(distance, rights, rights.len() as int),
    ensures
        layered(distance, queue, 0),
{
    assert forall|i: int| 0 <= i < queue.len() implies #[trigger] distance[queue[i] as int]
        == 0 by {}
}

pub(crate) proof fn current_layer(distance: Seq<u16>, queue: Seq<u16>, head: int)
    requires
        queued(distance, queue),
        layered(distance, queue, head),
        head < queue.len(),
    ensures
        queue_ceiling(distance, queue, distance[queue[head] as int] as int + 1),
{
    assert forall|i: int| 0 <= i < queue.len() implies #[trigger] distance[queue[i] as int]
        <= distance[queue[head] as int] as int + 1 by {
        if i < head {
            assert(distance[queue[i] as int] <= distance[queue[head] as int]);
        }
    }
}

pub(crate) proof fn finish_layer(distance: Seq<u16>, queue: Seq<u16>, parent: int)
    requires
        queued(distance, queue),
        sorted_queue(distance, queue),
        0 <= parent < queue.len(),
        queue_ceiling(distance, queue, distance[queue[parent] as int] as int + 1),
    ensures
        layered(distance, queue, parent + 1),
{
    if parent + 1 < queue.len() {
        assert(distance[queue[parent] as int] <= distance[queue[parent + 1] as int]);
    }
}

pub(crate) proof fn pushed_layers(distance: Seq<u16>, queue: Seq<u16>, right: u16, depth: u16)
    requires
        queued(distance, queue),
        sorted_queue(distance, queue),
        queue_ceiling(distance, queue, depth as int),
        right < distance.len(),
        distance[right as int] == u16::MAX,
    ensures
        sorted_queue(distance.update(right as int, depth), queue.push(right)),
        queue_ceiling(distance.update(right as int, depth), queue.push(right), depth as int),
{
    assert(!queue.contains(right));
    let new = distance.update(right as int, depth);
    assert forall|i: int| 0 <= i < queue.len() implies #[trigger] new[queue[i] as int]
        == distance[queue[i] as int] by {
        assert(queue[i] != right);
    }
    assert forall|i: int, j: int|
        0 <= i < j < queue.push(right).len() implies #[trigger] new[queue.push(right)[i] as int]
        <= #[trigger] new[queue.push(right)[j] as int] by {
        if j < queue.len() {
            assert(distance[queue[i] as int] <= distance[queue[j] as int]);
        }
    }
}

pub(crate) proof fn queued_ceiling(distance: Seq<u16>, queue: Seq<u16>, ceiling: int, right: int)
    requires
        queued(distance, queue),
        queue_ceiling(distance, queue, ceiling),
        0 <= right < distance.len(),
        distance[right] != u16::MAX,
    ensures
        distance[right] <= ceiling,
{
    assert(queue.contains(right as u16));
    let i = choose|i: int| 0 <= i < queue.len() && queue[i] == right;
}

pub(crate) open spec fn reverse_arc(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    from: int,
    target: int,
) -> bool {
    0 <= from < offsets.len() - 1 && 0 <= target < offsets.len() - 1 && target != u16::MAX
        && exists|edge: int|
        offsets[from] <= edge < offsets[from + 1] && (#[trigger] edges[edge]) < lefts.len()
            && lefts[edges[edge] as int] == target
}

pub(crate) open spec fn reverse_walk(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    path: Seq<int>,
    right: int,
    depth: int,
) -> bool {
    0 <= depth && path.len() == depth + 1 && path.last() == right && (forall|i: int|
        0 <= i < path.len() ==> 0 <= (#[trigger] path[i]) < rights.len()) && rights[path[0]]
        == u16::MAX && forall|i: int|
        0 <= i < depth ==> reverse_arc(offsets, edges, lefts, (#[trigger] path[i]), path[i + 1])
}

pub(crate) open spec fn reach_at(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    right: int,
    depth: int,
) -> bool {
    exists|path: Seq<int>| #[trigger]
        reverse_walk(offsets, edges, lefts, rights, path, right, depth)
}

#[verifier::opaque]
pub(crate) open spec fn distance_witness(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
) -> bool {
    distance.len() == rights.len() && forall|right: int|
        0 <= right < distance.len() && (#[trigger] distance[right]) != u16::MAX ==> reach_at(
            offsets,
            edges,
            lefts,
            rights,
            right,
            distance[right] as int,
        )
}

pub(crate) proof fn reach_step(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    parent: int,
    target: int,
    depth: int,
)
    requires
        0 <= depth,
        0 <= target < rights.len(),
        reach_at(offsets, edges, lefts, rights, parent, depth),
        reverse_arc(offsets, edges, lefts, parent, target),
    ensures
        reach_at(offsets, edges, lefts, rights, target, depth + 1),
{
    let path = choose|path: Seq<int>|
        reverse_walk(offsets, edges, lefts, rights, path, parent, depth);
    let extended = path.push(target);
    assert forall|i: int| 0 <= i < depth + 1 implies reverse_arc(
        offsets,
        edges,
        lefts,
        (#[trigger] extended[i]),
        extended[i + 1],
    ) by {
        if i < depth {
            assert(reverse_arc(offsets, edges, lefts, path[i], path[i + 1]));
        }
    }
    assert(reverse_walk(offsets, edges, lefts, rights, extended, target, depth + 1));
}

pub(crate) proof fn seed_witness(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
)
    requires
        seed_distance(distance, rights, rights.len() as int),
    ensures
        distance_witness(offsets, edges, lefts, rights, distance),
{
    reveal(distance_witness);
    assert forall|right: int|
        0 <= right < distance.len() && (#[trigger] distance[right]) != u16::MAX implies reach_at(
        offsets,
        edges,
        lefts,
        rights,
        right,
        distance[right] as int,
    ) by {
        assert(reverse_walk(offsets, edges, lefts, rights, seq![right], right, 0));
    }
}

pub(crate) proof fn witness_pushed(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    parent: int,
    edge: int,
    target: u16,
    depth: u16,
)
    requires
        distance_witness(offsets, edges, lefts, rights, distance),
        offsets.len() == rights.len() + 1,
        0 <= parent < rights.len(),
        distance[parent] != u16::MAX,
        offsets[parent] <= edge < offsets[parent + 1],
        edges[edge] < lefts.len(),
        lefts[edges[edge] as int] == target,
        target != u16::MAX,
        target < rights.len(),
        distance[target as int] == u16::MAX,
        depth as int == distance[parent] as int + 1,
    ensures
        distance_witness(offsets, edges, lefts, rights, distance.update(target as int, depth)),
{
    hide(reach_at);
    reveal(distance_witness);
    assert(reverse_arc(offsets, edges, lefts, parent, target as int));
    assert(reach_at(offsets, edges, lefts, rights, parent, distance[parent] as int));
    reach_step(offsets, edges, lefts, rights, parent, target as int, distance[parent] as int);
    assert forall|right: int|
        0 <= right < distance.len() && (#[trigger] distance.update(target as int, depth)[right])
            != u16::MAX implies reach_at(
        offsets,
        edges,
        lefts,
        rights,
        right,
        distance.update(target as int, depth)[right] as int,
    ) by {
        if right != target {
            assert(distance[right] != u16::MAX);
        }
    }
}

pub(crate) open spec fn free_incident(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    right: int,
    left: u16,
) -> bool {
    0 <= right < offsets.len() - 1 && left < lefts.len() && lefts[left as int] == u16::MAX
        && offsets[right] <= offsets[right + 1] <= edges.len() && edges.subrange(
        offsets[right] as int,
        offsets[right + 1] as int,
    ).contains(left)
}

#[verifier::opaque]
pub(crate) open spec fn roots_sound(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    distance: Seq<u16>,
    roots: Seq<u16>,
    cut: u16,
) -> bool {
    forall|i: int|
        #![trigger roots[i]]
        0 <= i < roots.len() ==> (roots[i] < lefts.len() && lefts[roots[i] as int] == u16::MAX
            && cut != u16::MAX && (exists|right: int|
            0 <= right < distance.len() && (#[trigger] distance[right]) == cut && free_incident(
                offsets,
                edges,
                lefts,
                right,
                roots[i],
            )))
}

pub(crate) proof fn roots_start(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    distance: Seq<u16>,
    roots: Seq<u16>,
)
    requires
        roots.len() == 0,
    ensures
        roots_sound(offsets, edges, lefts, distance, roots, u16::MAX),
{
    reveal(roots_sound);
}

pub(crate) proof fn root_witness(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    distance: Seq<u16>,
    roots: Seq<u16>,
    cut: u16,
    i: int,
)
    requires
        roots_sound(offsets, edges, lefts, distance, roots, cut),
        0 <= i < roots.len(),
    ensures
        roots[i] < lefts.len(),
        lefts[roots[i] as int] == u16::MAX,
        cut != u16::MAX,
        exists|right: int|
            0 <= right < distance.len() && (#[trigger] distance[right]) == cut && free_incident(
                offsets,
                edges,
                lefts,
                right,
                roots[i],
            ),
{
    reveal(roots_sound);
    assert(roots[i] < lefts.len());
    assert(lefts[roots[i] as int] == u16::MAX);
    assert(cut != u16::MAX);
}

pub(crate) proof fn roots_pushed(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    distance: Seq<u16>,
    roots: Seq<u16>,
    cut: u16,
    parent: int,
    edge: int,
)
    requires
        proof::rows_valid(offsets, edges.len()),
        offsets.len() == distance.len() + 1,
        roots_sound(offsets, edges, lefts, distance, roots, cut),
        cut == u16::MAX ==> roots.len() == 0,
        0 <= parent < distance.len(),
        distance[parent] != u16::MAX,
        cut == u16::MAX || cut == distance[parent],
        offsets[parent] <= edge < offsets[parent + 1],
        edges[edge] < lefts.len(),
        lefts[edges[edge] as int] == u16::MAX,
    ensures
        roots_sound(offsets, edges, lefts, distance, roots.push(edges[edge]), distance[parent]),
{
    reveal(roots_sound);
    proof::row_bounds(offsets, edges.len(), parent);
    proof::subrange_member(edges, offsets[parent] as int, offsets[parent + 1] as int, edge);
    assert(free_incident(offsets, edges, lefts, parent, edges[edge]));
    assert forall|i: int|
        #![trigger roots.push(edges[edge])[i]]
        0 <= i < roots.push(edges[edge]).len() implies distance[parent] != u16::MAX && exists|
        right: int,
    |
        0 <= right < distance.len() && (#[trigger] distance[right]) == distance[parent]
            && free_incident(offsets, edges, lefts, right, roots.push(edges[edge])[i]) by {
        if i < roots.len() {
            assert(cut != u16::MAX);
        }
    }
}

pub(crate) proof fn roots_distance_changed(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    distance: Seq<u16>,
    roots: Seq<u16>,
    cut: u16,
    target: u16,
    depth: u16,
)
    requires
        roots_sound(offsets, edges, lefts, distance, roots, cut),
        target < distance.len(),
        distance[target as int] == u16::MAX,
    ensures
        roots_sound(offsets, edges, lefts, distance.update(target as int, depth), roots, cut),
{
    reveal(roots_sound);
    assert forall|i: int| #![trigger roots[i]] 0 <= i < roots.len() implies roots[i] < lefts.len()
        && lefts[roots[i] as int] == u16::MAX && cut != u16::MAX && exists|right: int|
        0 <= right < distance.len() && (#[trigger] distance.update(target as int, depth)[right])
            == cut && free_incident(offsets, edges, lefts, right, roots[i]) by {
        root_witness(offsets, edges, lefts, distance, roots, cut, i);
        assert(cut != u16::MAX);
        let right = choose|right: int|
            0 <= right < distance.len() && (#[trigger] distance[right]) == cut && free_incident(
                offsets,
                edges,
                lefts,
                right,
                roots[i],
            );
        assert(right != target);
        assert(distance.update(target as int, depth)[right] == cut);
        assert(exists|r: int|
            0 <= r < distance.len() && (#[trigger] distance.update(target as int, depth)[r]) == cut
                && free_incident(offsets, edges, lefts, r, roots[i]));
    }
}

pub(crate) open spec fn closed_slot(
    edges: Seq<u16>,
    lefts: Seq<u16>,
    distance: Seq<u16>,
    roots: Seq<u16>,
    cut: u16,
    right: int,
    edge: int,
) -> bool {
    0 <= right < distance.len() && distance[right] != u16::MAX && 0 <= edge < edges.len()
        && edges[edge] < lefts.len() && if lefts[edges[edge] as int] == u16::MAX {
        distance[right] >= cut && (distance[right] == cut ==> roots.contains(edges[edge]))
    } else {
        lefts[edges[edge] as int] < distance.len() && (distance[right] < cut
            ==> distance[lefts[edges[edge] as int] as int] <= distance[right] as int + 1)
    }
}

pub(crate) open spec fn scanned_rows(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    distance: Seq<u16>,
    queue: Seq<u16>,
    roots: Seq<u16>,
    cut: u16,
    head: int,
) -> bool {
    0 <= head <= queue.len() && forall|i: int|
        0 <= i < head ==> (#[trigger] queue[i]) < offsets.len() - 1 && forall|edge: int|
            offsets[queue[i] as int] <= edge < offsets[queue[i] as int + 1]
                ==> #[trigger] closed_slot(
                edges,
                lefts,
                distance,
                roots,
                cut,
                queue[i] as int,
                edge,
            )
}

pub(crate) proof fn free_slot(
    edges: Seq<u16>,
    lefts: Seq<u16>,
    distance: Seq<u16>,
    roots: Seq<u16>,
    right: int,
    edge: int,
)
    requires
        0 <= right < distance.len(),
        distance[right] != u16::MAX,
        0 <= edge < edges.len(),
        edges[edge] < lefts.len(),
        lefts[edges[edge] as int] == u16::MAX,
    ensures
        closed_slot(edges, lefts, distance, roots.push(edges[edge]), distance[right], right, edge),
{
    assert(roots.push(edges[edge]).contains(edges[edge]));
}

pub(crate) open spec fn scanned_prefix(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    distance: Seq<u16>,
    queue: Seq<u16>,
    roots: Seq<u16>,
    cut: u16,
    head: int,
    edge: int,
) -> bool {
    0 < head <= queue.len() && queue[head - 1] < offsets.len() - 1 && scanned_rows(
        offsets,
        edges,
        lefts,
        distance,
        queue,
        roots,
        cut,
        head - 1,
    ) && offsets[queue[head - 1] as int] <= edge <= offsets[queue[head - 1] as int + 1] && forall|
        slot: int,
    |
        offsets[queue[head - 1] as int] <= slot < edge ==> #[trigger] closed_slot(
            edges,
            lefts,
            distance,
            roots,
            cut,
            queue[head - 1] as int,
            slot,
        )
}

pub(crate) open spec fn search_monotone(
    distance: Seq<u16>,
    updated: Seq<u16>,
    queue: Seq<u16>,
    new_queue: Seq<u16>,
    roots: Seq<u16>,
    new_roots: Seq<u16>,
    cut: u16,
    new_cut: u16,
    head: int,
) -> bool {
    0 <= head <= queue.len() && head <= new_queue.len() && new_queue.take(head) == queue.take(head)
        && updated.len() == distance.len() && new_cut <= cut && (forall|r: int|
        0 <= r < distance.len() ==> #[trigger] updated[r] <= distance[r]) && (forall|i: int|
        0 <= i < head ==> #[trigger] updated[queue[i] as int] == distance[queue[i] as int]) && (
    forall|left: u16| roots.contains(left) ==> #[trigger] new_roots.contains(left))
}

pub(crate) proof fn monotone_root(
    distance: Seq<u16>,
    queue: Seq<u16>,
    roots: Seq<u16>,
    cut: u16,
    depth: u16,
    head: int,
    left: u16,
)
    requires
        0 <= head <= queue.len(),
        depth <= cut,
    ensures
        search_monotone(
            distance,
            distance,
            queue,
            queue,
            roots,
            roots.push(left),
            cut,
            depth,
            head,
        ),
{
}

pub(crate) proof fn monotone_discovery(
    distance: Seq<u16>,
    queue: Seq<u16>,
    roots: Seq<u16>,
    cut: u16,
    head: int,
    target: u16,
    depth: u16,
)
    requires
        queued(distance, queue),
        0 <= head <= queue.len(),
        target < distance.len(),
        distance[target as int] == u16::MAX,
    ensures
        search_monotone(
            distance,
            distance.update(target as int, depth),
            queue,
            queue.push(target),
            roots,
            roots,
            cut,
            cut,
            head,
        ),
{
    assert(!queue.contains(target));
    assert(queue.push(target).take(head) =~= queue.take(head));
    assert forall|i: int| 0 <= i < head implies #[trigger] distance.update(
        target as int,
        depth,
    )[queue[i] as int] == distance[queue[i] as int] by {
        assert(queue[i] != target);
    }
}

pub(crate) proof fn slot_monotone(
    edges: Seq<u16>,
    lefts: Seq<u16>,
    distance: Seq<u16>,
    updated: Seq<u16>,
    roots: Seq<u16>,
    new_roots: Seq<u16>,
    cut: u16,
    new_cut: u16,
    right: int,
    edge: int,
)
    requires
        closed_slot(edges, lefts, distance, roots, cut, right, edge),
        updated.len() == distance.len(),
        updated[right] == distance[right],
        new_cut <= cut,
        forall|r: int| 0 <= r < distance.len() ==> #[trigger] updated[r] <= distance[r],
        forall|left: u16| roots.contains(left) ==> #[trigger] new_roots.contains(left),
    ensures
        closed_slot(edges, lefts, updated, new_roots, new_cut, right, edge),
{
}

pub(crate) proof fn scanned_step(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    distance: Seq<u16>,
    updated: Seq<u16>,
    queue: Seq<u16>,
    new_queue: Seq<u16>,
    roots: Seq<u16>,
    new_roots: Seq<u16>,
    cut: u16,
    new_cut: u16,
    head: int,
    edge: int,
)
    requires
        scanned_prefix(offsets, edges, lefts, distance, queue, roots, cut, head, edge),
        edge < offsets[queue[head - 1] as int + 1],
        search_monotone(distance, updated, queue, new_queue, roots, new_roots, cut, new_cut, head),
        closed_slot(edges, lefts, updated, new_roots, new_cut, queue[head - 1] as int, edge),
    ensures
        scanned_prefix(
            offsets,
            edges,
            lefts,
            updated,
            new_queue,
            new_roots,
            new_cut,
            head,
            edge + 1,
        ),
{
    assert forall|i: int| 0 <= i < head implies #[trigger] new_queue[i] == queue[i] by {
        assert(new_queue.take(head)[i] == queue.take(head)[i]);
    }
    assert forall|i: int| 0 <= i < head - 1 implies (#[trigger] new_queue[i]) < offsets.len() - 1
        && forall|slot: int|
        offsets[new_queue[i] as int] <= slot < offsets[new_queue[i] as int + 1]
            ==> #[trigger] closed_slot(
            edges,
            lefts,
            updated,
            new_roots,
            new_cut,
            new_queue[i] as int,
            slot,
        ) by {
        assert forall|slot: int|
            offsets[new_queue[i] as int] <= slot < offsets[new_queue[i] as int
                + 1] implies #[trigger] closed_slot(
            edges,
            lefts,
            updated,
            new_roots,
            new_cut,
            new_queue[i] as int,
            slot,
        ) by {
            slot_monotone(
                edges,
                lefts,
                distance,
                updated,
                roots,
                new_roots,
                cut,
                new_cut,
                queue[i] as int,
                slot,
            );
        }
    }
    assert forall|slot: int|
        offsets[new_queue[head - 1] as int] <= slot < edge + 1 implies #[trigger] closed_slot(
        edges,
        lefts,
        updated,
        new_roots,
        new_cut,
        new_queue[head - 1] as int,
        slot,
    ) by {
        if slot < edge {
            slot_monotone(
                edges,
                lefts,
                distance,
                updated,
                roots,
                new_roots,
                cut,
                new_cut,
                queue[head - 1] as int,
                slot,
            );
        }
    }
}

pub(crate) proof fn scanned_finished(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    distance: Seq<u16>,
    queue: Seq<u16>,
    roots: Seq<u16>,
    cut: u16,
    head: int,
)
    requires
        scanned_prefix(
            offsets,
            edges,
            lefts,
            distance,
            queue,
            roots,
            cut,
            head,
            offsets[queue[head - 1] as int + 1] as int,
        ),
    ensures
        scanned_rows(offsets, edges, lefts, distance, queue, roots, cut, head),
{
    assert forall|i: int| 0 <= i < head implies (#[trigger] queue[i]) < offsets.len() - 1 && forall|
        edge: int,
    |
        offsets[queue[i] as int] <= edge < offsets[queue[i] as int + 1] ==> #[trigger] closed_slot(
            edges,
            lefts,
            distance,
            roots,
            cut,
            queue[i] as int,
            edge,
        ) by {}
}

pub(in crate::optimal) proof fn scanned_skipped(
    transpose: &SparseAdjacencyRef,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    queue: Seq<u16>,
    roots: Seq<u16>,
    cut: u16,
    head: int,
)
    requires
        reverse_domain(transpose, lefts, rights),
        queued(distance, queue),
        distance.len() == rights.len(),
        0 < head <= queue.len(),
        distance[queue[head - 1] as int] > cut,
        scanned_rows(
            transpose.offsets@,
            transpose.edges@,
            lefts,
            distance,
            queue,
            roots,
            cut,
            head - 1,
        ),
    ensures
        scanned_rows(
            transpose.offsets@,
            transpose.edges@,
            lefts,
            distance,
            queue,
            roots,
            cut,
            head,
        ),
{
    let right = queue[head - 1] as int;
    proof::row_bounds(transpose.offsets@, transpose.edges@.len(), right);
    assert forall|i: int| 0 <= i < head implies (#[trigger] queue[i]) < transpose.offsets@.len() - 1
        && forall|edge: int|
        transpose.offsets@[queue[i] as int] <= edge < transpose.offsets@[queue[i] as int + 1]
            ==> #[trigger] closed_slot(
            transpose.edges@,
            lefts,
            distance,
            roots,
            cut,
            queue[i] as int,
            edge,
        ) by {
        if i == head - 1 {
            assert forall|edge: int|
                transpose.offsets@[right] <= edge < transpose.offsets@[right
                    + 1] implies #[trigger] closed_slot(
                transpose.edges@,
                lefts,
                distance,
                roots,
                cut,
                right,
                edge,
            ) by {}
        }
    }
}

pub(crate) open spec fn global_closed(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    distance: Seq<u16>,
    roots: Seq<u16>,
    cut: u16,
) -> bool {
    offsets.len() == distance.len() + 1 && forall|right: int|
        0 <= right < distance.len() && (#[trigger] distance[right]) != u16::MAX ==> forall|
            edge: int,
        |
            offsets[right] <= edge < offsets[right + 1] ==> #[trigger] closed_slot(
                edges,
                lefts,
                distance,
                roots,
                cut,
                right,
                edge,
            )
}

pub(crate) proof fn final_scanned(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    distance: Seq<u16>,
    queue: Seq<u16>,
    roots: Seq<u16>,
    cut: u16,
)
    requires
        queued(distance, queue),
        offsets.len() == distance.len() + 1,
        scanned_rows(offsets, edges, lefts, distance, queue, roots, cut, queue.len() as int),
    ensures
        global_closed(offsets, edges, lefts, distance, roots, cut),
        forall|right: int|
            0 <= right < distance.len() && (#[trigger] distance[right]) != u16::MAX
                ==> distance[right] < distance.len(),
{
    assert forall|right: int|
        0 <= right < distance.len() && (#[trigger] distance[right])
            != u16::MAX implies distance[right] < distance.len() && (forall|edge: int|
        offsets[right] <= edge < offsets[right + 1] ==> #[trigger] closed_slot(
            edges,
            lefts,
            distance,
            roots,
            cut,
            right,
            edge,
        )) by {
        assert(queue.contains(right as u16));
        let i = choose|i: int| 0 <= i < queue.len() && queue[i] == right;
        assert(distance[queue[i] as int] <= i);
    }
}

pub(crate) proof fn final_cut_bound(distance: Seq<u16>, queue: Seq<u16>, cut: u16)
    requires
        queued(distance, queue),
        cut != u16::MAX ==> queue_ceiling(distance, queue, cut as int + 1),
    ensures
        forall|right: int|
            0 <= right < distance.len() && (#[trigger] distance[right]) != u16::MAX && cut
                != u16::MAX ==> distance[right] <= cut as int + 1,
{
    assert forall|right: int|
        0 <= right < distance.len() && (#[trigger] distance[right]) != u16::MAX && cut
            != u16::MAX implies distance[right] <= cut as int + 1 by {
        queued_ceiling(distance, queue, cut as int + 1, right);
    }
}

pub(crate) proof fn distance_has_walk(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    right: int,
)
    requires
        distance_witness(offsets, edges, lefts, rights, distance),
        0 <= right < distance.len(),
        distance[right] != u16::MAX,
    ensures
        reach_at(offsets, edges, lefts, rights, right, distance[right] as int),
{
    reveal(distance_witness);
    assert(distance[right] != u16::MAX);
}

pub(crate) proof fn relaxed_arc(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    distance: Seq<u16>,
    roots: Seq<u16>,
    cut: u16,
    from: int,
    target: int,
)
    requires
        global_closed(offsets, edges, lefts, distance, roots, cut),
        0 <= from < distance.len(),
        distance[from] != u16::MAX,
        distance[from] < cut,
        reverse_arc(offsets, edges, lefts, from, target),
    ensures
        0 <= target < distance.len(),
        distance[target] <= distance[from] as int + 1,
{
    let edge = choose|edge: int|
        offsets[from] <= edge < offsets[from + 1] && (#[trigger] edges[edge]) < lefts.len()
            && lefts[edges[edge] as int] == target;
    assert(closed_slot(edges, lefts, distance, roots, cut, from, edge));
}

pub(crate) proof fn incident_edge(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    right: int,
    left: u16,
)
    requires
        free_incident(offsets, edges, lefts, right, left),
    ensures
        exists|edge: int|
            offsets[right] <= edge < offsets[right + 1] && (#[trigger] edges[edge]) == left,
{
    let row = edges.subrange(offsets[right] as int, offsets[right + 1] as int);
    let index = choose|i: int| 0 <= i < row.len() && row[i] == left;
    assert(edges[index + offsets[right]] == left);
}

pub(crate) proof fn terminal_impossible(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    distance: Seq<u16>,
    roots: Seq<u16>,
    cut: u16,
    right: int,
    left: u16,
)
    requires
        global_closed(offsets, edges, lefts, distance, roots, cut),
        0 <= right < distance.len(),
        distance[right] != u16::MAX,
        distance[right] < cut,
        free_incident(offsets, edges, lefts, right, left),
    ensures
        false,
{
    incident_edge(offsets, edges, lefts, right, left);
    let edge = choose|edge: int|
        offsets[right] <= edge < offsets[right + 1] && (#[trigger] edges[edge]) == left;
    assert(closed_slot(edges, lefts, distance, roots, cut, right, edge));
}

pub(crate) proof fn walk_prefix_bound(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    roots: Seq<u16>,
    cut: u16,
    path: Seq<int>,
    end: int,
)
    requires
        global_closed(offsets, edges, lefts, distance, roots, cut),
        distance.len() == rights.len(),
        reverse_walk(offsets, edges, lefts, rights, path, path.last(), path.len() as int - 1),
        0 <= end < path.len(),
        end <= cut,
        end < u16::MAX,
        forall|r: int| 0 <= r < rights.len() && rights[r] == u16::MAX ==> distance[r] == 0,
    ensures
        distance[path[end]] <= end,
        distance[path[end]] != u16::MAX,
    decreases end,
{
    if end > 0 {
        walk_prefix_bound(offsets, edges, lefts, rights, distance, roots, cut, path, end - 1);
        assert(reverse_arc(offsets, edges, lefts, path[end - 1], path[end]));
        relaxed_arc(offsets, edges, lefts, distance, roots, cut, path[end - 1], path[end]);
    }
}

pub(crate) proof fn reachable_bound(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    roots: Seq<u16>,
    cut: u16,
    right: int,
    depth: int,
)
    requires
        global_closed(offsets, edges, lefts, distance, roots, cut),
        distance.len() == rights.len(),
        reach_at(offsets, edges, lefts, rights, right, depth),
        0 <= depth <= cut,
        depth < u16::MAX,
        forall|r: int| 0 <= r < rights.len() && rights[r] == u16::MAX ==> distance[r] == 0,
    ensures
        0 <= right < distance.len(),
        distance[right] <= depth,
        distance[right] != u16::MAX,
{
    let path = choose|path: Seq<int>|
        reverse_walk(offsets, edges, lefts, rights, path, right, depth);
    walk_prefix_bound(offsets, edges, lefts, rights, distance, roots, cut, path, depth);
}

pub(crate) proof fn assigned_minimal(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    roots: Seq<u16>,
    cut: u16,
    right: int,
)
    requires
        distance_witness(offsets, edges, lefts, rights, distance),
        global_closed(offsets, edges, lefts, distance, roots, cut),
        distance.len() == rights.len(),
        0 <= right < distance.len(),
        distance[right] != u16::MAX,
        cut == u16::MAX || distance[right] <= cut as int + 1,
        forall|r: int| 0 <= r < rights.len() && rights[r] == u16::MAX ==> distance[r] == 0,
    ensures
        reach_at(offsets, edges, lefts, rights, right, distance[right] as int),
        forall|depth: int|
            0 <= depth < distance[right] ==> !reach_at(offsets, edges, lefts, rights, right, depth),
{
    distance_has_walk(offsets, edges, lefts, rights, distance, right);
    assert forall|depth: int| 0 <= depth < distance[right] implies !reach_at(
        offsets,
        edges,
        lefts,
        rights,
        right,
        depth,
    ) by {
        if reach_at(offsets, edges, lefts, rights, right, depth) {
            reachable_bound(offsets, edges, lefts, rights, distance, roots, cut, right, depth);
        }
    }
}

pub(crate) proof fn root_complete(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    distance: Seq<u16>,
    roots: Seq<u16>,
    cut: u16,
    right: int,
    left: u16,
)
    requires
        global_closed(offsets, edges, lefts, distance, roots, cut),
        cut != u16::MAX,
        0 <= right < distance.len(),
        distance[right] == cut,
        free_incident(offsets, edges, lefts, right, left),
    ensures
        roots.contains(left),
{
    incident_edge(offsets, edges, lefts, right, left);
    let edge = choose|edge: int|
        offsets[right] <= edge < offsets[right + 1] && (#[trigger] edges[edge]) == left;
    assert(closed_slot(edges, lefts, distance, roots, cut, right, edge));
}

pub(crate) proof fn shortest_root_complete(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    roots: Seq<u16>,
    depth: u16,
    right: int,
    left: u16,
)
    requires
        global_closed(offsets, edges, lefts, distance, roots, depth),
        depth != u16::MAX,
        distance.len() == rights.len(),
        reach_at(offsets, edges, lefts, rights, right, depth as int),
        free_incident(offsets, edges, lefts, right, left),
        forall|r: int| 0 <= r < rights.len() && rights[r] == u16::MAX ==> distance[r] == 0,
    ensures
        roots.contains(left),
{
    reachable_bound(offsets, edges, lefts, rights, distance, roots, depth, right, depth as int);
    if distance[right] < depth {
        terminal_impossible(offsets, edges, lefts, distance, roots, depth, right, left);
    }
    root_complete(offsets, edges, lefts, distance, roots, depth, right, left);
}

pub(crate) proof fn shortest_no_smaller(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    roots: Seq<u16>,
    cut: u16,
    right: int,
    depth: int,
    left: u16,
)
    requires
        global_closed(offsets, edges, lefts, distance, roots, cut),
        distance.len() == rights.len(),
        0 <= depth < cut,
        reach_at(offsets, edges, lefts, rights, right, depth),
        free_incident(offsets, edges, lefts, right, left),
        forall|r: int| 0 <= r < rights.len() && rights[r] == u16::MAX ==> distance[r] == 0,
    ensures
        false,
{
    reachable_bound(offsets, edges, lefts, rights, distance, roots, cut, right, depth);
    terminal_impossible(offsets, edges, lefts, distance, roots, cut, right, left);
}

pub(crate) proof fn walk_closed(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    roots: Seq<u16>,
    path: Seq<int>,
    end: int,
)
    requires
        global_closed(offsets, edges, lefts, distance, roots, u16::MAX),
        distance.len() == rights.len(),
        distance.len() <= 1953,
        reverse_walk(offsets, edges, lefts, rights, path, path.last(), path.len() as int - 1),
        0 <= end < path.len(),
        forall|r: int|
            0 <= r < distance.len() && (#[trigger] distance[r]) != u16::MAX ==> distance[r]
                < distance.len(),
        forall|r: int| 0 <= r < rights.len() && rights[r] == u16::MAX ==> distance[r] == 0,
    ensures
        distance[path[end]] != u16::MAX,
    decreases end,
{
    if end > 0 {
        walk_closed(offsets, edges, lefts, rights, distance, roots, path, end - 1);
        assert(reverse_arc(offsets, edges, lefts, path[end - 1], path[end]));
        relaxed_arc(offsets, edges, lefts, distance, roots, u16::MAX, path[end - 1], path[end]);
    }
}

pub(crate) proof fn failed_reachability(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    roots: Seq<u16>,
    right: int,
)
    requires
        global_closed(offsets, edges, lefts, distance, roots, u16::MAX),
        distance_witness(offsets, edges, lefts, rights, distance),
        distance.len() == rights.len(),
        distance.len() <= 1953,
        0 <= right < distance.len(),
        forall|r: int|
            0 <= r < distance.len() && (#[trigger] distance[r]) != u16::MAX ==> distance[r]
                < distance.len(),
        forall|r: int| 0 <= r < rights.len() && rights[r] == u16::MAX ==> distance[r] == 0,
    ensures
        distance[right] != u16::MAX <==> exists|depth: int|
            0 <= depth && #[trigger] reach_at(offsets, edges, lefts, rights, right, depth),
{
    if distance[right] != u16::MAX {
        distance_has_walk(offsets, edges, lefts, rights, distance, right);
    }
    if exists|depth: int|
        0 <= depth && #[trigger] reach_at(offsets, edges, lefts, rights, right, depth) {
        let depth = choose|depth: int|
            0 <= depth && #[trigger] reach_at(offsets, edges, lefts, rights, right, depth);
        let path = choose|path: Seq<int>|
            reverse_walk(offsets, edges, lefts, rights, path, right, depth);
        walk_closed(offsets, edges, lefts, rights, distance, roots, path, depth);
    }
}

pub(crate) proof fn shortest_has_terminal(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    roots: Seq<u16>,
    depth: u16,
)
    requires
        distance_witness(offsets, edges, lefts, rights, distance),
        roots_sound(offsets, edges, lefts, distance, roots, depth),
        roots.len() > 0,
    ensures
        exists|right: int, left: u16| #[trigger]
            free_incident(offsets, edges, lefts, right, left) && reach_at(
                offsets,
                edges,
                lefts,
                rights,
                right,
                depth as int,
            ),
{
    root_witness(offsets, edges, lefts, distance, roots, depth, 0);
    let right = choose|right: int|
        0 <= right < distance.len() && (#[trigger] distance[right]) == depth && free_incident(
            offsets,
            edges,
            lefts,
            right,
            roots[0],
        );
    distance_has_walk(offsets, edges, lefts, rights, distance, right);
}

fn bfs_one_edge_keeps_seed_and_finds_root() {
    let offsets = [0u16, 1];
    let edges = [0u16];
    let transpose = SparseAdjacencyRef { offsets: &offsets, edges: &edges };
    let lefts = [u16::MAX];
    let rights = [u16::MAX];
    let mut distance = [17u16];
    let mut seen = [true];
    let mut queue = FixedVec::<u16, 1953>::new(0);
    let mut roots = FixedVec::<u16, 3969>::new(0);
    let result = reverse_levels(
        &transpose,
        &lefts,
        &rights,
        &mut distance,
        &mut seen,
        &mut queue,
        &mut roots,
    );
    assert(distance[0] == 0);
    match result {
        None => {
            assert(closed_slot(edges@, lefts@, distance@, roots@, u16::MAX, 0, 0));
        },
        Some(_) => {},
    }
    assert(result == Some(0));
    assert(roots@.len() == 1);
    assert(roots@[0] == 0);
    assert(seen[0] == false);
    #[cfg(reject_bfs_seed)]
    assert(distance[0] != 0);
    #[cfg(reject_bfs_depth)]
    assert(result == Some(1));
    #[cfg(reject_bfs_missing_root)]
    assert(roots@.len() == 0);
}

} // verus!
}

#[cfg(verus_only)]
pub(super) mod path_proof {
    //! 分层 DFS 的栈所有权、逐边耗尽与路径见证。
    use super::*;

    verus! {

broadcast use vstd::seq_lib::group_seq_properties;

#[verifier::opaque]
pub(in crate::optimal) open spec fn domain(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
) -> bool {
    proof::matching_valid(offsets, edges, lefts, rights) && distance.len() == rights.len() && depth
        < rights.len() && (forall|e: int|
        0 <= e < edges.len() ==> #[trigger] edges[e] < rights.len()) && (forall|r: int|
        0 <= r < distance.len() ==> #[trigger] distance[r] == u16::MAX || distance[r]
            < rights.len()) && forall|r: int|
        0 <= r < rights.len() && rights[r] == u16::MAX ==> #[trigger] distance[r] == 0
}

pub(in crate::optimal) open spec fn rank(
    lefts: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    left: int,
) -> int {
    if lefts[left] == u16::MAX {
        depth as int + 1
    } else {
        distance[lefts[left] as int] as int
    }
}

pub(in crate::optimal) open spec fn allowed(
    lefts: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    left: int,
    right: int,
) -> bool {
    distance[right] as int + 1 == rank(lefts, distance, depth, left)
}

pub(in crate::optimal) open spec fn increased(before: Seq<bool>, after: Seq<bool>) -> bool {
    before.len() == after.len() && forall|l: int|
        0 <= l < before.len() && before[l] ==> #[trigger] after[l]
}

pub(in crate::optimal) open spec fn nodes(stack: Seq<DfsFrame>) -> Seq<u16> {
    Seq::new(stack.len(), |i: int| stack[i].left)
}

pub(in crate::optimal) open spec fn contains(stack: Seq<DfsFrame>, left: int) -> bool {
    nodes(stack).contains(left as u16)
}

#[verifier::opaque]
pub(in crate::optimal) open spec fn closed(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    seen: Seq<bool>,
    left: int,
    end: int,
) -> bool {
    forall|e: int|
        offsets[left] <= e < end && allowed(
            lefts,
            distance,
            depth,
            left,
            #[trigger] edges[e] as int,
        ) ==> rights[edges[e] as int] != u16::MAX && seen[rights[edges[e] as int] as int]
}

pub(in crate::optimal) open spec fn exhausted(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    before: Seq<bool>,
    seen: Seq<bool>,
    stack: Seq<DfsFrame>,
) -> bool {
    forall|l: int|
        0 <= l < seen.len() && seen[l] && !before[l] && !contains(stack, l) ==> closed(
            offsets,
            edges,
            lefts,
            rights,
            distance,
            depth,
            seen,
            l,
            offsets[l + 1] as int,
        )
}

#[verifier::opaque]
pub(in crate::optimal) open spec fn state(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    before: Seq<bool>,
    seen: Seq<bool>,
    stack: Seq<DfsFrame>,
    start: int,
) -> bool {
    domain(offsets, edges, lefts, rights, distance, depth) && before.len() == lefts.len()
        && increased(before, seen) && 0 <= start < lefts.len() && lefts[start] == u16::MAX
        && !before[start] && seen[start] && stack.len() <= lefts.len() && (stack.len() > 0
        ==> stack[0].left == start) && nodes(stack).no_duplicates() && (forall|i: int|
        0 <= i < stack.len() ==> (#[trigger] stack[i]).left < lefts.len()
            && seen[stack[i].left as int] && !before[stack[i].left as int]
            && offsets[stack[i].left as int] <= stack[i].next_edge <= offsets[stack[i].left as int
            + 1] && (rank(lefts, distance, depth, stack[i].left as int) == depth as int + 1 - i)
            && closed(
            offsets,
            edges,
            lefts,
            rights,
            distance,
            depth,
            seen,
            stack[i].left as int,
            stack[i].next_edge as int,
        )) && (forall|i: int|
        0 <= i < stack.len() - 1 ==> offsets[(#[trigger] stack[i]).left as int] < stack[i].next_edge
            && rights[edges[stack[i].next_edge as int - 1] as int] == stack[i + 1].left)
        && exhausted(offsets, edges, lefts, rights, distance, depth, before, seen, stack)
}

pub(in crate::optimal) open spec fn unseen(seen: Seq<bool>, end: int) -> nat
    recommends
        0 <= end <= seen.len(),
    decreases end,
{
    if end <= 0 {
        0
    } else {
        unseen(seen, end - 1) + if seen[end - 1] {
            0nat
        } else {
            1nat
        }
    }
}

pub(in crate::optimal) open spec fn work(seen: Seq<bool>, stack: Seq<DfsFrame>) -> int {
    2 * unseen(seen, seen.len() as int) as int + stack.len() as int
}

pub(in crate::optimal) proof fn bounds(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
)
    requires
        domain(offsets, edges, lefts, rights, distance, depth),
    ensures
        lefts.len() <= 1953,
        rights.len() <= 1953,
        offsets.len() == lefts.len() + 1,
        distance.len() == rights.len(),
{
    reveal(domain);
}

pub(in crate::optimal) proof fn after_commit(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    after_lefts: Seq<u16>,
    after_rights: Seq<u16>,
)
    requires
        domain(offsets, edges, lefts, rights, distance, depth),
        proof::matching_valid(offsets, edges, after_lefts, after_rights),
        proof::matched_preserved(rights, after_rights),
    ensures
        domain(offsets, edges, after_lefts, after_rights, distance, depth),
{
    reveal(domain);
}

pub(in crate::optimal) proof fn unmodified(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
)
    requires
        domain(offsets, edges, lefts, rights, distance, depth),
    ensures
        proof::matching_valid(offsets, edges, lefts, rights),
{
    reveal(domain);
}

pub(in crate::optimal) proof fn last_assigned(
    initial_left: Seq<u16>,
    initial_right: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    edges: Seq<u16>,
    stack: Seq<DfsFrame>,
    terminal: u16,
)
    requires
        stack.len() > 0,
        proof::path_state(initial_left, initial_right, lefts, rights, edges, stack, terminal, 0),
    ensures
        lefts[stack.last().left as int] == terminal,
{
    assert(lefts[stack[stack.len() as int - 1].left as int] == proof::path_right(
        edges,
        stack,
        terminal,
        stack.len() as int - 1,
    ));
}

pub(in crate::optimal) proof fn observed(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    before: Seq<bool>,
    seen: Seq<bool>,
    stack: Seq<DfsFrame>,
    start: int,
)
    requires
        state(offsets, edges, lefts, rights, distance, depth, before, seen, stack, start),
    ensures
        increased(before, seen),
        seen[start],
        seen.len() == lefts.len(),
{
    reveal(state);
}

proof fn newly_seen(seen: Seq<bool>, left: int, end: int)
    requires
        0 <= left < seen.len(),
        !seen[left],
        0 <= end <= seen.len(),
    ensures
        unseen(seen, end) == unseen(seen.update(left, true), end) + if left < end {
            1nat
        } else {
            0nat
        },
    decreases end,
{
    if end > 0 {
        newly_seen(seen, left, end - 1);
    }
}

pub(in crate::optimal) proof fn start(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    before: Seq<bool>,
    left: int,
)
    requires
        domain(offsets, edges, lefts, rights, distance, depth),
        before.len() == lefts.len(),
        0 <= left < lefts.len(),
        lefts[left] == u16::MAX,
        !before[left],
    ensures
        state(
            offsets,
            edges,
            lefts,
            rights,
            distance,
            depth,
            before,
            before.update(left, true),
            seq![DfsFrame { left: left as u16, next_edge: offsets[left] }],
            left,
        ),
{
    reveal(state);
    reveal(domain);
    reveal(closed);
    let stack = seq![DfsFrame { left: left as u16, next_edge: offsets[left] }];
    assert(nodes(stack) =~= seq![left as u16]);
}

pub(in crate::optimal) proof fn at(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    before: Seq<bool>,
    seen: Seq<bool>,
    stack: Seq<DfsFrame>,
    start: int,
)
    requires
        state(offsets, edges, lefts, rights, distance, depth, before, seen, stack, start),
        stack.len() > 0,
    ensures
        stack.last().left < lefts.len(),
        edges.len() <= 3969,
        domain(offsets, edges, lefts, rights, distance, depth),
        seen.len() == lefts.len(),
        stack.len() <= lefts.len(),
        lefts.len() <= 1953,
        rights.len() <= 1953,
        offsets.len() == lefts.len() + 1,
        offsets[stack.last().left as int] <= stack.last().next_edge
            <= offsets[stack.last().left as int + 1] <= edges.len(),
        rank(lefts, distance, depth, stack.last().left as int) == depth as int + 2 - stack.len(),
        closed(
            offsets,
            edges,
            lefts,
            rights,
            distance,
            depth,
            seen,
            stack.last().left as int,
            stack.last().next_edge as int,
        ),
{
    reveal(state);
    reveal(domain);
    proof::row_bounds(offsets, edges.len(), stack.last().left as int);
}

proof fn closed_empty(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    seen: Seq<bool>,
    left: int,
)
    ensures
        closed(offsets, edges, lefts, rights, distance, depth, seen, left, offsets[left] as int),
{
    reveal(closed);
}

pub(in crate::optimal) proof fn slot(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    left: int,
    edge: int,
)
    requires
        domain(offsets, edges, lefts, rights, distance, depth),
        0 <= left < lefts.len(),
        offsets[left] <= edge < offsets[left + 1],
    ensures
        0 <= edge < edges.len(),
        edges[edge] < rights.len(),
        distance.len() == rights.len(),
        rights[edges[edge] as int] == u16::MAX || rights[edges[edge] as int] < lefts.len(),
{
    reveal(domain);
    proof::row_bounds(offsets, edges.len(), left);
}

pub(in crate::optimal) proof fn neighbor(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    left: int,
    right: int,
)
    requires
        domain(offsets, edges, lefts, rights, distance, depth),
        proof::edge_in(offsets, edges, left, right),
    ensures
        0 <= left < lefts.len(),
        0 <= right < rights.len(),
{
    reveal(domain);
    let row = edges.subrange(offsets[left] as int, offsets[left + 1] as int);
    proof::row_bounds(offsets, edges.len(), left);
    let i = choose|i: int| 0 <= i < row.len() && row[i] == right as u16;
    assert(edges[i + offsets[left]] == right);
}

pub(in crate::optimal) proof fn scan(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    seen: Seq<bool>,
    left: int,
    edge: int,
)
    requires
        domain(offsets, edges, lefts, rights, distance, depth),
        seen.len() == lefts.len(),
        0 <= left < lefts.len(),
        offsets[left] <= edge < offsets[left + 1],
        closed(offsets, edges, lefts, rights, distance, depth, seen, left, edge),
        !allowed(lefts, distance, depth, left, edges[edge] as int) || rights[edges[edge] as int]
            != u16::MAX && seen[rights[edges[edge] as int] as int],
    ensures
        closed(offsets, edges, lefts, rights, distance, depth, seen, left, edge + 1),
{
    reveal(domain);
    reveal(closed);
}

pub(in crate::optimal) proof fn found(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    before: Seq<bool>,
    seen: Seq<bool>,
    stack: Seq<DfsFrame>,
    start: int,
    edge: int,
)
    requires
        state(offsets, edges, lefts, rights, distance, depth, before, seen, stack, start),
        stack.len() > 0,
        offsets[stack.last().left as int] <= edge < offsets[stack.last().left as int + 1],
        rights[edges[edge] as int] == u16::MAX,
        distance[edges[edge] as int] as int + stack.len() == depth as int + 1,
    ensures
        proof::path_links(offsets, edges, lefts, rights, stack, edges[edge]),
        stack.len() == depth as int + 1,
{
    reveal(state);
    reveal(domain);
    at(offsets, edges, lefts, rights, distance, depth, before, seen, stack, start);
    proof::edge_at(offsets, edges, stack.last().left as int, edge);
    assert forall|i: int, j: int| #![auto] 0 <= i < j < stack.len() implies stack[i].left
        != stack[j].left by {
        assert(nodes(stack)[i] == stack[i].left);
        assert(nodes(stack)[j] == stack[j].left);
    }
}

proof fn closed_grows(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    before: Seq<bool>,
    after: Seq<bool>,
    left: int,
    end: int,
)
    requires
        domain(offsets, edges, lefts, rights, distance, depth),
        before.len() == lefts.len(),
        increased(before, after),
        0 <= left < lefts.len(),
        offsets[left] <= end <= offsets[left + 1],
        closed(offsets, edges, lefts, rights, distance, depth, before, left, end),
    ensures
        closed(offsets, edges, lefts, rights, distance, depth, after, left, end),
{
    reveal(domain);
    reveal(closed);
    assert forall|e: int|
        offsets[left] <= e < end && allowed(
            lefts,
            distance,
            depth,
            left,
            #[trigger] edges[e] as int,
        ) implies rights[edges[e] as int] != u16::MAX && after[rights[edges[e] as int] as int] by {
        let r = edges[e] as int;
        assert(before[rights[r] as int]);
        assert(rights[r] < lefts.len());
    }
}

pub(in crate::optimal) open spec fn pushed(
    stack: Seq<DfsFrame>,
    edge: u16,
    next: u16,
    next_edge: u16,
) -> Seq<DfsFrame> {
    stack.update(
        stack.len() as int - 1,
        DfsFrame { left: stack.last().left, next_edge: edge },
    ).push(DfsFrame { left: next, next_edge })
}

pub(in crate::optimal) proof fn descend(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    before: Seq<bool>,
    seen: Seq<bool>,
    stack: Seq<DfsFrame>,
    start: int,
    edge: int,
)
    requires
        state(offsets, edges, lefts, rights, distance, depth, before, seen, stack, start),
        stack.len() > 0,
        offsets[stack.last().left as int] <= edge < offsets[stack.last().left as int + 1],
        closed(
            offsets,
            edges,
            lefts,
            rights,
            distance,
            depth,
            seen,
            stack.last().left as int,
            edge,
        ),
        distance[edges[edge] as int] as int + stack.len() == depth as int + 1,
        rights[edges[edge] as int] != u16::MAX,
        !seen[rights[edges[edge] as int] as int],
    ensures
        stack.len() < lefts.len(),
        state(
            offsets,
            edges,
            lefts,
            rights,
            distance,
            depth,
            before,
            seen.update(rights[edges[edge] as int] as int, true),
            pushed(
                stack,
                (edge + 1) as u16,
                rights[edges[edge] as int],
                offsets[rights[edges[edge] as int] as int],
            ),
            start,
        ),
        work(
            seen.update(rights[edges[edge] as int] as int, true),
            pushed(
                stack,
                (edge + 1) as u16,
                rights[edges[edge] as int],
                offsets[rights[edges[edge] as int] as int],
            ),
        ) < work(seen, stack),
{
    hide(proof::edge_in);
    hide(proof::rows_valid);
    hide(closed);
    reveal(state);
    reveal(domain);
    at(offsets, edges, lefts, rights, distance, depth, before, seen, stack, start);
    let right = edges[edge] as int;
    let next = rights[right] as int;
    let after = seen.update(next, true);
    let result = pushed(stack, (edge + 1) as u16, next as u16, offsets[next]);
    assert(lefts[next] == right);
    proof::row_bounds(offsets, edges.len(), next);
    assert(!nodes(stack).contains(next as u16)) by {
        if nodes(stack).contains(next as u16) {
            let i = choose|i: int| 0 <= i < stack.len() && nodes(stack)[i] == next as u16;
            assert(seen[stack[i].left as int]);
        }
    }
    assert(levels_proof::bounded_ids(nodes(stack), lefts.len()));
    levels_proof::ids_room(nodes(stack), lefts.len(), next as u16);
    assert(nodes(result) =~= nodes(stack).push(next as u16));
    assert(increased(seen, after));
    closed_grows(
        offsets,
        edges,
        lefts,
        rights,
        distance,
        depth,
        seen,
        after,
        stack.last().left as int,
        edge,
    );
    scan(offsets, edges, lefts, rights, distance, depth, after, stack.last().left as int, edge);
    closed_empty(offsets, edges, lefts, rights, distance, depth, after, next);
    assert forall|i: int| 0 <= i < result.len() implies (#[trigger] result[i]).left < lefts.len()
        && after[result[i].left as int] && !before[result[i].left as int]
        && offsets[result[i].left as int] <= result[i].next_edge <= offsets[result[i].left as int
        + 1] && (rank(lefts, distance, depth, result[i].left as int) == depth as int + 1 - i)
        && closed(
        offsets,
        edges,
        lefts,
        rights,
        distance,
        depth,
        after,
        result[i].left as int,
        result[i].next_edge as int,
    ) by {
        if i < stack.len() - 1 {
            assert(result[i] == stack[i]);
            closed_grows(
                offsets,
                edges,
                lefts,
                rights,
                distance,
                depth,
                seen,
                after,
                stack[i].left as int,
                stack[i].next_edge as int,
            );
        } else if i == stack.len() - 1 {
            assert(result[i].left == stack.last().left);
            assert(result[i].next_edge == edge + 1);
        } else {
            assert(result[i].left == next);
            assert(result[i].next_edge == offsets[next]);
        }
    }
    assert forall|i: int| 0 <= i < result.len() - 1 implies offsets[(
    #[trigger] result[i]).left as int] < result[i].next_edge
        && rights[edges[result[i].next_edge as int - 1] as int] == result[i + 1].left by {}
    assert forall|l: int|
        0 <= l < after.len() && after[l] && !before[l] && !contains(result, l) implies closed(
        offsets,
        edges,
        lefts,
        rights,
        distance,
        depth,
        after,
        l,
        offsets[l + 1] as int,
    ) by {
        assert(l != next);
        assert(!contains(stack, l));
        proof::row_bounds(offsets, edges.len(), l);
        closed_grows(
            offsets,
            edges,
            lefts,
            rights,
            distance,
            depth,
            seen,
            after,
            l,
            offsets[l + 1] as int,
        );
    }
    newly_seen(seen, next, seen.len() as int);
}

pub(in crate::optimal) proof fn ascend(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    before: Seq<bool>,
    seen: Seq<bool>,
    stack: Seq<DfsFrame>,
    start: int,
)
    requires
        state(offsets, edges, lefts, rights, distance, depth, before, seen, stack, start),
        stack.len() > 0,
        closed(
            offsets,
            edges,
            lefts,
            rights,
            distance,
            depth,
            seen,
            stack.last().left as int,
            offsets[stack.last().left as int + 1] as int,
        ),
    ensures
        state(
            offsets,
            edges,
            lefts,
            rights,
            distance,
            depth,
            before,
            seen,
            stack.drop_last(),
            start,
        ),
        work(seen, stack.drop_last()) < work(seen, stack),
{
    reveal(state);
    reveal(domain);
    let result = stack.drop_last();
    assert(nodes(result) =~= nodes(stack).drop_last());
    assert forall|l: int|
        0 <= l < seen.len() && seen[l] && !before[l] && !contains(result, l) implies closed(
        offsets,
        edges,
        lefts,
        rights,
        distance,
        depth,
        seen,
        l,
        offsets[l + 1] as int,
    ) by {
        if contains(stack, l) {
            let i = choose|i: int| 0 <= i < stack.len() && nodes(stack)[i] == l as u16;
            assert(i == stack.len() - 1) by {
                if i < result.len() {
                    assert(nodes(result)[i] == l as u16);
                }
            }
        }
    }
}

pub(in crate::optimal) proof fn closed_neighbor(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    seen: Seq<bool>,
    left: int,
    right: int,
)
    requires
        domain(offsets, edges, lefts, rights, distance, depth),
        seen.len() == lefts.len(),
        proof::edge_in(offsets, edges, left, right),
        allowed(lefts, distance, depth, left, right),
        closed(
            offsets,
            edges,
            lefts,
            rights,
            distance,
            depth,
            seen,
            left,
            offsets[left + 1] as int,
        ),
    ensures
        0 <= right < rights.len(),
        rights[right] != u16::MAX,
        seen[rights[right] as int],
{
    reveal(domain);
    reveal(closed);
    proof::row_bounds(offsets, edges.len(), left);
    let row = edges.subrange(offsets[left] as int, offsets[left + 1] as int);
    let i = choose|i: int| 0 <= i < row.len() && row[i] == right as u16;
    let slot = i + offsets[left];
    assert(edges[slot] == right);
}

pub(in crate::optimal) proof fn tight_prefix(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    roots: Seq<u16>,
    depth: u16,
    path: Seq<int>,
    end: int,
)
    requires
        levels_proof::global_closed(offsets, edges, lefts, distance, roots, depth),
        distance.len() == rights.len(),
        levels_proof::reverse_walk(
            offsets,
            edges,
            lefts,
            rights,
            path,
            path.last(),
            path.len() as int - 1,
        ),
        0 <= end < path.len(),
        end <= depth,
        depth < u16::MAX,
        distance[path[end]] == end,
        forall|r: int| 0 <= r < rights.len() && rights[r] == u16::MAX ==> distance[r] == 0,
    ensures
        forall|i: int| 0 <= i <= end ==> distance[#[trigger] path[i]] == i,
    decreases end,
{
    if end > 0 {
        levels_proof::walk_prefix_bound(
            offsets,
            edges,
            lefts,
            rights,
            distance,
            roots,
            depth,
            path,
            end - 1,
        );
        levels_proof::relaxed_arc(
            offsets,
            edges,
            lefts,
            distance,
            roots,
            depth,
            path[end - 1],
            path[end],
        );
        tight_prefix(offsets, edges, lefts, rights, distance, roots, depth, path, end - 1);
    }
}

proof fn previous_arc(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    transpose_offsets: Seq<u16>,
    transpose_edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    from: int,
    target: int,
)
    requires
        domain(offsets, edges, lefts, rights, distance, depth),
        proof::transposed(offsets, edges, transpose_offsets, transpose_edges, rights.len()),
        levels_proof::reverse_arc(transpose_offsets, transpose_edges, lefts, from, target),
    ensures
        0 <= from < rights.len(),
        0 <= target < rights.len(),
        rights[target] != u16::MAX,
        rights[target] < lefts.len(),
        lefts[rights[target] as int] == target,
        target != u16::MAX,
        proof::edge_in(offsets, edges, rights[target] as int, from),
{
    hide(proof::edge_in);
    hide(proof::rows_valid);
    reveal(domain);
    let slot = choose|slot: int|
        transpose_offsets[from] <= slot < transpose_offsets[from + 1] && (
        #[trigger] transpose_edges[slot]) < lefts.len() && lefts[transpose_edges[slot] as int]
            == target;
    proof::transpose_at(
        offsets,
        edges,
        transpose_offsets,
        transpose_edges,
        rights.len(),
        from,
        slot,
    );
    let left = transpose_edges[slot] as int;
    assert(rights[target] == left);
}

proof fn exhausted_walk(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    transpose_offsets: Seq<u16>,
    transpose_edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    seen: Seq<bool>,
    path: Seq<int>,
    end: int,
    left: int,
)
    requires
        domain(offsets, edges, lefts, rights, distance, depth),
        seen.len() == lefts.len(),
        proof::transposed(offsets, edges, transpose_offsets, transpose_edges, rights.len()),
        levels_proof::reverse_walk(
            transpose_offsets,
            transpose_edges,
            lefts,
            rights,
            path,
            path.last(),
            path.len() as int - 1,
        ),
        forall|i: int| 0 <= i < path.len() ==> distance[#[trigger] path[i]] == i,
        forall|l: int|
            0 <= l < seen.len() && seen[l] ==> closed(
                offsets,
                edges,
                lefts,
                rights,
                distance,
                depth,
                seen,
                l,
                offsets[l + 1] as int,
            ),
        0 <= end < path.len(),
        0 <= left < lefts.len(),
        seen[left],
        rank(lefts, distance, depth, left) == end + 1,
        proof::edge_in(offsets, edges, left, path[end]),
    ensures
        false,
    decreases end,
{
    hide(proof::edge_in);
    hide(proof::rows_valid);
    hide(proof::transposed);
    hide(levels_proof::reverse_arc);
    closed_neighbor(offsets, edges, lefts, rights, distance, depth, seen, left, path[end]);
    if end > 0 {
        assert(levels_proof::reverse_arc(
            transpose_offsets,
            transpose_edges,
            lefts,
            path[end - 1],
            path[end],
        ));
        previous_arc(
            offsets,
            edges,
            transpose_offsets,
            transpose_edges,
            lefts,
            rights,
            distance,
            depth,
            path[end - 1],
            path[end],
        );
        let previous_left = rights[path[end]] as int;
        exhausted_walk(
            offsets,
            edges,
            transpose_offsets,
            transpose_edges,
            lefts,
            rights,
            distance,
            depth,
            seen,
            path,
            end - 1,
            previous_left,
        );
    }
}

/// 空访问集上的首个最短根不能被真实 DFS 耗尽。
pub(in crate::optimal) proof fn first_root_succeeds(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    transpose_offsets: Seq<u16>,
    transpose_edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    roots: Seq<u16>,
    seen: Seq<bool>,
    start: int,
)
    requires
        domain(offsets, edges, lefts, rights, distance, depth),
        proof::transposed(offsets, edges, transpose_offsets, transpose_edges, rights.len()),
        levels_proof::distance_witness(transpose_offsets, transpose_edges, lefts, rights, distance),
        levels_proof::global_closed(
            transpose_offsets,
            transpose_edges,
            lefts,
            distance,
            roots,
            depth,
        ),
        levels_proof::roots_sound(
            transpose_offsets,
            transpose_edges,
            lefts,
            distance,
            roots,
            depth,
        ),
        roots.contains(start as u16),
        state(
            offsets,
            edges,
            lefts,
            rights,
            distance,
            depth,
            Seq::new(lefts.len(), |_: int| false),
            seen,
            Seq::empty(),
            start,
        ),
    ensures
        false,
{
    hide(proof::edge_in);
    hide(proof::rows_valid);
    reveal(domain);
    reveal(state);
    let index = choose|i: int| 0 <= i < roots.len() && roots[i] == start as u16;
    levels_proof::root_witness(
        transpose_offsets,
        transpose_edges,
        lefts,
        distance,
        roots,
        depth,
        index,
    );
    let right = choose|r: int|
        0 <= r < distance.len() && (#[trigger] distance[r]) == depth && levels_proof::free_incident(
            transpose_offsets,
            transpose_edges,
            lefts,
            r,
            roots[index],
        );
    levels_proof::distance_has_walk(
        transpose_offsets,
        transpose_edges,
        lefts,
        rights,
        distance,
        right,
    );
    let path = choose|path: Seq<int>|
        levels_proof::reverse_walk(
            transpose_offsets,
            transpose_edges,
            lefts,
            rights,
            path,
            right,
            depth as int,
        );
    tight_prefix(
        transpose_offsets,
        transpose_edges,
        lefts,
        rights,
        distance,
        roots,
        depth,
        path,
        depth as int,
    );
    levels_proof::incident_edge(transpose_offsets, transpose_edges, lefts, right, roots[index]);
    let slot = choose|slot: int|
        transpose_offsets[right] <= slot < transpose_offsets[right + 1] && (
        #[trigger] transpose_edges[slot]) == roots[index];
    proof::transpose_at(
        offsets,
        edges,
        transpose_offsets,
        transpose_edges,
        rights.len(),
        right,
        slot,
    );
    assert forall|l: int| 0 <= l < seen.len() && seen[l] implies closed(
        offsets,
        edges,
        lefts,
        rights,
        distance,
        depth,
        seen,
        l,
        offsets[l + 1] as int,
    ) by {
        assert(!contains(Seq::empty(), l));
    }
    exhausted_walk(
        offsets,
        edges,
        transpose_offsets,
        transpose_edges,
        lefts,
        rights,
        distance,
        depth,
        seen,
        path,
        depth as int,
        start,
    );
}

fn real_five_edge_search() {
    let offsets = [0u16, 1, 3, 5];
    let edges = [0u16, 0, 1, 1, 2];
    let adjacency = SparseAdjacencyRef { offsets: &offsets, edges: &edges };
    let mut lefts = [u16::MAX, 0, 1];
    let mut rights = [1u16, 2, u16::MAX];
    let distance = [2u16, 1, 0];
    let mut seen = [false;3];
    let mut stack = ChordBuffer::<DfsFrame>::new(DfsFrame { left: 0, next_edge: 0 });
    reveal(domain);
    let ghost before_seen = seen@;
    let result = find_path(
        0,
        &adjacency,
        &rights,
        &distance,
        2,
        &mut seen,
        &mut stack,
        Ghost(lefts@),
    );
    proof {
        observed(offsets@, edges@, lefts@, rights@, distance@, 2, before_seen, seen@, stack@, 0);
    }
    if result.is_none() {
        reveal(state);
        reveal(closed);
        assert(stack@ =~= Seq::<DfsFrame>::empty());
        assert(closed(offsets@, edges@, lefts@, rights@, distance@, 2, seen@, 0, 1));
        assert(seen[1]);
        assert(closed(offsets@, edges@, lefts@, rights@, distance@, 2, seen@, 1, 3));
        assert(seen[2]);
        assert(closed(offsets@, edges@, lefts@, rights@, distance@, 2, seen@, 2, 5));
        assert(false);
    }
    assert(result == Some(2));
    assert(stack@.len() == 3);
    assert(seen[0]);
    #[cfg(reject_dfs_path_depth)]
    assert(stack@.len() == 2);
    #[cfg(reject_dfs_root_seen)]
    assert(!seen[0]);
}

/// 从路径末端开始逐步改配，任意一步均可交回分层阶段。
fn real_unrestricted_search() {
    let ghost g = (seq![0u16, 1, 3, 5], seq![0u16, 0, 1, 1, 2]);
    let mut left = [u16::MAX, 0, 1];
    let mut right = [1u16, 2, u16::MAX];
    let y = super::rotate(Ghost(g), &mut left, &mut right, 2, 2);
    assert(y == 1 && right[1] == u16::MAX);
    #[cfg(reject_dw_lost_path)]
    assert(y == u16::MAX);
    let z = super::rotate(Ghost(g), &mut left, &mut right, 1, usize::from(y));
    let end = super::rotate(Ghost(g), &mut left, &mut right, 0, usize::from(z));
    assert(end == u16::MAX && left[0] == 0);
    #[cfg(reject_dw_lost_matching)]
    assert(right[0] != 0);
}

} // verus!
}

#[cfg(verus_only)]
pub(super) mod phase_proof {
    //! 最短根调度、配对进展与未匹配列表的组合边界。
    use super::*;

    verus! {

broadcast use vstd::seq_lib::group_seq_properties;

pub(in crate::optimal) open spec fn ready(
    adjacency: &SparseAdjacencyRef,
    scratch: &HkScratch,
) -> bool {
    proof::buffers_valid(scratch) && proof::adjacency_valid(adjacency, scratch.pair_right@.len())
        && proof::matching_valid(
        adjacency.offsets@,
        adjacency.edges@,
        scratch.pair_left@,
        scratch.pair_right@,
    ) && proof::transposed(
        adjacency.offsets@,
        adjacency.edges@,
        scratch.transpose_offsets@,
        scratch.transpose_edges@,
        scratch.pair_right@.len(),
    ) && levels_proof::reverse_arrays(
        scratch.transpose_offsets@,
        scratch.transpose_edges@,
        scratch.pair_left@,
        scratch.pair_right@,
    ) && proof::free_lefts(scratch.pair_left@, scratch.unmatched_lefts@)
        && scratch.right_distance@.len() == scratch.pair_right@.len()
        && scratch.reachable_left@.len() == scratch.pair_left@.len()
        && scratch.reachable_right@.len() == scratch.pair_right@.len()
}

#[verifier::opaque]
pub(in crate::optimal) open spec fn completed(
    adjacency: &SparseAdjacencyRef,
    scratch: &HkScratch,
) -> bool {
    ready(adjacency, scratch) && (scratch.unmatched_lefts@.len() == 0
        || levels_proof::global_closed(
        scratch.transpose_offsets@,
        scratch.transpose_edges@,
        scratch.pair_left@,
        scratch.right_distance@,
        scratch.shortest_roots@,
        u16::MAX,
    ) && levels_proof::distance_witness(
        scratch.transpose_offsets@,
        scratch.transpose_edges@,
        scratch.pair_left@,
        scratch.pair_right@,
        scratch.right_distance@,
    ) && (forall|r: int|
        0 <= r < scratch.pair_right@.len() && scratch.pair_right@[r] == u16::MAX
            ==> scratch.right_distance@[r] == 0) && (forall|r: int|
        0 <= r < scratch.pair_right@.len() && scratch.right_distance@[r] != u16::MAX
            ==> scratch.right_distance@[r] < scratch.pair_right@.len()))
}

#[verifier::opaque]
pub(in crate::optimal) open spec fn certificate(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    transpose_offsets: Seq<u16>,
    transpose_edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    roots: Seq<u16>,
    depth: u16,
) -> bool {
    path_proof::domain(offsets, edges, lefts, rights, distance, depth) && proof::transposed(
        offsets,
        edges,
        transpose_offsets,
        transpose_edges,
        rights.len(),
    ) && levels_proof::distance_witness(transpose_offsets, transpose_edges, lefts, rights, distance)
        && levels_proof::global_closed(
        transpose_offsets,
        transpose_edges,
        lefts,
        distance,
        roots,
        depth,
    ) && levels_proof::roots_sound(
        transpose_offsets,
        transpose_edges,
        lefts,
        distance,
        roots,
        depth,
    ) && levels_proof::roots_free(roots, lefts) && roots.len() > 0
}

pub(in crate::optimal) proof fn levels_certificate(
    adjacency: &SparseAdjacencyRef,
    scratch: &HkScratch,
    depth: u16,
)
    requires
        ready(adjacency, scratch),
        depth < scratch.pair_right@.len(),
        scratch.shortest_roots@.len() > 0,
        levels_proof::distance_witness(
            scratch.transpose_offsets@,
            scratch.transpose_edges@,
            scratch.pair_left@,
            scratch.pair_right@,
            scratch.right_distance@,
        ),
        levels_proof::roots_sound(
            scratch.transpose_offsets@,
            scratch.transpose_edges@,
            scratch.pair_left@,
            scratch.right_distance@,
            scratch.shortest_roots@,
            depth,
        ),
        levels_proof::global_closed(
            scratch.transpose_offsets@,
            scratch.transpose_edges@,
            scratch.pair_left@,
            scratch.right_distance@,
            scratch.shortest_roots@,
            depth,
        ),
        levels_proof::roots_free(scratch.shortest_roots@, scratch.pair_left@),
        forall|r: int|
            0 <= r < scratch.pair_right@.len() && scratch.pair_right@[r] == u16::MAX
                ==> scratch.right_distance@[r] == 0,
        forall|r: int|
            0 <= r < scratch.right_distance@.len() && scratch.right_distance@[r] != u16::MAX
                ==> scratch.right_distance@[r] < scratch.pair_right@.len(),
    ensures
        certificate(
            adjacency.offsets@,
            adjacency.edges@,
            scratch.transpose_offsets@,
            scratch.transpose_edges@,
            scratch.pair_left@,
            scratch.pair_right@,
            scratch.right_distance@,
            scratch.shortest_roots@,
            depth,
        ),
{
    reveal(certificate);
    reveal(path_proof::domain);
}

pub(in crate::optimal) proof fn certificate_fields(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    transpose_offsets: Seq<u16>,
    transpose_edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    roots: Seq<u16>,
    depth: u16,
)
    requires
        certificate(
            offsets,
            edges,
            transpose_offsets,
            transpose_edges,
            lefts,
            rights,
            distance,
            roots,
            depth,
        ),
    ensures
        path_proof::domain(offsets, edges, lefts, rights, distance, depth),
        levels_proof::roots_free(roots, lefts),
        roots.len() > 0,
        proof::matching_valid(offsets, edges, lefts, rights),
        lefts.len() <= 1953,
        rights.len() <= 1953,
{
    reveal(certificate);
    path_proof::unmodified(offsets, edges, lefts, rights, distance, depth);
}

pub(in crate::optimal) proof fn first_failure(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    transpose_offsets: Seq<u16>,
    transpose_edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    roots: Seq<u16>,
    depth: u16,
    seen: Seq<bool>,
)
    requires
        certificate(
            offsets,
            edges,
            transpose_offsets,
            transpose_edges,
            lefts,
            rights,
            distance,
            roots,
            depth,
        ),
        path_proof::state(
            offsets,
            edges,
            lefts,
            rights,
            distance,
            depth,
            Seq::new(lefts.len(), |_: int| false),
            seen,
            Seq::empty(),
            roots[0] as int,
        ),
    ensures
        false,
{
    reveal(certificate);
    assert(roots.contains(roots[0]));
    path_proof::first_root_succeeds(
        offsets,
        edges,
        transpose_offsets,
        transpose_edges,
        lefts,
        rights,
        distance,
        depth,
        roots,
        seen,
        roots[0] as int,
    );
}

pub(in crate::optimal) proof fn preserved_transitive(
    first: Seq<u16>,
    middle: Seq<u16>,
    last: Seq<u16>,
)
    requires
        proof::matched_preserved(first, middle),
        proof::matched_preserved(middle, last),
    ensures
        proof::matched_preserved(first, last),
{
}

pub(in crate::optimal) proof fn count_bound(pairs: Seq<u16>, end: int)
    requires
        0 <= end <= pairs.len(),
    ensures
        proof::matched_count(pairs, end) <= end,
    decreases end,
{
    if end > 0 {
        count_bound(pairs, end - 1);
    }
}

pub(in crate::optimal) open spec fn ordered(ids: Seq<u16>) -> bool {
    forall|i: int, j: int| 0 <= i < j < ids.len() ==> #[trigger] ids[i] < #[trigger] ids[j]
}

proof fn filter_ordered(ids: Seq<u16>, pred: spec_fn(u16) -> bool)
    requires
        ordered(ids),
        ids.no_duplicates(),
    ensures
        ordered(ids.filter(pred)),
        ids.filter(pred).no_duplicates(),
        forall|id: u16| #[trigger] ids.filter(pred).contains(id) <==> ids.contains(id) && pred(id),
    decreases ids.len(),
{
    if ids.len() > 0 {
        let prefix = ids.drop_last();
        let last = ids.last();
        assert(ordered(prefix));
        filter_ordered(prefix, pred);
        assert(ids =~= prefix.push(last));
        prefix.lemma_filter_push(last, pred);
        let out = ids.filter(pred);
        assert forall|id: u16| #[trigger] out.contains(id) <==> ids.contains(id) && pred(id) by {}
        if pred(last) {
            assert(!prefix.contains(last));
            assert forall|i: int, j: int| 0 <= i < j < out.len() implies #[trigger] out[i]
                < #[trigger] out[j] by {
                if j == out.len() - 1 {
                    assert(prefix.filter(pred).contains(out[i]));
                    assert(prefix.contains(out[i]));
                    let k = choose|k: int| 0 <= k < prefix.len() && prefix[k] == out[i];
                    assert(ids[k] < ids[ids.len() as int - 1]);
                }
            }
        }
    } else {
        reveal_with_fuel(Seq::filter, 1);
    }
}

pub(in crate::optimal) proof fn filtered_free(before: Seq<u16>, after: Seq<u16>, ids: Seq<u16>)
    requires
        proof::free_lefts(before, ids),
        proof::matched_preserved(before, after),
        before.len() <= 1953,
    ensures
        forall|i: int| 0 <= i < ids.len() ==> #[trigger] ids[i] < after.len(),
        proof::free_lefts(after, ids.filter(|id: u16| after[id as int] == u16::MAX)),
{
    let pred = |id: u16| after[id as int] == u16::MAX;
    let out = ids.filter(pred);
    filter_ordered(ids, pred);
    assert forall|i: int| 0 <= i < out.len() implies (#[trigger] out[i]) < after.len()
        && after[out[i] as int] == u16::MAX by {
        assert(out.contains(out[i]));
        assert(ids.contains(out[i]));
        let k = choose|k: int| 0 <= k < ids.len() && ids[k] == out[i];
    }
    assert forall|left: int| 0 <= left < after.len() implies (after[left] == u16::MAX
        <==> #[trigger] out.contains(left as u16)) by {
        if after[left] == u16::MAX {
            assert(before[left] == u16::MAX);
        }
    }
}

} // verus!
}

#[cfg(verus_only)]
pub(super) mod cover_proof {
    //! 最终 BFS 闭包与等大顶点覆盖的连接。
    use super::*;

    verus! {

broadcast use {
    vstd::seq_lib::group_seq_properties,
    vstd::set_lib::group_set_properties,
    vstd::set::Set::lemma_map_contains,
};

pub(in crate::optimal) open spec fn vertices(size: nat) -> Set<int> {
    Seq::new(size, |i: int| i).to_set()
}

pub(in crate::optimal) open spec fn chosen(flags: Seq<bool>, value: bool) -> Set<int> {
    vertices(flags.len()).filter(|i: int| flags[i] == value)
}

pub(in crate::optimal) open spec fn matched_lefts(lefts: Seq<u16>) -> Set<int> {
    vertices(lefts.len()).filter(|l: int| lefts[l] != u16::MAX)
}

pub(in crate::optimal) open spec fn native_pairs(lefts: Seq<u16>) -> Set<(int, int)> {
    matched_lefts(lefts).map(|l: int| (l, lefts[l] as int))
}

pub(in crate::optimal) proof fn pair_members(lefts: Seq<u16>)
    ensures
        forall|pair: (int, int)| #[trigger]
            native_pairs(lefts).contains(pair) <==> 0 <= pair.0 < lefts.len() && lefts[pair.0]
                != u16::MAX && pair.1 == lefts[pair.0] as int,
{
    vertices_view(lefts.len());
    assert forall|pair: (int, int)| #[trigger]
        native_pairs(lefts).contains(pair) <==> 0 <= pair.0 < lefts.len() && lefts[pair.0]
            != u16::MAX && pair.1 == lefts[pair.0] as int by {
        if native_pairs(lefts).contains(pair) {
            let l = choose|l: int| matched_lefts(lefts).contains(l) && (l, lefts[l] as int) == pair;
        }
        if 0 <= pair.0 < lefts.len() && lefts[pair.0] != u16::MAX && pair.1
            == lefts[pair.0] as int {
            assert(matched_lefts(lefts).contains(pair.0));
        }
    }
}

pub(in crate::optimal) proof fn vertices_view(size: nat)
    ensures
        vertices(size).len() == size,
        forall|i: int| #[trigger] vertices(size).contains(i) <==> 0 <= i < size,
{
    let sequence = Seq::new(size, |i: int| i);
    assert(sequence.no_duplicates());
    sequence.unique_seq_to_set();
    assert forall|i: int| #[trigger] vertices(size).contains(i) <==> 0 <= i < size by {
        if vertices(size).contains(i) {
            let j = choose|j: int| 0 <= j < sequence.len() && sequence[j] == i;
        }
        if 0 <= i < size {
            assert(sequence[i] == i);
        }
    }
}

pub(in crate::optimal) proof fn collect_certificate(
    adjacency: &SparseAdjacencyRef,
    scratch: &HkScratch,
    selected: Seq<bool>,
    excluded: Seq<bool>,
)
    requires
        phase_proof::completed(adjacency, scratch),
        crate::chord_graph::proof::marks_match(
            scratch.pair_left@,
            scratch.right_distance@,
            scratch.unmatched_lefts@.len() == 0,
            selected,
            excluded,
        ),
    ensures
        proof::marks_certificate(
            adjacency.offsets@,
            adjacency.edges@,
            scratch.pair_left@,
            scratch.pair_right@,
            selected,
            excluded,
        ),
{
    hide(proof::rows_valid);
    hide(proof::edge_in);
    reveal(phase_proof::completed);
    let lefts = scratch.pair_left@;
    let rights = scratch.pair_right@;
    let distance = scratch.right_distance@;
    let complete = scratch.unmatched_lefts@.len() == 0;
    assert forall|left: int|
        0 <= left < lefts.len() && lefts[left] == u16::MAX implies #[trigger] selected[left] by {
        if complete {
            assert(scratch.unmatched_lefts@.contains(left as u16));
        }
    }
    assert forall|left: int, right: int| #[trigger]
        proof::edge_in(adjacency.offsets@, adjacency.edges@, left, right) implies !(selected[left]
        && !excluded[right]) by {
        proof::adjacency_edge(adjacency, rights.len(), left, right);
        if !complete && selected[left] && !excluded[right] {
            proof::transpose_edge(
                adjacency.offsets@,
                adjacency.edges@,
                scratch.transpose_offsets@,
                scratch.transpose_edges@,
                rights.len(),
                left,
                right,
            );
            let slot = choose|slot: int|
                scratch.transpose_offsets@[right] <= slot < scratch.transpose_offsets@[right + 1]
                    && (#[trigger] scratch.transpose_edges@[slot]) == left;
            assert(levels_proof::closed_slot(
                scratch.transpose_edges@,
                lefts,
                distance,
                scratch.shortest_roots@,
                u16::MAX,
                right,
                slot,
            ));
        }
    }
}

/// 从实际配对与标记构造有限对偶证书，包含精确基数而非最优性前提。
pub(in crate::optimal) proof fn dual_certificate(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    selected: Seq<bool>,
    excluded: Seq<bool>,
)
    requires
        proof::marks_certificate(offsets, edges, lefts, rights, selected, excluded),
    ensures
        crate::chord_graph::proof::matching(native_pairs(lefts)),
        native_pairs(lefts).len() == matched_lefts(lefts).len(),
        vertices(lefts.len()).difference(chosen(selected, true)).len() + vertices(
            rights.len(),
        ).difference(chosen(excluded, false)).len() == native_pairs(lefts).len(),
        chosen(selected, true).len() + chosen(excluded, false).len() + native_pairs(lefts).len()
            == lefts.len() + rights.len(),
        chosen(selected, true).subset_of(vertices(lefts.len())),
        chosen(excluded, false).subset_of(vertices(rights.len())),
        forall|pair: (int, int)| #[trigger]
            native_pairs(lefts).contains(pair) ==> vertices(lefts.len()).contains(pair.0)
                && vertices(rights.len()).contains(pair.1),
        crate::chord_graph::proof::independent(
            native_pairs(lefts),
            chosen(selected, true),
            chosen(excluded, false),
        ),
{
    hide(proof::rows_valid);
    hide(proof::edge_in);
    vertices_view(lefts.len());
    vertices_view(rights.len());
    let left_domain = vertices(lefts.len());
    let right_domain = vertices(rights.len());
    let cover_left = left_domain.filter(|l: int| !selected[l]);
    let cover_right = right_domain.filter(|r: int| excluded[r]);
    let matched_left = left_domain.filter(|l: int| lefts[l] != u16::MAX);
    let right_to_left = |r: int| rights[r] as int;
    let right_image = cover_right.map(right_to_left);
    let pair_of = |l: int| (l, lefts[l] as int);
    let pairs = matched_left.map(pair_of);
    assert(cover_right.injective_on(right_to_left)) by {
        assert forall|a: int, b: int|
            cover_right.contains(a) && cover_right.contains(b) && right_to_left(a) == right_to_left(
                b,
            ) implies a == b by {
            assert(rights[a] != u16::MAX && rights[b] != u16::MAX);
            assert(lefts[rights[a] as int] == a && lefts[rights[b] as int] == b);
        }
    }
    vstd::set_lib::lemma_map_size(cover_right, right_image, right_to_left);
    assert(cover_left.disjoint(right_image)) by {
        assert forall|l: int| cover_left.contains(l) implies !right_image.contains(l) by {
            if right_image.contains(l) {
                let r = choose|r: int| cover_right.contains(r) && right_to_left(r) == l;
                assert(lefts[l] == r && rights[r] != u16::MAX);
                assert(selected[l] == excluded[r]);
            }
        }
    }
    assert(cover_left.union(right_image) =~= matched_left) by {
        assert forall|l: int|
            cover_left.union(right_image).contains(l) <==> matched_left.contains(l) by {
            if right_image.contains(l) {
                let r = choose|r: int| cover_right.contains(r) && right_to_left(r) == l;
                assert(rights[r] != u16::MAX);
                assert(lefts[l] == r);
            }
            if matched_left.contains(l) && selected[l] {
                let r = lefts[l] as int;
                assert(cover_right.contains(r));
                assert(right_to_left(r) == l);
                assert(right_image.contains(l));
            }
        }
    }
    vstd::set_lib::lemma_set_disjoint_lens(cover_left, right_image);
    assert(matched_left.injective_on(pair_of));
    vstd::set_lib::lemma_map_size(matched_left, pairs, pair_of);
    assert(crate::chord_graph::proof::matching(pairs)) by {
        assert forall|a: (int, int), b: (int, int)| #[trigger]
            pairs.contains(a) && #[trigger] pairs.contains(b) && (a.0 == b.0 || a.1
                == b.1) implies a == b by {
            let l = choose|l: int| matched_left.contains(l) && pair_of(l) == a;
            let k = choose|k: int| matched_left.contains(k) && pair_of(k) == b;
            if a.1 == b.1 {
                assert(rights[lefts[l] as int] == l && rights[lefts[k] as int] == k);
            }
        }
    }
    let selected_left = chosen(selected, true);
    let selected_right = chosen(excluded, false);
    assert(left_domain.difference(selected_left) =~= cover_left);
    assert(right_domain.difference(selected_right) =~= cover_right);
    assert forall|pair: (int, int)| #[trigger] pairs.contains(pair) implies left_domain.contains(
        pair.0,
    ) && right_domain.contains(pair.1) by {
        let l = choose|l: int| matched_left.contains(l) && pair_of(l) == pair;
    }
    assert(crate::chord_graph::proof::independent(pairs, selected_left, selected_right)) by {
        assert forall|pair: (int, int)| #[trigger] pairs.contains(pair) implies !(
        selected_left.contains(pair.0) && selected_right.contains(pair.1)) by {
            let l = choose|l: int| matched_left.contains(l) && pair_of(l) == pair;
            assert(selected[l] == excluded[lefts[l] as int]);
        }
    }
    vstd::set_lib::lemma_set_difference_len(left_domain, selected_left);
    vstd::set_lib::lemma_set_difference_len(right_domain, selected_right);
    assert(left_domain.intersect(selected_left) =~= selected_left);
    assert(right_domain.intersect(selected_right) =~= selected_right);
}

/// 每个匹配对恰选一端，未匹配点全选，故任意独立选择的基数都不更大。
pub(in crate::optimal) proof fn marks_bound(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    selected: Seq<bool>,
    excluded: Seq<bool>,
    other_left: Set<int>,
    other_right: Set<int>,
)
    requires
        proof::marks_certificate(offsets, edges, lefts, rights, selected, excluded),
        other_left.subset_of(vertices(lefts.len())),
        other_right.subset_of(vertices(rights.len())),
        forall|l: int|
            0 <= l < lefts.len() && lefts[l] != u16::MAX ==> !(other_left.contains(l)
                && other_right.contains(#[trigger] lefts[l] as int)),
    ensures
        other_left.len() + other_right.len() <= chosen(selected, true).len() + chosen(
            excluded,
            false,
        ).len(),
{
    hide(proof::rows_valid);
    hide(proof::edge_in);
    dual_certificate(offsets, edges, lefts, rights, selected, excluded);
    pair_members(lefts);
    let pairs = native_pairs(lefts);
    let selected_left = chosen(selected, true);
    let selected_right = chosen(excluded, false);
    assert(crate::chord_graph::proof::independent(pairs, other_left, other_right)) by {
        assert forall|pair: (int, int)| #[trigger] pairs.contains(pair) implies !(
        other_left.contains(pair.0) && other_right.contains(pair.1)) by {
            assert(lefts[pair.0] == pair.1);
        }
    }
    crate::chord_graph::proof::independent_maximum_from_certificate(
        pairs,
        pairs,
        vertices(lefts.len()),
        vertices(rights.len()),
        selected_left,
        selected_right,
        other_left,
        other_right,
    );
}

pub(in crate::optimal) open spec fn saturated(
    lefts: Seq<u16>,
    rights: Seq<u16>,
    left: Set<int>,
    right: Set<int>,
) -> bool {
    (forall|l: int| 0 <= l < lefts.len() && lefts[l] == u16::MAX ==> #[trigger] left.contains(l))
        && (forall|r: int|
        0 <= r < rights.len() && rights[r] == u16::MAX ==> #[trigger] right.contains(r)) && forall|
        l: int,
    |
        0 <= l < lefts.len() && lefts[l] != u16::MAX ==> left.contains(l) != right.contains(
            #[trigger] lefts[l] as int,
        )
}

/// 任意等大独立集都占满配对预算：每对恰选一端，未匹配点全选。
pub(in crate::optimal) proof fn equal_selection_saturated(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    selected: Seq<bool>,
    excluded: Seq<bool>,
    other_left: Set<int>,
    other_right: Set<int>,
)
    requires
        proof::marks_certificate(offsets, edges, lefts, rights, selected, excluded),
        other_left.subset_of(vertices(lefts.len())),
        other_right.subset_of(vertices(rights.len())),
        other_left.len() + other_right.len() == chosen(selected, true).len() + chosen(
            excluded,
            false,
        ).len(),
        forall|l: int|
            0 <= l < lefts.len() && lefts[l] != u16::MAX ==> !(other_left.contains(l)
                && other_right.contains(#[trigger] lefts[l] as int)),
    ensures
        saturated(lefts, rights, other_left, other_right),
{
    hide(proof::rows_valid);
    hide(proof::edge_in);
    dual_certificate(offsets, edges, lefts, rights, selected, excluded);
    pair_members(lefts);
    vertices_view(lefts.len());
    vertices_view(rights.len());
    let pairs = native_pairs(lefts);
    let cover_left = vertices(lefts.len()).difference(other_left);
    let cover_right = vertices(rights.len()).difference(other_right);
    vstd::set_lib::lemma_set_difference_len(vertices(lefts.len()), other_left);
    vstd::set_lib::lemma_set_difference_len(vertices(rights.len()), other_right);
    assert(vertices(lefts.len()).intersect(other_left) =~= other_left);
    assert(vertices(rights.len()).intersect(other_right) =~= other_right);
    assert(crate::chord_graph::proof::covers(pairs, cover_left, cover_right));
    crate::chord_graph::proof::matching_cover_tight(pairs, cover_left, cover_right);
    assert forall|l: int|
        0 <= l < lefts.len() && lefts[l] == u16::MAX implies #[trigger] other_left.contains(l) by {
        if cover_left.contains(l) {
            let pair = choose|pair: (int, int)| pairs.contains(pair) && pair.0 == l;
            assert(lefts[pair.0] != u16::MAX);
        }
    }
    assert forall|r: int|
        0 <= r < rights.len() && rights[r] == u16::MAX implies #[trigger] other_right.contains(
        r,
    ) by {
        if cover_right.contains(r) {
            let pair = choose|pair: (int, int)| pairs.contains(pair) && pair.1 == r;
            assert(lefts[pair.0] == r);
            assert(rights[r] == pair.0);
        }
    }
    assert forall|l: int| 0 <= l < lefts.len() && lefts[l] != u16::MAX implies other_left.contains(
        l,
    ) != other_right.contains(#[trigger] lefts[l] as int) by {
        assert(pairs.contains((l, lefts[l] as int)));
    }
}

} // verus!
}

#[cfg(verus_only)]
pub(super) mod choice_proof {
    //! 最大独立集的极端选择由图决定，不依赖所用最大匹配或旧缓冲内容。
    use super::*;

    verus! {

broadcast use {vstd::seq_lib::group_seq_properties, vstd::set_lib::group_set_properties};

proof fn arc_forced(
    horizontal: Seq<crate::optimal::types::ValuedChord>,
    vertical: Seq<crate::optimal::types::ValuedChord>,
    offsets: Seq<u16>,
    edges: Seq<u16>,
    transpose_offsets: Seq<u16>,
    transpose_edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    other_left: Set<int>,
    other_right: Set<int>,
    from: int,
    target: int,
)
    requires
        proof::matching_valid(offsets, edges, lefts, rights),
        proof::transposed(offsets, edges, transpose_offsets, transpose_edges, rights.len()),
        crate::optimal::graph::proof::graph_exact(horizontal, vertical, offsets, edges),
        vertical.len() == rights.len(),
        proof::index_independent(horizontal, vertical, other_left, other_right),
        cover_proof::saturated(lefts, rights, other_left, other_right),
        other_right.contains(from),
        levels_proof::reverse_arc(transpose_offsets, transpose_edges, lefts, from, target),
    ensures
        other_right.contains(target),
{
    hide(proof::rows_valid);
    hide(proof::edge_in);
    let slot = choose|slot: int|
        transpose_offsets[from] <= slot < transpose_offsets[from + 1] && (
        #[trigger] transpose_edges[slot]) < lefts.len() && lefts[transpose_edges[slot] as int]
            == target;
    let left = transpose_edges[slot] as int;
    proof::transpose_at(
        offsets,
        edges,
        transpose_offsets,
        transpose_edges,
        rights.len(),
        from,
        slot,
    );
    assert(crate::optimal::graph::proof::closed_conflict(horizontal[left], vertical[from]));
    assert(!other_left.contains(left));
    assert(other_left.contains(left) != other_right.contains(lefts[left] as int));
}

proof fn walk_forced(
    horizontal: Seq<crate::optimal::types::ValuedChord>,
    vertical: Seq<crate::optimal::types::ValuedChord>,
    offsets: Seq<u16>,
    edges: Seq<u16>,
    transpose_offsets: Seq<u16>,
    transpose_edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    other_left: Set<int>,
    other_right: Set<int>,
    path: Seq<int>,
    end: int,
)
    requires
        proof::matching_valid(offsets, edges, lefts, rights),
        proof::transposed(offsets, edges, transpose_offsets, transpose_edges, rights.len()),
        crate::optimal::graph::proof::graph_exact(horizontal, vertical, offsets, edges),
        vertical.len() == rights.len(),
        proof::index_independent(horizontal, vertical, other_left, other_right),
        cover_proof::saturated(lefts, rights, other_left, other_right),
        levels_proof::reverse_walk(
            transpose_offsets,
            transpose_edges,
            lefts,
            rights,
            path,
            path.last(),
            path.len() as int - 1,
        ),
        0 <= end < path.len(),
    ensures
        other_right.contains(path[end]),
    decreases end,
{
    hide(proof::rows_valid);
    hide(proof::edge_in);
    hide(proof::transposed);
    hide(levels_proof::reverse_arc);
    if end > 0 {
        walk_forced(
            horizontal,
            vertical,
            offsets,
            edges,
            transpose_offsets,
            transpose_edges,
            lefts,
            rights,
            other_left,
            other_right,
            path,
            end - 1,
        );
        arc_forced(
            horizontal,
            vertical,
            offsets,
            edges,
            transpose_offsets,
            transpose_edges,
            lefts,
            rights,
            other_left,
            other_right,
            path[end - 1],
            path[end],
        );
    }
}

/// 当前实现的全 V 特例与失败 BFS 极端闭包共同给出规范化选择。
pub(in crate::optimal) proof fn from_completed(
    horizontal: Seq<crate::optimal::types::ValuedChord>,
    vertical: Seq<crate::optimal::types::ValuedChord>,
    adjacency: &SparseAdjacencyRef,
    scratch: &HkScratch,
)
    requires
        phase_proof::completed(adjacency, scratch),
        crate::optimal::graph::proof::graph_exact(
            horizontal,
            vertical,
            adjacency.offsets@,
            adjacency.edges@,
        ),
        vertical.len() == scratch.pair_right@.len(),
        proof::marks_certificate(
            adjacency.offsets@,
            adjacency.edges@,
            scratch.pair_left@,
            scratch.pair_right@,
            scratch.reachable_left@,
            scratch.reachable_right@,
        ),
        crate::chord_graph::proof::marks_match(
            scratch.pair_left@,
            scratch.right_distance@,
            scratch.unmatched_lefts@.len() == 0,
            scratch.reachable_left@,
            scratch.reachable_right@,
        ),
    ensures
        proof::canonical_selection(
            horizontal,
            vertical,
            proof::flag_ids(scratch.reachable_left@, true, scratch.reachable_left@.len() as int),
            proof::flag_ids(scratch.reachable_right@, false, scratch.reachable_right@.len() as int),
        ),
{
    hide(proof::rows_valid);
    hide(proof::edge_in);
    hide(cover_proof::native_pairs);
    reveal(phase_proof::completed);
    let lefts = scratch.pair_left@;
    let rights = scratch.pair_right@;
    let selected = scratch.reachable_left@;
    let excluded = scratch.reachable_right@;
    let distance = scratch.right_distance@;
    let left_ids = proof::flag_ids(selected, true, selected.len() as int);
    let right_ids = proof::flag_ids(excluded, false, excluded.len() as int);
    proof::maximum_from_marks(
        horizontal,
        vertical,
        adjacency.offsets@,
        adjacency.edges@,
        lefts,
        rights,
        selected,
        excluded,
    );
    proof::maximum_sets(horizontal, vertical, left_ids, right_ids);
    proof::flags_set(selected, true);
    proof::flags_set(excluded, false);
    proof::index_set_view(left_ids);
    proof::index_set_view(right_ids);
    cover_proof::vertices_view(lefts.len());
    cover_proof::vertices_view(rights.len());
    let chosen_left = proof::index_set(left_ids);
    let chosen_right = proof::index_set(right_ids);
    if scratch.unmatched_lefts@.len() == 0 {
        assert(chosen_left =~= Set::<int>::empty());
        assert(chosen_right =~= cover_proof::vertices(rights.len()));
        assert(left_ids.len() == 0);
    } else {
        cover_proof::dual_certificate(
            adjacency.offsets@,
            adjacency.edges@,
            lefts,
            rights,
            selected,
            excluded,
        );
        let unmatched = scratch.unmatched_lefts@[0] as int;
        let matched_left = cover_proof::matched_lefts(lefts);
        assert(matched_left.subset_of(cover_proof::vertices(lefts.len())));
        assert(!matched_left.contains(unmatched));
        matched_left.lemma_subset_not_in_lt(cover_proof::vertices(lefts.len()), unmatched);
        assert(chosen_left.len() + chosen_right.len() > vertical.len());
        assert(!proof::index_maximum(
            horizontal,
            vertical,
            Set::empty(),
            proof::index_domain(vertical.len()),
        ));
        assert forall|other_left: Set<int>, other_right: Set<int>| #[trigger]
            proof::index_maximum(
                horizontal,
                vertical,
                other_left,
                other_right,
            ) implies chosen_right.subset_of(other_right) by {
            assert(other_left.len() + other_right.len() == chosen_left.len() + chosen_right.len());
            assert(other_left.subset_of(cover_proof::vertices(lefts.len())));
            assert(other_right.subset_of(cover_proof::vertices(rights.len())));
            assert forall|l: int| 0 <= l < lefts.len() && lefts[l] != u16::MAX implies !(
            other_left.contains(l) && other_right.contains(#[trigger] lefts[l] as int)) by {
                assert(proof::edge_in(adjacency.offsets@, adjacency.edges@, l, lefts[l] as int));
                assert(crate::optimal::graph::proof::closed_conflict(
                    horizontal[l],
                    vertical[lefts[l] as int],
                ));
            }
            cover_proof::equal_selection_saturated(
                adjacency.offsets@,
                adjacency.edges@,
                lefts,
                rights,
                selected,
                excluded,
                other_left,
                other_right,
            );
            assert forall|r: int| chosen_right.contains(r) implies #[trigger] other_right.contains(
                r,
            ) by {
                assert(0 <= r < rights.len() && distance[r] != u16::MAX);
                levels_proof::distance_has_walk(
                    scratch.transpose_offsets@,
                    scratch.transpose_edges@,
                    lefts,
                    rights,
                    distance,
                    r,
                );
                let path = choose|path: Seq<int>|
                    levels_proof::reverse_walk(
                        scratch.transpose_offsets@,
                        scratch.transpose_edges@,
                        lefts,
                        rights,
                        path,
                        r,
                        distance[r] as int,
                    );
                walk_forced(
                    horizontal,
                    vertical,
                    adjacency.offsets@,
                    adjacency.edges@,
                    scratch.transpose_offsets@,
                    scratch.transpose_edges@,
                    lefts,
                    rights,
                    other_left,
                    other_right,
                    path,
                    path.len() as int - 1,
                );
            }
        }
    }
}

} // verus!
}

#[cfg(verus_only)]
pub(super) mod block_proof {
    //! 阶段入口配对与当前配对的差异就是已占用路径；不保存路径族或执行快照。
    use super::*;

    verus! {

broadcast use vstd::seq_lib::group_seq_properties;

pub(in crate::optimal) open spec fn dead_rows(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    initial_left: Seq<u16>,
    initial_right: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    seen: Seq<bool>,
) -> bool {
    forall|left: int, right: int| #[trigger]
        proof::edge_in(offsets, edges, left, right) && seen[left] && lefts[left]
            == initial_left[left] && path_proof::allowed(initial_left, distance, depth, left, right)
            ==> rights[right] != initial_right[right] || initial_right[right] != u16::MAX
            && seen[initial_right[right] as int]
}

#[verifier::opaque]
pub(in crate::optimal) open spec fn relation(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    initial_left: Seq<u16>,
    initial_right: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    seen: Seq<bool>,
) -> bool {
    path_proof::domain(offsets, edges, initial_left, initial_right, distance, depth)
        && path_proof::domain(offsets, edges, lefts, rights, distance, depth)
        && proof::matched_preserved(initial_left, lefts) && proof::matched_preserved(
        initial_right,
        rights,
    ) && seen.len() == lefts.len() && (forall|l: int|
        0 <= l < lefts.len() && lefts[l] != initial_left[l] ==> #[trigger] seen[l] && lefts[l]
            != u16::MAX && distance[lefts[l] as int] as int + 1 == path_proof::rank(
            initial_left,
            distance,
            depth,
            l,
        )) && (forall|r: int|
        0 <= r < rights.len() && rights[r] != initial_right[r] ==> rights[r] != u16::MAX
            && seen[#[trigger] rights[r] as int] && (initial_right[r] != u16::MAX
            ==> seen[initial_right[r] as int])) && dead_rows(
        offsets,
        edges,
        initial_left,
        initial_right,
        lefts,
        rights,
        distance,
        depth,
        seen,
    )
}

pub(in crate::optimal) proof fn initial(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
)
    requires
        path_proof::domain(offsets, edges, lefts, rights, distance, depth),
    ensures
        relation(
            offsets,
            edges,
            lefts,
            rights,
            lefts,
            rights,
            distance,
            depth,
            Seq::new(lefts.len(), |_: int| false),
        ),
{
    reveal(relation);
    reveal(path_proof::domain);
}

pub(in crate::optimal) proof fn path_fresh(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    initial_left: Seq<u16>,
    initial_right: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    before: Seq<bool>,
    seen: Seq<bool>,
    stack: Seq<DfsFrame>,
    start: int,
    terminal: u16,
)
    requires
        relation(
            offsets,
            edges,
            initial_left,
            initial_right,
            lefts,
            rights,
            distance,
            depth,
            before,
        ),
        path_proof::state(
            offsets,
            edges,
            lefts,
            rights,
            distance,
            depth,
            before,
            seen,
            stack,
            start,
        ),
        proof::path_links(offsets, edges, lefts, rights, stack, terminal),
        stack.len() == depth as int + 1,
    ensures
        forall|i: int|
            0 <= i < stack.len() ==> initial_left[(#[trigger] stack[i]).left as int]
                == lefts[stack[i].left as int] && initial_right[proof::path_right(
                edges,
                stack,
                terminal,
                i,
            ) as int] == rights[proof::path_right(edges, stack, terminal, i) as int]
                && distance[proof::path_right(edges, stack, terminal, i) as int] == depth as int - i
                && distance[proof::path_right(edges, stack, terminal, i) as int] as int + 1
                == path_proof::rank(initial_left, distance, depth, stack[i].left as int),
{
    hide(proof::edge_in);
    hide(proof::rows_valid);
    reveal(relation);
    reveal(path_proof::state);
    reveal(path_proof::domain);
    proof::complete_path_links(offsets, edges, lefts, rights, stack, terminal);
    assert forall|i: int| 0 <= i < stack.len() implies initial_left[(
    #[trigger] stack[i]).left as int] == lefts[stack[i].left as int]
        && initial_right[proof::path_right(edges, stack, terminal, i) as int]
        == rights[proof::path_right(edges, stack, terminal, i) as int]
        && distance[proof::path_right(edges, stack, terminal, i) as int] == depth as int - i
        && distance[proof::path_right(edges, stack, terminal, i) as int] as int + 1
        == path_proof::rank(initial_left, distance, depth, stack[i].left as int) by {
        proof::path_entry(offsets, edges, lefts, rights, stack, terminal, i);
        let l = stack[i].left as int;
        let r = proof::path_right(edges, stack, terminal, i) as int;
        assert(!before[l]);
        assert(lefts[l] == initial_left[l]);
        if i + 1 < stack.len() {
            let next = stack[i + 1].left as int;
            assert(!before[next]);
            assert(rights[r] == next);
            assert(initial_right[r] == rights[r]);
            assert(lefts[next] == r);
        } else {
            assert(initial_right[r] == u16::MAX);
        }
    }
}

pub(in crate::optimal) proof fn failed(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    initial_left: Seq<u16>,
    initial_right: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    before: Seq<bool>,
    seen: Seq<bool>,
    start: int,
)
    requires
        relation(
            offsets,
            edges,
            initial_left,
            initial_right,
            lefts,
            rights,
            distance,
            depth,
            before,
        ),
        path_proof::state(
            offsets,
            edges,
            lefts,
            rights,
            distance,
            depth,
            before,
            seen,
            Seq::empty(),
            start,
        ),
    ensures
        relation(offsets, edges, initial_left, initial_right, lefts, rights, distance, depth, seen),
{
    hide(proof::edge_in);
    hide(proof::rows_valid);
    reveal(relation);
    reveal(path_proof::state);
    reveal(path_proof::domain);
    assert forall|left: int, right: int| #[trigger]
        proof::edge_in(offsets, edges, left, right) && seen[left] && lefts[left]
            == initial_left[left] && path_proof::allowed(
            initial_left,
            distance,
            depth,
            left,
            right,
        ) implies rights[right] != initial_right[right] || initial_right[right] != u16::MAX
        && seen[initial_right[right] as int] by {
        path_proof::neighbor(offsets, edges, lefts, rights, distance, depth, left, right);
        if before[left] {
            assert(rights[right] != initial_right[right] || initial_right[right] != u16::MAX
                && before[initial_right[right] as int]);
        } else {
            assert(!path_proof::contains(Seq::empty(), left));
            assert(path_proof::closed(
                offsets,
                edges,
                lefts,
                rights,
                distance,
                depth,
                seen,
                left,
                offsets[left + 1] as int,
            ));
            path_proof::closed_neighbor(
                offsets,
                edges,
                lefts,
                rights,
                distance,
                depth,
                seen,
                left,
                right,
            );
        }
    }
}

#[verifier::opaque]
pub(in crate::optimal) open spec fn changes(
    initial_left: Seq<u16>,
    initial_right: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    after_left: Seq<u16>,
    after_right: Seq<u16>,
    edges: Seq<u16>,
    stack: Seq<DfsFrame>,
    terminal: u16,
) -> bool {
    (forall|l: int|
        0 <= l < lefts.len() ==> (#[trigger] after_left[l] != initial_left[l] <==> lefts[l]
            != initial_left[l] || proof::path_has_left(stack, 0, l))) && forall|r: int|
        0 <= r < rights.len() ==> (#[trigger] after_right[r] != initial_right[r] <==> rights[r]
            != initial_right[r] || proof::path_has_right(edges, stack, terminal, 0, r))
}

proof fn changed_slots(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    initial_left: Seq<u16>,
    initial_right: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    after_left: Seq<u16>,
    after_right: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    before: Seq<bool>,
    seen: Seq<bool>,
    stack: Seq<DfsFrame>,
    start: int,
    terminal: u16,
)
    requires
        relation(
            offsets,
            edges,
            initial_left,
            initial_right,
            lefts,
            rights,
            distance,
            depth,
            before,
        ),
        path_proof::state(
            offsets,
            edges,
            lefts,
            rights,
            distance,
            depth,
            before,
            seen,
            stack,
            start,
        ),
        proof::path_links(offsets, edges, lefts, rights, stack, terminal),
        stack.len() == depth as int + 1,
        proof::path_state(lefts, rights, after_left, after_right, edges, stack, terminal, 0),
    ensures
        changes(
            initial_left,
            initial_right,
            lefts,
            rights,
            after_left,
            after_right,
            edges,
            stack,
            terminal,
        ),
{
    hide(proof::edge_in);
    hide(proof::rows_valid);
    hide(proof::path_right);
    reveal(changes);
    reveal(relation);
    reveal(path_proof::domain);
    path_fresh(
        offsets,
        edges,
        initial_left,
        initial_right,
        lefts,
        rights,
        distance,
        depth,
        before,
        seen,
        stack,
        start,
        terminal,
    );
    proof::complete_path_links(offsets, edges, lefts, rights, stack, terminal);
    assert forall|l: int| 0 <= l < lefts.len() implies (#[trigger] after_left[l] != initial_left[l]
        <==> lefts[l] != initial_left[l] || proof::path_has_left(stack, 0, l)) by {
        if proof::path_has_left(stack, 0, l) {
            let i = choose|i: int| 0 <= i < stack.len() && (#[trigger] stack[i]).left == l;
            proof::path_entry(offsets, edges, lefts, rights, stack, terminal, i);
            assert(after_left[l] == proof::path_right(edges, stack, terminal, i));
            if i > 0 {
                proof::path_entry(offsets, edges, lefts, rights, stack, terminal, i - 1);
                assert(lefts[l] == proof::path_right(edges, stack, terminal, i - 1));
                assert(proof::path_right(edges, stack, terminal, i - 1) != proof::path_right(
                    edges,
                    stack,
                    terminal,
                    i,
                ));
            }
        }
    }
    assert forall|r: int| 0 <= r < rights.len() implies (#[trigger] after_right[r]
        != initial_right[r] <==> rights[r] != initial_right[r] || proof::path_has_right(
        edges,
        stack,
        terminal,
        0,
        r,
    )) by {
        if proof::path_has_right(edges, stack, terminal, 0, r) {
            let i = choose|i: int|
                0 <= i < stack.len() && #[trigger] proof::path_right(edges, stack, terminal, i)
                    == r;
            proof::path_entry(offsets, edges, lefts, rights, stack, terminal, i);
            assert(after_right[r] == stack[i].left);
            if i + 1 < stack.len() {
                assert(stack[i].left != stack[i + 1].left);
            }
        }
    }
}

pub(in crate::optimal) proof fn committed(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    initial_left: Seq<u16>,
    initial_right: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    after_left: Seq<u16>,
    after_right: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    before: Seq<bool>,
    seen: Seq<bool>,
    stack: Seq<DfsFrame>,
    start: int,
    terminal: u16,
)
    requires
        relation(
            offsets,
            edges,
            initial_left,
            initial_right,
            lefts,
            rights,
            distance,
            depth,
            before,
        ),
        path_proof::state(
            offsets,
            edges,
            lefts,
            rights,
            distance,
            depth,
            before,
            seen,
            stack,
            start,
        ),
        proof::path_links(offsets, edges, lefts, rights, stack, terminal),
        stack.len() == depth as int + 1,
        proof::path_state(lefts, rights, after_left, after_right, edges, stack, terminal, 0),
        proof::matching_valid(offsets, edges, after_left, after_right),
        proof::matched_preserved(lefts, after_left),
        proof::matched_preserved(rights, after_right),
    ensures
        relation(
            offsets,
            edges,
            initial_left,
            initial_right,
            after_left,
            after_right,
            distance,
            depth,
            seen,
        ),
{
    hide(proof::edge_in);
    hide(proof::rows_valid);
    hide(proof::path_right);
    reveal(relation);
    reveal(changes);
    reveal(path_proof::state);
    reveal(path_proof::domain);
    path_fresh(
        offsets,
        edges,
        initial_left,
        initial_right,
        lefts,
        rights,
        distance,
        depth,
        before,
        seen,
        stack,
        start,
        terminal,
    );
    changed_slots(
        offsets,
        edges,
        initial_left,
        initial_right,
        lefts,
        rights,
        after_left,
        after_right,
        distance,
        depth,
        before,
        seen,
        stack,
        start,
        terminal,
    );
    phase_proof::preserved_transitive(initial_left, lefts, after_left);
    phase_proof::preserved_transitive(initial_right, rights, after_right);
    path_proof::after_commit(
        offsets,
        edges,
        lefts,
        rights,
        distance,
        depth,
        after_left,
        after_right,
    );
    assert forall|l: int|
        0 <= l < after_left.len() && after_left[l] != initial_left[l] implies #[trigger] seen[l]
        && after_left[l] != u16::MAX && distance[after_left[l] as int] as int + 1
        == path_proof::rank(initial_left, distance, depth, l) by {
        if proof::path_has_left(stack, 0, l) {
            let i = choose|i: int| 0 <= i < stack.len() && (#[trigger] stack[i]).left == l;
            assert(after_left[l] == proof::path_right(edges, stack, terminal, i));
        } else {
            assert(after_left[l] == lefts[l]);
        }
    }
    assert forall|r: int|
        0 <= r < after_right.len() && after_right[r] != initial_right[r] implies after_right[r]
        != u16::MAX && seen[#[trigger] after_right[r] as int] && (initial_right[r] != u16::MAX
        ==> seen[initial_right[r] as int]) by {
        if proof::path_has_right(edges, stack, terminal, 0, r) {
            let i = choose|i: int|
                0 <= i < stack.len() && #[trigger] proof::path_right(edges, stack, terminal, i)
                    == r;
            proof::path_entry(offsets, edges, lefts, rights, stack, terminal, i);
            assert(after_right[r] == stack[i].left);
            if i + 1 < stack.len() {
                assert(initial_right[r] == stack[i + 1].left);
            } else {
                assert(initial_right[r] == u16::MAX);
            }
        } else {
            assert(after_right[r] == rights[r]);
        }
    }
    dead_committed(
        offsets,
        edges,
        initial_left,
        initial_right,
        lefts,
        rights,
        after_left,
        after_right,
        distance,
        depth,
        before,
        seen,
        stack,
        start,
        terminal,
    );
}

pub(in crate::optimal) proof fn dead_committed(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    initial_left: Seq<u16>,
    initial_right: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    after_left: Seq<u16>,
    after_right: Seq<u16>,
    distance: Seq<u16>,
    depth: u16,
    before: Seq<bool>,
    seen: Seq<bool>,
    stack: Seq<DfsFrame>,
    start: int,
    terminal: u16,
)
    requires
        relation(
            offsets,
            edges,
            initial_left,
            initial_right,
            lefts,
            rights,
            distance,
            depth,
            before,
        ),
        path_proof::state(
            offsets,
            edges,
            lefts,
            rights,
            distance,
            depth,
            before,
            seen,
            stack,
            start,
        ),
        proof::path_links(offsets, edges, lefts, rights, stack, terminal),
        stack.len() == depth as int + 1,
        proof::path_state(lefts, rights, after_left, after_right, edges, stack, terminal, 0),
        proof::matching_valid(offsets, edges, after_left, after_right),
        proof::matched_preserved(lefts, after_left),
        proof::matched_preserved(rights, after_right),
    ensures
        dead_rows(
            offsets,
            edges,
            initial_left,
            initial_right,
            after_left,
            after_right,
            distance,
            depth,
            seen,
        ),
{
    hide(proof::edge_in);
    hide(proof::rows_valid);
    hide(proof::path_right);
    reveal(relation);
    reveal(changes);
    reveal(path_proof::state);
    reveal(path_proof::domain);
    changed_slots(
        offsets,
        edges,
        initial_left,
        initial_right,
        lefts,
        rights,
        after_left,
        after_right,
        distance,
        depth,
        before,
        seen,
        stack,
        start,
        terminal,
    );
    assert forall|left: int, right: int| #[trigger]
        proof::edge_in(offsets, edges, left, right) && seen[left] && after_left[left]
            == initial_left[left] && path_proof::allowed(
            initial_left,
            distance,
            depth,
            left,
            right,
        ) implies after_right[right] != initial_right[right] || initial_right[right] != u16::MAX
        && seen[initial_right[right] as int] by {
        path_proof::neighbor(offsets, edges, lefts, rights, distance, depth, left, right);
        assert(!proof::path_has_left(stack, 0, left));
        assert(lefts[left] == initial_left[left]);
        if after_right[right] == initial_right[right] {
            assert(rights[right] == initial_right[right]);
            if before[left] {
                assert(initial_right[right] != u16::MAX && before[initial_right[right] as int]);
            } else {
                assert(!path_proof::contains(stack, left)) by {
                    if path_proof::contains(stack, left) {
                        let i = choose|i: int|
                            0 <= i < stack.len() && path_proof::nodes(stack)[i] == left as u16;
                        assert(stack[i].left == left);
                        assert(proof::path_has_left(stack, 0, left));
                    }
                }
                assert(path_proof::closed(
                    offsets,
                    edges,
                    lefts,
                    rights,
                    distance,
                    depth,
                    seen,
                    left,
                    offsets[left + 1] as int,
                ));
                path_proof::closed_neighbor(
                    offsets,
                    edges,
                    lefts,
                    rights,
                    distance,
                    depth,
                    seen,
                    left,
                    right,
                );
            }
        }
    }
}

} // verus!
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::optimal::matching::MatchingScratch;
    use crate::optimal::types::ValuedChord;

    fn csr(graph: u16, reverse: bool) -> ([u16; 5], Vec<u16>) {
        let mut offsets = [0; 5];
        let mut edges = Vec::new();
        for i in 0..4 {
            for j in 0..4 {
                let bit = if reverse { j * 4 + i } else { i * 4 + j };
                if graph & (1 << bit) != 0 {
                    edges.push(j as u16);
                }
            }
            offsets[i + 1] = edges.len() as u16;
        }
        (offsets, edges)
    }

    fn neighbours(graph: u16, h: u16) -> u16 {
        (0..4)
            .filter(|i| h & (1 << i) != 0)
            .fold(0, |m, i| m | ((graph >> (i * 4)) & 15))
    }

    #[test]
    fn all_four_by_four_graphs_match_subset_oracle_with_both_searches() {
        let mut s = HkScratch::new();
        for graph in 0..=u16::MAX {
            let optimum = (0u16..16)
                .map(|h| h.count_ones() + 4 - neighbours(graph, h).count_ones())
                .max()
                .unwrap();
            let (offsets, edges) = csr(graph, false);
            let adj = SparseAdjacencyRef {
                offsets: &offsets,
                edges: &edges,
            };
            let (to, te) = csr(graph, true);
            s.transpose_offsets.clear();
            s.transpose_offsets.extend_from_slice(&to);
            s.transpose_edges.clear();
            s.transpose_edges.extend_from_slice(&te);
            for warm in [false, true] {
                if warm {
                    maximum_matching(&adj, 4, &mut s);
                } else {
                    initialize_matching(&adj, 4, &mut s);
                    initialize_search(&mut s);
                    augment_until_complete(&adj, &mut s);
                    collect_independent_set_marks(&adj, &mut s);
                }
                let h = (0..4).fold(0u16, |mask, i| mask | (u16::from(s.reachable_left[i]) << i));
                let v = (0..4).fold(0u16, |mask, i| {
                    mask | (u16::from(!s.reachable_right[i]) << i)
                });
                assert_eq!(neighbours(graph, h) & v, 0, "graph={graph:#x}");
                assert_eq!(h.count_ones() + v.count_ones(), optimum, "graph={graph:#x}");
            }
        }
    }

    verus! {

#[test]
fn budget_exit_during_flip_preserves_matching() {
    // 五边交替路只翻转最后一对，然后由分层阶段接续。
    let adj = SparseAdjacencyRef { offsets: &[0, 1, 3, 5], edges: &[0, 0, 1, 1, 2] };
    let mut s = HkScratch::new();
    s.transpose_offsets.extend_from_slice(&[0, 2, 4, 5]);
    s.transpose_edges.extend_from_slice(&[0, 1, 1, 2, 2]);
    s.pair_left.extend_from_slice(&[u16::MAX, 0, 1]);
    s.pair_right.extend_from_slice(&[1, 2, u16::MAX]);
    let mut parent = [0u16;1953];
    parent[1] = 1;
    parent[2] = 2;
    let mut fuel = 1;
    flip(
        Ghost((adj.offsets@, adj.edges@)),
        s.pair_left.as_mut_slice(),
        s.pair_right.as_mut_slice(),
        &[1u8;1953],
        &parent,
        1,
        2,
        &mut fuel,
    );
    assert_eq!(s.pair_left.as_slice(), &[u16::MAX,0,2]);
    assert_eq!(s.pair_right.as_slice(), &[1,u16::MAX,2]);
    initialize_search(&mut s);
    augment_until_complete(&adj, &mut s);
    assert_eq!(s.pair_left.as_slice(), &[0,1,2]);
    assert_eq!(s.pair_right.as_slice(), &[0,1,2]);
}

} // verus!
    #[test]
    fn layered_search_keeps_completed_augmentations() {
        let mut s = HkScratch::new();
        let (offsets, edges) = csr(0x4c13, false);
        let adj = SparseAdjacencyRef {
            offsets: &offsets,
            edges: &edges,
        };
        let (to, te) = csr(0x4c13, true);
        s.transpose_offsets.extend_from_slice(&to);
        s.transpose_edges.extend_from_slice(&te);
        // 第一条三边路径已提交，第二条仍待搜索。
        s.pair_left.extend_from_slice(&[1, 0, 2, u16::MAX]);
        s.pair_right.extend_from_slice(&[1, 0, 2, u16::MAX]);
        initialize_search(&mut s);
        augment_until_complete(&adj, &mut s);
        for i in 0..4 {
            assert_eq!(s.pair_right[usize::from(s.pair_left[i])], i as u16);
        }
    }

    #[test]
    fn endpoints_crossings_and_reuse() {
        let mut s = MatchingScratch::new();
        let h = [2, 3, 4].map(|y| ValuedChord::on_axis::<true>(y, 2, 4, 1));
        let mut v = [1, 2, 4].map(|x| ValuedChord::on_axis::<false>(x, 2, 4, 1));
        s.select_maximum_independent_set(&h, &v);
        assert_eq!(
            s.selected_horizontal().len() + s.selected_vertical().len(),
            4
        );
        assert_eq!(s.selected_vertical()[0], 0);
        let h = [ValuedChord::on_axis::<true>(3, 2, 6, 1)];
        v[1] = ValuedChord::on_axis::<false>(3, 1, 5, 1);
        s.select_maximum_independent_set(&h, &v);
        assert!(s.selected_horizontal().is_empty());
        assert_eq!(s.selected_vertical(), &[0, 1, 2]);
    }
}
