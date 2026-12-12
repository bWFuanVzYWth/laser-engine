//! 从最终可达标记恢复独立集，并证明匹配与覆盖的对偶界。
use vstd::prelude::*;

verus! {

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

    use vstd::prelude::*;

    verus! {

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
