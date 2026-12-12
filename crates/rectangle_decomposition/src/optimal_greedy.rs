//! 按动态剩余度数初始化匹配。
use crate::optimal::matching::SparseAdjacencyRef;
#[cfg(verus_only)]
use crate::optimal::matching::proof;
use vstd::prelude::*;
verus! {

// 两轴按本地编号查度数，栈中用右侧基址编码方向。
// 度数只指导贪心。每次匹配都从真实邻接中取自由邻居，穷尽预算后由增广阶段接续。
const BASE: usize = 1953;

type Hints = [u16; 3906];

#[inline]
fn seed_degrees(
    offsets: &[u16],
    base: usize,
    degree: &mut Hints,
    stack: &mut Hints,
    mut top: usize,
) -> (n: usize)
    requires
        0 < offsets@.len() <= 1954,
        base == 0 || base == 1953,
        top <= base,
    ensures
        n <= base + 1953,
{
    let mut i = 0;
    while i + 1 < offsets.len()
        invariant
            i < offsets@.len() <= 1954,
            base == 0 || base == 1953,
            top <= base + i,
        decreases offsets@.len() - i,
    {
        let d = offsets[i + 1].wrapping_sub(offsets[i]);
        degree[base + i] = d;
        stack[top] = (base + i) as u16;
        if d == 1 {
            top += 1;
        }
        i += 1;
    }
    top
}

#[inline]
fn remove_edges(
    adj: &SparseAdjacencyRef<'_>,
    i: usize,
    other: usize,
    degree: &mut Hints,
    stack: &mut Hints,
    mut top: usize,
) -> (n: usize)
    requires
        proof::adjacency_valid(adj, 1953),
        i + 1 < adj.offsets@.len(),
        other == 0 || other == 1953,
        top <= 3906,
    ensures
        n <= 3906,
{
    let mut k = usize::from(adj.offsets[i]);
    let end = usize::from(adj.offsets[i + 1]);
    proof {
        proof::row_bounds(adj.offsets@, adj.edges@.len(), i as int);
    }
    while k < end
        invariant
            proof::adjacency_valid(adj, 1953),
            k <= end <= adj.edges@.len(),
            top <= 3906,
            other == 0 || other == 1953,
        decreases end - k,
    {
        let index = other + usize::from(adj.edges[k]);
        let d = degree[index].wrapping_sub(1);
        degree[index] = d;
        if d == 1 && top < 3906 {
            stack[top] = index as u16;
            top += 1;
        }
        k += 1;
    }
    top
}

#[inline]
fn pick(adj: &SparseAdjacencyRef<'_>, i: usize, other: usize, degree: &Hints) -> (result: Option<
    usize,
>)
    requires
        proof::adjacency_valid(adj, 1953),
        i + 1 < adj.offsets@.len(),
        other == 0 || other == 1953,
    ensures
        result is Some ==> adj.offsets@[i as int] <= result->Some_0 < adj.offsets@[i as int + 1],
{
    let mut k = usize::from(adj.offsets[i]);
    let end = usize::from(adj.offsets[i + 1]);
    proof {
        proof::row_bounds(adj.offsets@, adj.edges@.len(), i as int);
    }
    let mut selected = None;
    let mut best = 3970u16;
    while k < end
        invariant
            proof::adjacency_valid(adj, 1953),
            adj.offsets@[i as int] <= k <= end == adj.offsets@[i as int + 1],
            end <= adj.edges@.len(),
            other == 0 || other == 1953,
            selected is Some ==> adj.offsets@[i as int] <= selected->Some_0 < end,
        decreases end - k,
    {
        let d = degree[other + usize::from(adj.edges[k])];
        if d != 0 && d < best {
            best = d;
            selected = Some(k);
            if d <= 2 {
                break;
            }
        }
        k += 1;
    }
    selected
}

pub(super) fn greedy_pairs(
    adj: &SparseAdjacencyRef<'_>,
    rev: &SparseAdjacencyRef<'_>,
    left: &mut [u16],
    right: &mut [u16],
)
    requires
        proof::matching_valid(adj.offsets@, adj.edges@, old(left)@, old(right)@),
        proof::adjacency_valid(adj, old(right)@.len()),
        proof::transposed(adj.offsets@, adj.edges@, rev.offsets@, rev.edges@, old(right)@.len()),
    ensures
        proof::matching_valid(adj.offsets@, adj.edges@, final(left)@, final(right)@),
        final(right)@.len() == old(right)@.len(),
        final(left)@.len() == old(left)@.len(),
{
    proof {
        assert forall|e: int| 0 <= e < rev.edges@.len() implies #[trigger] rev.edges@[e] < 1953 by {
            proof::reverse_from_transpose(
                adj.offsets@,
                adj.edges@,
                old(left)@,
                old(right)@,
                rev.offsets@,
                rev.edges@,
            );
        }
        assert(proof::adjacency_valid(rev, 1953));
        assert(proof::adjacency_valid(adj, 1953));
    }
    let mut degree = [0u16;3906];
    let mut stack = [0u16;3906];
    let top = seed_degrees(adj.offsets, 0, &mut degree, &mut stack, 0);
    let mut top = seed_degrees(rev.offsets, BASE, &mut degree, &mut stack, top);
    let mut next = 0;
    let mut fuel = 3906usize;
    while top != 0 || next < right.len()
        invariant
            proof::matching_valid(adj.offsets@, adj.edges@, left@, right@),
            proof::adjacency_valid(adj, right@.len()),
            proof::adjacency_valid(adj, 1953),
            proof::adjacency_valid(rev, 1953),
            proof::transposed(adj.offsets@, adj.edges@, rev.offsets@, rev.edges@, right@.len()),
            right@.len() == old(right)@.len(),
            left@.len() == old(left)@.len(),
            top <= 3906,
            next <= right@.len(),
        decreases fuel + right@.len() - next,
    {
        let id = if top > 0 {
            if fuel == 0 {
                return;
            }
            fuel -= 1;
            top -= 1;
            usize::from(stack[top])
        } else {
            next += 1;
            BASE + next - 1
        };
        let (x, y) = if id < BASE {
            if id >= left.len() || left[id] != u16::MAX {
                continue;
            }
            let Some(e) = pick(adj, id, BASE, &degree) else {
                continue;
            };
            proof {
                proof::edge_at(adj.offsets@, adj.edges@, id as int, e as int);
            }
            (id, usize::from(adj.edges[e]))
        } else {
            let y = id - BASE;
            if y >= right.len() || right[y] != u16::MAX {
                continue;
            }
            let Some(e) = pick(rev, y, 0, &degree) else {
                continue;
            };
            proof {
                proof::transpose_at(
                    adj.offsets@,
                    adj.edges@,
                    rev.offsets@,
                    rev.edges@,
                    right@.len(),
                    y as int,
                    e as int,
                );
            }
            (usize::from(rev.edges[e]), y)
        };
        if left[x] != u16::MAX || right[y] != u16::MAX {
            continue;
        }
        crate::optimal::matching::match_free(adj, x, y, left, right);
        let one = degree[id] == 1;
        degree[x] = 0;
        degree[BASE + y] = 0;
        if !one || id != x {
            top = remove_edges(adj, x, BASE, &mut degree, &mut stack, top);
        }
        if !one || id == x {
            top = remove_edges(rev, y, 0, &mut degree, &mut stack, top);
        }
    }
}

} // verus!
