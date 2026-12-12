//! 单向 CSR 上的贪心匹配和共享标记增广。只在需要收尾时才构造反向邻接。
use super::matching::{ChordBuffer, SparseAdjacencyRef};
#[cfg(verus_only)]
use super::{
    hk::{cover_proof::saturated, parents},
    matching::proof::*,
};
use vstd::prelude::*;

verus! {

/// 从最后一行向前消去。优先选择尚未处理的邻居较少的列。
/// 分数只影响候选次序，真正配对前检查两端是否自由。
#[inline]
fn seed(
    adj: &SparseAdjacencyRef<'_>,
    left: &mut [u16],
    right: &mut [u16],
    roots: &mut ChordBuffer<u16>,
)
    requires
        adjacency_valid(adj, old(right)@.len()),
        matching_valid(adj.offsets@, adj.edges@, old(left)@, old(right)@),
        old(roots).valid(),
        forall|i: int| 0 <= i < old(left)@.len() ==> #[trigger] old(left)@[i] == u16::MAX,
    ensures
        matching_valid(adj.offsets@, adj.edges@, final(left)@, final(right)@),
        final(roots).valid(),
        final(left)@.len() == old(left)@.len(),
        final(right)@.len() == old(right)@.len(),
        candidates(adj.offsets@, final(left)@, final(roots)@, 0),
{
    broadcast use vstd::seq_lib::group_seq_properties;

    let mut degree = [0u16;1953];
    let mut k = 0;
    while k < adj.edges.len()
        invariant
            adjacency_valid(adj, old(right)@.len()),
            k <= adj.edges@.len(),
        decreases adj.edges@.len() - k,
    {
        let j = adj.edges[k] as usize;
        degree[j] = degree[j].wrapping_add(1);
        k += 1;
    }
    roots.clear();
    let mut i = left.len();
    while i > 0
        invariant
            matching_valid(adj.offsets@, adj.edges@, left@, right@),
            adjacency_valid(adj, right@.len()),
            left@.len() == old(left)@.len(),
            right@.len() == old(right)@.len(),
            i <= left@.len(),
            roots.valid(),
            roots@.len() + i <= left@.len(),
            candidates(adj.offsets@, left@, roots@, i as int),
            forall|p: int| 0 <= p < i ==> #[trigger] left@[p] == u16::MAX,
        decreases i,
    {
        i -= 1;
        let mut k = adj.offsets[i] as usize;
        let end = adj.offsets[i + 1] as usize;
        proof {
            row_bounds(adj.offsets@, adj.edges@.len(), i as int);
        }
        if k == end {
            continue;
        }
        let mut best = 4096u16;
        let mut y = u16::MAX;
        while k < end
            invariant
                adjacency_valid(adj, right@.len()),
                i < left@.len(),
                adj.offsets@.len() == left@.len() + 1,
                adj.offsets@[i as int] <= k <= end == adj.offsets@[i as int + 1],
                end <= adj.edges@.len(),
                y == u16::MAX || y < right@.len() && edge_in(
                    adj.offsets@,
                    adj.edges@,
                    i as int,
                    y as int,
                ),
            decreases end - k,
        {
            let x = adj.edges[k];
            let d = degree[x as usize];
            degree[x as usize] = d.wrapping_sub(1);
            if d < best {
                proof {
                    edge_at(adj.offsets@, adj.edges@, i as int, k as int);
                }
                y = x;
                best = d;
            }
            k += 1;
        }
        if y != u16::MAX && right[y as usize] == u16::MAX {
            super::matching::match_free(adj, i, y as usize, left, right);
            degree[y as usize] = u16::MAX;
        } else {
            let ghost prev = roots@;
            roots.push(i as u16);
            proof {
                assert(roots@[prev.len() as int] == i);
                assert(roots@.contains(i as u16));
                assert forall|j: int|
                    i <= j < left@.len() && #[trigger] left@[j] == u16::MAX && adj.offsets@[j]
                        != adj.offsets@[j + 1] implies roots@.contains(j as u16) by {
                    if j != i {
                        assert(prev.contains(j as u16));
                        let k = choose|k: int| 0 <= k < prev.len() && prev[k] == j;
                        assert(roots@[k] == j);
                    }
                }
            }
        }
    }
}

spec fn candidates(o: Seq<u16>, l: Seq<u16>, roots: Seq<u16>, start: int) -> bool {
    (forall|p: int| 0 <= p < roots.len() ==> #[trigger] roots[p] < l.len()) && forall|i: int|
        start <= i < l.len() && #[trigger] l[i] == u16::MAX && o[i] != o[i + 1] ==> roots.contains(
            i as u16,
        )
}

// 已扫描行的所有邻点都带本轮标记。
spec fn closed(o: Seq<u16>, e: Seq<u16>, seen: Seq<u8>, stamp: u8, i: int) -> bool {
    forall|k: int| o[i] <= k < o[i + 1] ==> seen[#[trigger] e[k] as int] == stamp
}

// 每个访问到的列与一个必选行配对。因此任何达到匹配上界的独立集都不能选这列。
spec fn forced(
    o: Seq<u16>,
    e: Seq<u16>,
    l: Seq<u16>,
    r: Seq<u16>,
    seen: Seq<u8>,
    stamp: u8,
) -> bool {
    forall|a: Set<int>, b: Set<int>| #[trigger]
        saturated(l, r, a, b) && (forall|i: int, j: int| #[trigger]
            edge_in(o, e, i, j) ==> !(a.contains(i) && b.contains(j))) ==> forall|j: int|
            0 <= j < r.len() && #[trigger] seen[j] == stamp ==> !b.contains(j)
}

spec fn frontier(
    o: Seq<u16>,
    e: Seq<u16>,
    r: Seq<u16>,
    seen: Seq<u8>,
    stamp: u8,
    stack: Seq<u16>,
    n: int,
    current: int,
) -> bool {
    forall|j: int|
        0 <= j < r.len() && #[trigger] seen[j] == stamp ==> r[j] != u16::MAX && (r[j] == current
            || stack.take(n).contains(r[j]) || closed(o, e, seen, stamp, r[j] as int))
}

spec fn complete(
    o: Seq<u16>,
    e: Seq<u16>,
    l: Seq<u16>,
    r: Seq<u16>,
    seen: Seq<u8>,
    stamp: u8,
) -> bool {
    forced(o, e, l, r, seen, stamp) && forall|j: int|
        0 <= j < r.len() && #[trigger] seen[j] == stamp ==> r[j] != u16::MAX && closed(
            o,
            e,
            seen,
            stamp,
            r[j] as int,
        )
}

proof fn force_neighbor(
    o: Seq<u16>,
    e: Seq<u16>,
    l: Seq<u16>,
    r: Seq<u16>,
    seen: Seq<u8>,
    stamp: u8,
    i: int,
    j: int,
)
    requires
        matching_valid(o, e, l, r),
        forced(o, e, l, r, seen, stamp),
        0 <= i < l.len(),
        0 <= j < r.len(),
        edge_in(o, e, i, j),
        l[i] == u16::MAX || seen[l[i] as int] == stamp,
    ensures
        forced(o, e, l, r, seen.update(j, stamp), stamp),
{
    let after = seen.update(j, stamp);
    assert forall|a: Set<int>, b: Set<int>| #[trigger]
        saturated(l, r, a, b) && (forall|x: int, y: int| #[trigger]
            edge_in(o, e, x, y) ==> !(a.contains(x) && b.contains(y))) implies forall|k: int|
        0 <= k < r.len() && #[trigger] after[k] == stamp ==> !b.contains(k) by {
        if l[i] != u16::MAX {
            assert(!b.contains(l[i] as int));
        }
        assert(a.contains(i));
        assert(!b.contains(j));
    }
}

proof fn still_closed(o: Seq<u16>, e: Seq<u16>, seen: Seq<u8>, after: Seq<u8>, stamp: u8, i: int)
    requires
        0 <= i < o.len() - 1,
        rows_valid(o, e.len()),
        closed(o, e, seen, stamp, i),
        forall|j: int| 0 <= j < e.len() ==> #[trigger] e[j] < seen.len(),
        forall|j: int| 0 <= j < seen.len() && #[trigger] seen[j] == stamp ==> after[j] == stamp,
    ensures
        closed(o, e, after, stamp, i),
{
    row_bounds(o, e.len(), i);
}

// 返回空闲列或无路。预算用尽时返回哨兵，放弃标记，保留合法配对。
#[allow(clippy::too_many_arguments,reason="匹配只读，父指针和访问标记由本轮独占，搜索栈跨根复用")]
#[inline]
fn explore(
    adj: &SparseAdjacencyRef<'_>,
    _l: &[u16],
    r: &[u16],
    root: usize,
    seen: &mut [u8; 1953],
    parent: &mut [u16; 1953],
    stamp: u8,
    stack: &mut [u16; 1953],
    fuel: &mut usize,
    Ghost(clean): Ghost<bool>,
) -> (result: Option<u16>)
    requires
        matching_valid(adj.offsets@, adj.edges@, _l@, r@),
        adjacency_valid(adj, r@.len()),
        root < _l@.len(),
        _l@[root as int] == u16::MAX,
        parents(adj.offsets@, adj.edges@, old(seen)@, old(parent)@, stamp, r@.len()),
        forall|j: int| 0 <= j < 1953 ==> #[trigger] old(seen)@[j] <= stamp,
        clean ==> complete(adj.offsets@, adj.edges@, _l@, r@, old(seen)@, stamp),
    ensures
        parents(adj.offsets@, adj.edges@, final(seen)@, final(parent)@, stamp, r@.len()),
        forall|j: int|
            0 <= j < 1953 ==> #[trigger] final(seen)@[j] <= stamp && (old(seen)@[j] == stamp
                ==> final(seen)@[j] == stamp),
        result is Some && result->Some_0 != u16::MAX ==> result->Some_0 < r@.len()
            && r@[result->Some_0 as int] == u16::MAX,
        result is None && clean ==> complete(adj.offsets@, adj.edges@, _l@, r@, final(seen)@, stamp)
            && closed(adj.offsets@, adj.edges@, final(seen)@, stamp, root as int),
{
    broadcast use vstd::seq_lib::group_seq_properties;

    let ghost o = adj.offsets@;
    let ghost e = adj.edges@;
    let mut i = root;
    let mut n = 0usize;
    loop
        invariant
            o == adj.offsets@,
            e == adj.edges@,
            matching_valid(o, e, _l@, r@),
            adjacency_valid(adj, r@.len()),
            root < _l@.len(),
            _l@[root as int] == u16::MAX,
            i < _l@.len(),
            parents(o, e, seen@, parent@, stamp, r@.len()),
            forall|j: int|
                0 <= j < 1953 ==> #[trigger] seen@[j] <= stamp && (old(seen)@[j] == stamp
                    ==> seen@[j] == stamp),
            n <= 1953,
            forall|p: int|
                0 <= p < n ==> #[trigger] stack@[p] < _l@.len() && _l@[stack@[p] as int] != u16::MAX
                    && seen@[_l@[stack@[p] as int] as int] == stamp,
            clean ==> forced(o, e, _l@, r@, seen@, stamp) && frontier(
                o,
                e,
                r@,
                seen@,
                stamp,
                stack@,
                n as int,
                i as int,
            ),
            clean && root != i ==> closed(o, e, seen@, stamp, root as int),
            i == root || _l@[i as int] != u16::MAX && seen@[_l@[i as int] as int] == stamp,
        decreases *fuel,
    {
        if *fuel == 0 {
            return Some(u16::MAX);
        }
        *fuel -= 1;
        let mut k = adj.offsets[i] as usize;
        let end = adj.offsets[i + 1] as usize;
        proof {
            row_bounds(o, e.len(), i as int);
        }
        while k < end
            invariant
                o == adj.offsets@,
                e == adj.edges@,
                matching_valid(o, e, _l@, r@),
                adjacency_valid(adj, r@.len()),
                root < _l@.len(),
                _l@[root as int] == u16::MAX,
                i < _l@.len(),
                parents(o, e, seen@, parent@, stamp, r@.len()),
                forall|j: int|
                    0 <= j < 1953 ==> #[trigger] seen@[j] <= stamp && (old(seen)@[j] == stamp
                        ==> seen@[j] == stamp),
                n <= 1953,
                forall|p: int|
                    0 <= p < n ==> #[trigger] stack@[p] < _l@.len() && _l@[stack@[p] as int]
                        != u16::MAX && seen@[_l@[stack@[p] as int] as int] == stamp,
                clean ==> forced(o, e, _l@, r@, seen@, stamp) && frontier(
                    o,
                    e,
                    r@,
                    seen@,
                    stamp,
                    stack@,
                    n as int,
                    i as int,
                ),
                clean && root != i ==> closed(o, e, seen@, stamp, root as int),
                i == root || _l@[i as int] != u16::MAX && seen@[_l@[i as int] as int] == stamp,
                o[i as int] <= k <= end == o[i as int + 1] <= e.len(),
                forall|p: int| o[i as int] <= p < k ==> seen@[#[trigger] e[p] as int] == stamp,
            decreases end - k,
        {
            let y = adj.edges[k] as usize;
            proof {
                edge_at(o, e, i as int, k as int);
            }
            k += 1;
            if seen[y] == stamp {
                continue;
            }
            let ghost prior = seen@;
            let ghost prev = stack@;
            seen[y] = stamp;
            parent[y] = i as u16;
            let x = r[y];
            if x == u16::MAX {
                return Some(y as u16);
            }
            if n == 1953 {
                return Some(u16::MAX);
            }
            stack[n] = x;
            proof {
                assert(_l@[x as int] == y);
                assert(stack@.take(n as int + 1) =~= prev.take(n as int).push(x));
                if clean {
                    force_neighbor(o, e, _l@, r@, prior, stamp, i as int, y as int);
                    if i != root {
                        still_closed(o, e, prior, seen@, stamp, root as int);
                    }
                    assert forall|j: int|
                        0 <= j < r@.len() && #[trigger] seen@[j] == stamp implies r@[j] != u16::MAX
                        && (r@[j] == i || stack@.take(n as int + 1).contains(r@[j]) || closed(
                        o,
                        e,
                        seen@,
                        stamp,
                        r@[j] as int,
                    )) by {
                        if j == y {
                            assert(stack@.take(n as int + 1)[n as int] == x);
                        } else if closed(o, e, prior, stamp, r@[j] as int) {
                            still_closed(o, e, prior, seen@, stamp, r@[j] as int);
                        } else if r@[j] != i {
                            assert(prior[j] == stamp);
                            assert(prev.take(n as int).contains(r@[j]));
                            let p = choose|p: int| 0 <= p < n && prev.take(n as int)[p] == r@[j];
                            assert(stack@.take(n as int + 1)[p] == r@[j]);
                        }
                    }
                }
            }
            n += 1;
        }
        proof {
            assert(closed(o, e, seen@, stamp, i as int));
        }
        if n == 0 {
            proof {
                assert(stack@.take(0) == Seq::<u16>::empty());
            }
            return None;
        }
        n -= 1;
        proof {
            assert(stack@.take(n as int + 1) =~= stack@.take(n as int).push(stack@[n as int]));
        }
        i = stack[n] as usize;
    }
}

pub(super) open spec fn forced_choice(
    o: Seq<u16>,
    e: Seq<u16>,
    l: Seq<u16>,
    r: Seq<u16>,
    excluded: Seq<bool>,
) -> bool {
    forall|a: Set<int>, b: Set<int>| #[trigger]
        saturated(l, r, a, b) && (forall|i: int, j: int| #[trigger]
            edge_in(o, e, i, j) ==> !(a.contains(i) && b.contains(j))) ==> forall|j: int|
            0 <= j < r.len() && #[trigger] excluded[j] ==> !b.contains(j)
}

spec fn columns(seen: Seq<u8>, stamp: u8, n: nat) -> Seq<bool> {
    Seq::new(n, |i: int| seen[i] == stamp)
}

spec fn rows(l: Seq<u16>, seen: Seq<u8>, stamp: u8) -> Seq<bool> {
    Seq::new(l.len(), |i: int| l[i] == u16::MAX || seen[l[i] as int] == stamp)
}

proof fn certify(
    adj: &SparseAdjacencyRef,
    l: Seq<u16>,
    r: Seq<u16>,
    seen: Seq<u8>,
    stamp: u8,
    roots: Seq<u16>,
)
    requires
        matching_valid(adj.offsets@, adj.edges@, l, r),
        adjacency_valid(adj, r.len()),
        candidates(adj.offsets@, l, roots, 0),
        complete(adj.offsets@, adj.edges@, l, r, seen, stamp),
        seen.len() == 1953,
        forall|p: int|
            0 <= p < roots.len() && l[#[trigger] roots[p] as int] == u16::MAX ==> closed(
                adj.offsets@,
                adj.edges@,
                seen,
                stamp,
                roots[p] as int,
            ),
    ensures
        marks_certificate(
            adj.offsets@,
            adj.edges@,
            l,
            r,
            rows(l, seen, stamp),
            columns(seen, stamp, r.len()),
        ),
        forced_choice(adj.offsets@, adj.edges@, l, r, columns(seen, stamp, r.len())),
{
    let o = adj.offsets@;
    let e = adj.edges@;
    let a = rows(l, seen, stamp);
    let b = columns(seen, stamp, r.len());
    assert forall|i: int, j: int| #[trigger] edge_in(o, e, i, j) implies !(a[i] && !b[j]) by {
        let segment = e.subrange(o[i] as int, o[i + 1] as int);
        let pos = choose|p: int| 0 <= p < segment.len() && segment[p] == j as u16;
        let k = o[i] + pos;
        row_bounds(o, e.len(), i);
        assert(e[k] == j);
        if a[i] {
            if l[i] == u16::MAX {
                assert(roots.contains(i as u16));
                let p = choose|p: int| 0 <= p < roots.len() && roots[p] == i as u16;
                assert(closed(o, e, seen, stamp, roots[p] as int));
            } else {
                assert(r[l[i] as int] == i);
            }
            assert(closed(o, e, seen, stamp, i));
            assert(seen[e[k] as int] == stamp);
        }
    }
    assert forall|x: Set<int>, y: Set<int>| #[trigger]
        saturated(l, r, x, y) && (forall|i: int, j: int| #[trigger]
            edge_in(o, e, i, j) ==> !(x.contains(i) && y.contains(j))) implies forall|j: int|
        0 <= j < r.len() && #[trigger] b[j] ==> !y.contains(j) by {
        assert forall|j: int| 0 <= j < r.len() && #[trigger] b[j] implies !y.contains(j) by {
            assert(seen[j] == stamp);
        }
    }
}

#[inline]
fn collect(
    l: &[u16],
    r: &[u16],
    seen: &[u8; 1953],
    stamp: u8,
    x: &mut ChordBuffer<u16>,
    y: &mut ChordBuffer<u16>,
)
    requires
        old(x).valid(),
        old(y).valid(),
        old(x)@.len() == 0,
        old(y)@.len() == 0,
        l@.len() <= 1953,
        r@.len() <= 1953,
        forall|i: int| 0 <= i < l@.len() ==> #[trigger] l@[i] == u16::MAX || l@[i] < 1953,
    ensures
        final(x).valid(),
        final(y).valid(),
        final(x)@ == flag_ids(rows(l@, seen@, stamp), true, l@.len() as int),
        final(y)@ == flag_ids(columns(seen@, stamp, r@.len()), false, r@.len() as int),
{
    let mut i = 0;
    while i < l.len()
        invariant
            x.valid(),
            x@.len() <= i <= l@.len() <= 1953,
            x@ == flag_ids(rows(l@, seen@, stamp), true, i as int),
            forall|p: int| 0 <= p < l@.len() ==> #[trigger] l@[p] == u16::MAX || l@[p] < 1953,
        decreases l@.len() - i,
    {
        proof {
            flag_step(rows(l@, seen@, stamp), true, i as int);
        }
        x.push_if(i as u16, l[i] == u16::MAX || seen[l[i] as usize] == stamp);
        i += 1;
    }
    let mut j = 0;
    while j < r.len()
        invariant
            y.valid(),
            y@.len() <= j <= r@.len() <= 1953,
            y@ == flag_ids(columns(seen@, stamp, r@.len()), false, j as int),
        decreases r@.len() - j,
    {
        proof {
            flag_step(columns(seen@, stamp, r@.len()), false, j as int);
        }
        y.push_if(j as u16, seen[j] != stamp);
        j += 1;
    }
}

pub(super) open spec fn solved(
    o: Seq<u16>,
    e: Seq<u16>,
    l: Seq<u16>,
    r: Seq<u16>,
    x: Seq<u16>,
    y: Seq<u16>,
) -> bool {
    exists|a: Seq<bool>, b: Seq<bool>| #[trigger]
        marks_certificate(o, e, l, r, a, b) && forced_choice(o, e, l, r, b) && x == flag_ids(
            a,
            true,
            a.len() as int,
        ) && y == flag_ids(b, false, b.len() as int)
}

/// 同轮自由行共用列标记。仅当整轮无改配时，访问闭包才是当前匹配的证书。
/// 若预算耗尽则交还合法匹配，输出仍为空。
pub(super) fn solve(
    adj: &SparseAdjacencyRef<'_>,
    l: &mut [u16],
    r: &mut [u16],
    roots: &mut ChordBuffer<u16>,
    x: &mut ChordBuffer<u16>,
    y: &mut ChordBuffer<u16>,
) -> (success: bool)
    requires
        adjacency_valid(adj, old(r)@.len()),
        matching_valid(adj.offsets@, adj.edges@, old(l)@, old(r)@),
        old(roots).valid(),
        old(x).valid(),
        old(y).valid(),
        old(x)@.len() == 0,
        old(y)@.len() == 0,
        forall|i: int| 0 <= i < old(l)@.len() ==> #[trigger] old(l)@[i] == u16::MAX,
    ensures
        matching_valid(adj.offsets@, adj.edges@, final(l)@, final(r)@),
        final(l)@.len() == old(l)@.len(),
        final(r)@.len() == old(r)@.len(),
        final(roots).valid(),
        final(x).valid(),
        final(y).valid(),
        success ==> solved(adj.offsets@, adj.edges@, final(l)@, final(r)@, final(x)@, final(y)@),
        !success ==> final(x)@.len() == 0 && final(y)@.len() == 0,
{
    seed(adj, l, r, roots);
    let mut seen = [0u8;1953];
    let mut parent = [0u16;1953];
    let mut stack = [0u16;1953];
    let mut stamp = 0u8;
    let ghost o = adj.offsets@;
    let ghost e = adj.edges@;
    while stamp < 48
        invariant
            x.valid(),
            y.valid(),
            x@.len() == 0,
            y@.len() == 0,
            o == adj.offsets@,
            e == adj.edges@,
            matching_valid(o, e, l@, r@),
            adjacency_valid(adj, r@.len()),
            l@.len() == old(l)@.len(),
            r@.len() == old(r)@.len(),
            roots.valid(),
            candidates(o, l@, roots@, 0),
            forall|j: int| 0 <= j < 1953 ==> #[trigger] seen@[j] <= stamp,
        decreases 48 - stamp,
    {
        stamp += 1;
        let mut p = 0;
        let mut fuel = 3906usize;
        let mut changed = false;
        while p < roots.len()
            invariant
                x.valid(),
                y.valid(),
                x@.len() == 0,
                y@.len() == 0,
                o == adj.offsets@,
                e == adj.edges@,
                matching_valid(o, e, l@, r@),
                adjacency_valid(adj, r@.len()),
                l@.len() == old(l)@.len(),
                r@.len() == old(r)@.len(),
                p <= roots@.len(),
                roots.valid(),
                candidates(o, l@, roots@, 0),
                forall|j: int| 0 <= j < 1953 ==> #[trigger] seen@[j] <= stamp,
                parents(o, e, seen@, parent@, stamp, r@.len()),
                !changed ==> complete(o, e, l@, r@, seen@, stamp),
                !changed ==> forall|q: int|
                    0 <= q < p && l@[#[trigger] roots@[q] as int] == u16::MAX ==> closed(
                        o,
                        e,
                        seen@,
                        stamp,
                        roots@[q] as int,
                    ),
            decreases roots@.len() - p,
        {
            let root = roots.as_slice()[p] as usize;
            p += 1;
            if l[root] != u16::MAX {
                continue;
            }
            let ghost prior = seen@;
            if let Some(j) = explore(
                adj,
                l,
                r,
                root,
                &mut seen,
                &mut parent,
                stamp,
                &mut stack,
                &mut fuel,
                Ghost(!changed),
            ) {
                if j == u16::MAX {
                    return false;
                }
                super::hk::flip(Ghost((o, e)), l, r, &seen, &parent, stamp, j as usize, &mut fuel);
                changed = true;
            } else {
                proof {
                    if !changed {
                        assert forall|q: int|
                            0 <= q < p && l@[#[trigger] roots@[q] as int]
                                == u16::MAX implies closed(
                            o,
                            e,
                            seen@,
                            stamp,
                            roots@[q] as int,
                        ) by {
                            if q < p - 1 {
                                still_closed(o, e, prior, seen@, stamp, roots@[q] as int);
                            }
                        }
                    }
                }
            }
        }
        if !changed {
            proof {
                certify(adj, l@, r@, seen@, stamp, roots@);
            }
            collect(l, r, &seen, stamp, x, y);
            proof {
                assert(marks_certificate(
                    o,
                    e,
                    l@,
                    r@,
                    rows(l@, seen@, stamp),
                    columns(seen@, stamp, r@.len()),
                ));
            }
            return true;
        }
    }
    false
}

} // verus!
