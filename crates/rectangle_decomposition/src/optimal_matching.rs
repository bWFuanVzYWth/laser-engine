//! 稀疏 chord 匹配后端。
//!
//! 先检查端点计数上界，再按需构造单向或双向冲突图，取规范最大独立集。
use crate::optimal::fixed::FixedVec;
use crate::optimal::types::ValuedChord;

use crate::optimal::copy;
use vstd::prelude::*;

// 图的固定容量同时约束 CSR 末尾 offset、扫描游标和 DFS 顶点编号。
const _: () = assert!(IMAGE64_MAX_CONFLICT_EDGES < 65_535);
const _: () = assert!(IMAGE64_MAX_CHORDS < 65_535);
const _: () = assert!(core::mem::size_of::<DfsFrame>() == 4);

verus! {

pub const IMAGE64_AXIS_LIMIT: usize = 64;

#[verifier::nonlinear]
pub const IMAGE64_MAX_CONFLICT_EDGES: usize = (IMAGE64_AXIS_LIMIT - 1) * (IMAGE64_AXIS_LIMIT - 1);

/// 每条内部格线至多有 floor(63 / 2) 条端点互异的同向 chord。
/// 验证义务：每条 chord 占用至少两个互异内部端点，同线闭段互不相交，故每向至多 1953 条。
pub const IMAGE64_MAX_CHORDS: usize = (IMAGE64_AXIS_LIMIT - 1) * ((IMAGE64_AXIS_LIMIT - 1) / 2);

pub(super) const OFFSET_COUNT: usize = IMAGE64_MAX_CHORDS + 1;

pub type ChordBuffer<T> = FixedVec<T, IMAGE64_MAX_CHORDS>;

#[derive(Clone, Copy, Debug)]
pub struct SparseAdjacencyRef<'a> {
    pub(super) offsets: &'a [u16],
    pub(super) edges: &'a [u16],
}

/// Hopcroft-Karp 阶段的复用 scratch。
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub(super) struct DfsFrame {
    pub(super) left: u16,
    pub(super) next_edge: u16,
}

/// Hopcroft-Karp 阶段的复用 scratch。
#[derive(Clone, Debug)]
pub struct HkScratch {
    pub(super) pair_left: ChordBuffer<u16>,
    pub(super) pair_right: ChordBuffer<u16>,
    pub(super) right_distance: ChordBuffer<u16>,
    pub(super) queue: ChordBuffer<u16>,
    pub(super) unmatched_lefts: ChordBuffer<u16>,
    /// 最短层上的空闲左顶点，可重复；长度至多为冲突边数。
    pub(super) shortest_roots: FixedVec<u16, IMAGE64_MAX_CONFLICT_EDGES>,
    /// 搜索时保存本轮访问标记，结束后编码左侧选中、右侧排除状态。
    pub(super) reachable_left: ChordBuffer<bool>,
    pub(super) reachable_right: ChordBuffer<bool>,
    pub(super) transpose_offsets: FixedVec<u16, OFFSET_COUNT>,
    pub(super) transpose_edges: FixedVec<u16, IMAGE64_MAX_CONFLICT_EDGES>,
    pub(super) dfs_stack: ChordBuffer<DfsFrame>,
}

impl HkScratch {
    exec const EMPTY: Self = Self::new();

    pub(super) const fn new() -> (result: Self)
        ensures
            proof::buffers_valid(&result),
    {
        Self {
            pair_left: FixedVec::new(0),
            pair_right: FixedVec::new(0),
            right_distance: FixedVec::new(0),
            queue: FixedVec::new(0),
            unmatched_lefts: FixedVec::new(0),
            shortest_roots: FixedVec::new(0),
            reachable_left: FixedVec::new(false),
            reachable_right: FixedVec::new(false),
            transpose_offsets: FixedVec::new(0),
            transpose_edges: FixedVec::new(0),
            dfs_stack: FixedVec::new(DfsFrame { left: 0, next_edge: 0 }),
        }
    }
}

impl Default for HkScratch {
    fn default() -> Self {
        Self::EMPTY
    }
}

#[derive(Clone, Debug)]
pub struct MatchingScratch {
    pub(super) hk: HkScratch,
    offsets: FixedVec<u16, OFFSET_COUNT>,
    edges: FixedVec<u16, IMAGE64_MAX_CONFLICT_EDGES>,
    selected_horizontal: ChordBuffer<u16>,
    selected_vertical: ChordBuffer<u16>,
}

impl Default for MatchingScratch {
    fn default() -> Self {
        Self::EMPTY
    }
}

pub const UNMATCHED_U16: u16 = u16::MAX;

/// 连接一条边的两个空闲端点；其它配对逐项保留。
#[inline]
pub(super) fn match_free(
    _adjacency: &SparseAdjacencyRef<'_>,
    left: usize,
    right: usize,
    pair_left: &mut [u16],
    pair_right: &mut [u16],
)
    requires
        proof::matching_valid(
            _adjacency.offsets@,
            _adjacency.edges@,
            old(pair_left)@,
            old(pair_right)@,
        ),
        left < old(pair_left)@.len(),
        right < old(pair_right)@.len(),
        old(pair_left)@[left as int] == u16::MAX,
        old(pair_right)@[right as int] == u16::MAX,
        proof::edge_in(_adjacency.offsets@, _adjacency.edges@, left as int, right as int),
    ensures
        proof::matching_valid(
            _adjacency.offsets@,
            _adjacency.edges@,
            final(pair_left)@,
            final(pair_right)@,
        ),
        proof::matched_preserved(old(pair_left)@, final(pair_left)@),
        proof::matched_preserved(old(pair_right)@, final(pair_right)@),
        final(pair_left)@ == old(pair_left)@.update(left as int, right as u16),
        final(pair_right)@ == old(pair_right)@.update(right as int, left as u16),
        proof::matched_count(final(pair_left)@, final(pair_left)@.len() as int)
            == proof::matched_count(old(pair_left)@, old(pair_left)@.len() as int) + 1,
{
    *crate::optimal::get_mut(pair_left, left) = crate::optimal::u16_index(right);
    *crate::optimal::get_mut(pair_right, right) = crate::optimal::u16_index(left);
    proof {
        proof::free_matched(
            _adjacency.offsets@,
            _adjacency.edges@,
            old(pair_left)@,
            old(pair_right)@,
            left as int,
            right as int,
        );
    }
}

/// 反向提交显式栈中的简单增广路径；路径外的配对逐项保留。
#[inline]
pub(super) fn commit_path(
    adjacency: &SparseAdjacencyRef<'_>,
    stack: &[DfsFrame],
    terminal: usize,
    pair_left: &mut [u16],
    pair_right: &mut [u16],
)
    requires
        terminal < old(pair_right)@.len(),
        proof::path_links(
            adjacency.offsets@,
            adjacency.edges@,
            old(pair_left)@,
            old(pair_right)@,
            stack@,
            terminal as u16,
        ),
    ensures
        proof::matching_valid(
            adjacency.offsets@,
            adjacency.edges@,
            final(pair_left)@,
            final(pair_right)@,
        ),
        proof::path_state(
            old(pair_left)@,
            old(pair_right)@,
            final(pair_left)@,
            final(pair_right)@,
            adjacency.edges@,
            stack@,
            terminal as u16,
            0,
        ),
        proof::matched_preserved(old(pair_left)@, final(pair_left)@),
        proof::matched_preserved(old(pair_right)@, final(pair_right)@),
        proof::matched_count(final(pair_left)@, final(pair_left)@.len() as int)
            == proof::matched_count(old(pair_left)@, old(pair_left)@.len() as int) + 1,
{
    let terminal = crate::optimal::u16_index(terminal);
    proof {
        proof::complete_path_links(
            adjacency.offsets@,
            adjacency.edges@,
            old(pair_left)@,
            old(pair_right)@,
            stack@,
            terminal,
        );
        assert(proof::path_state(
            old(pair_left)@,
            old(pair_right)@,
            pair_left@,
            pair_right@,
            adjacency.edges@,
            stack@,
            terminal,
            stack@.len() as int,
        ));
    }
    let last = copy(stack, stack.len() - 1);
    proof {
        proof::path_advance(
            adjacency.offsets@,
            adjacency.edges@,
            old(pair_left)@,
            old(pair_right)@,
            pair_left@,
            pair_right@,
            stack@,
            terminal,
            stack@.len() as int - 1,
        );
    }
    *crate::optimal::get_mut(pair_left, usize::from(last.left)) = terminal;
    *crate::optimal::get_mut(pair_right, usize::from(terminal)) = last.left;
    let mut next = stack.len() - 1;
    while next > 0
        invariant
            proof::path_valid(
                adjacency.offsets@,
                adjacency.edges@,
                old(pair_left)@,
                old(pair_right)@,
                stack@,
                terminal,
            ),
            proof::path_state(
                old(pair_left)@,
                old(pair_right)@,
                pair_left@,
                pair_right@,
                adjacency.edges@,
                stack@,
                terminal,
                next as int,
            ),
            next < stack@.len(),
        decreases next,
    {
        next -= 1;
        let frame = copy(stack, next);
        let right = copy(adjacency.edges, usize::from(frame.next_edge - 1));
        proof {
            proof::path_advance(
                adjacency.offsets@,
                adjacency.edges@,
                old(pair_left)@,
                old(pair_right)@,
                pair_left@,
                pair_right@,
                stack@,
                terminal,
                next as int,
            );
        }
        *crate::optimal::get_mut(pair_left, usize::from(frame.left)) = right;
        *crate::optimal::get_mut(pair_right, usize::from(right)) = frame.left;
    }
    proof {
        proof::path_complete(
            adjacency.offsets@,
            adjacency.edges@,
            old(pair_left)@,
            old(pair_right)@,
            pair_left@,
            pair_right@,
            stack@,
            terminal,
        );
    }
}

impl MatchingScratch {
    exec const EMPTY: Self = Self::new();

    pub(crate) const fn new() -> (result: Self)
        ensures
            result.selection_ready(),
            result.selected_horizontal_view() == Seq::<u16>::empty(),
            result.selected_vertical_view() == Seq::<u16>::empty(),
    {
        Self {
            hk: HkScratch::new(),
            offsets: FixedVec::new(0),
            edges: FixedVec::new(0),
            selected_horizontal: FixedVec::new(0),
            selected_vertical: FixedVec::new(0),
        }
    }
}

impl MatchingScratch {
    /// 验证目标：输出 I 为冲突图顶点子集，编号有效且无重复，任意边不同时选中两端。
    /// 对所有独立集 J 有 `|J| <= |I|`，而不只是 I 无法再加点。
    /// 可用对偶证书证明：匹配 M 合法，`C = (H ∪ V) \ I` 覆盖每条边，且 `|C| = |M|`；
    /// 推出 `|I| = |H| + |V| - |M|` 为最大值。单侧为空或没有冲突边时应选中全部顶点。
    pub(crate) fn select_maximum_independent_set(
        &mut self,
        horizontal_edges: &[ValuedChord],
        vertical_edges: &[ValuedChord],
    )
        requires
            old(self).selection_ready(),
            crate::optimal::graph::proof::graph_chords_valid(horizontal_edges@, vertical_edges@),
        ensures
            final(self).selection_ready(),
            proof::maximum_selection(
                horizontal_edges@,
                vertical_edges@,
                final(self).selected_horizontal_view(),
                final(self).selected_vertical_view(),
            ),
            proof::canonical_selection(
                horizontal_edges@,
                vertical_edges@,
                final(self).selected_horizontal_view(),
                final(self).selected_vertical_view(),
            ),
            final(self).selected_horizontal_view().len() <= 1953,
            final(self).selected_vertical_view().len() <= 1953,
    {
        if horizontal_edges.is_empty() || vertical_edges.is_empty() {
            self.selected_horizontal.clear();
            self.selected_vertical.clear();
            select_full_independent_set(
                horizontal_edges.len(),
                vertical_edges.len(),
                &mut self.selected_horizontal,
                &mut self.selected_vertical,
            );
            proof {
                proof::unopposed(horizontal_edges@, vertical_edges@);
            }
            return;
        }
        use crate::optimal::graph::Sweep;
        let horizontal = Sweep::prepare::<false>(horizontal_edges);
        let vertical = Sweep::prepare::<true>(vertical_edges);
        if vertical.count::<true>(horizontal_edges, vertical_edges) < horizontal.count::<false>(
            vertical_edges,
            horizontal_edges,
        ) {
            self.solve::<true>(horizontal_edges, vertical_edges, &vertical);
        } else {
            self.solve::<false>(vertical_edges, horizontal_edges, &horizontal);
            proof {
                proof::vertical_first(
                    horizontal_edges@,
                    vertical_edges@,
                    self.selected_horizontal@,
                    self.selected_vertical@,
                );
            }
        }
    }

    // a 为搜索根侧。工作区的 right 始终表示根侧。
    fn solve<const H: bool>(
        &mut self,
        a: &[ValuedChord],
        b: &[ValuedChord],
        sweep: &crate::optimal::graph::Sweep,
    )
        requires
            old(self).selection_ready(),
            sweep.ready(b@),
            crate::optimal::graph::proof::chords_valid(a@, !H),
            crate::optimal::graph::proof::chords_valid(b@, H),
        ensures
            final(self).selection_ready(),
            final(self).selected_horizontal_view().len() <= 1953,
            final(self).selected_vertical_view().len() <= 1953,
            if H {
                proof::preferred(
                    a@,
                    b@,
                    final(self).selected_horizontal_view(),
                    final(self).selected_vertical_view(),
                )
            } else {
                proof::preferred(
                    a@,
                    b@,
                    final(self).selected_vertical_view(),
                    final(self).selected_horizontal_view(),
                )
            },
    {
        let (x, y) = if H {
            (&mut self.selected_horizontal, &mut self.selected_vertical)
        } else {
            (&mut self.selected_vertical, &mut self.selected_horizontal)
        };
        use crate::optimal::graph::build;
        x.clear();
        y.clear();
        if sweep.covered::<H>(a, b, x) {
            fill_indices(b.len(), y);
            return;
        }
        x.clear();
        let hk = &mut self.hk;
        crate::optimal::graph::build_from::<H>(
            a,
            b,
            sweep,
            &mut hk.transpose_offsets,
            &mut hk.transpose_edges,
        );
        hk.pair_right.clear();
        hk.pair_right.resize(a.len(), u16::MAX);
        hk.pair_left.clear();
        hk.pair_left.resize(b.len(), u16::MAX);
        let adj = SparseAdjacencyRef {
            offsets: hk.transpose_offsets.as_slice(),
            edges: hk.transpose_edges.as_slice(),
        };
        if crate::optimal::greedy::solve(
            &adj,
            hk.pair_right.as_mut_slice(),
            hk.pair_left.as_mut_slice(),
            &mut hk.queue,
            x,
            y,
        ) {
            proof {
                proof::finish_one_way(
                    a@,
                    b@,
                    adj.offsets@,
                    adj.edges@,
                    hk.pair_right@,
                    hk.pair_left@,
                    x@,
                    y@,
                );
                crate::optimal::hk::levels_proof::ids_bound(x@, a@.len());
                crate::optimal::hk::levels_proof::ids_bound(y@, b@.len());
            }
            return;
        }
        // 只在搜索超预算时才需要反向邻接。保留已经完成的配对。

        if H {
            build::<false>(b, a, &mut self.offsets, &mut self.edges);
        } else {
            build::<true>(b, a, &mut self.offsets, &mut self.edges);
        }
        let rev = SparseAdjacencyRef {
            offsets: self.offsets.as_slice(),
            edges: self.edges.as_slice(),
        };
        proof {
            crate::optimal::graph::proof::dual(
                b@,
                a@,
                rev.offsets@,
                rev.edges@,
                hk.transpose_offsets@,
                hk.transpose_edges@,
            );
            proof::resume(
                rev.offsets@,
                rev.edges@,
                hk.transpose_offsets@,
                hk.transpose_edges@,
                hk.pair_left@,
                hk.pair_right@,
            );
        }
        select_from_graph(b, a, &rev, hk, y, x);
        proof {
            proof::normalize(a@, b@, x@, y@);
        }
    }
}

impl MatchingScratch {
    #[cfg(test)]
    pub(crate) const fn selected_horizontal(&self) -> (result: &[u16])
        requires
            self.selection_ready(),
        ensures
            result@ == self.selected_horizontal_view(),
    {
        self.selected_horizontal.as_slice()
    }

    pub(crate) const fn selected_vertical(&self) -> (result: &[u16])
        requires
            self.selection_ready(),
        ensures
            result@ == self.selected_vertical_view(),
    {
        self.selected_vertical.as_slice()
    }
}

fn select_full_independent_set(
    horizontal_len: usize,
    vertical_len: usize,
    horizontal_out: &mut ChordBuffer<u16>,
    vertical_out: &mut ChordBuffer<u16>,
)
    requires
        horizontal_len <= 1953,
        vertical_len <= 1953,
        old(horizontal_out).valid(),
        old(vertical_out).valid(),
        old(horizontal_out)@.len() == 0,
        old(vertical_out)@.len() == 0,
    ensures
        final(horizontal_out).valid(),
        final(vertical_out).valid(),
        final(horizontal_out)@ == Seq::new(horizontal_len as nat, |i: int| i as u16),
        final(vertical_out)@ == Seq::new(vertical_len as nat, |i: int| i as u16),
{
    fill_indices(horizontal_len, horizontal_out);
    fill_indices(vertical_len, vertical_out);
}

fn fill_indices(vertical_len: usize, vertical_out: &mut ChordBuffer<u16>)
    requires
        vertical_len <= 1953,
        old(vertical_out).valid(),
        old(vertical_out)@.len() == 0,
    ensures
        final(vertical_out).valid(),
        final(vertical_out)@ == Seq::new(vertical_len as nat, |i: int| i as u16),
{
    let mut index = 0;
    while index < vertical_len
        invariant
            index <= vertical_len <= 1953,
            vertical_out.valid(),
            vertical_out@ == Seq::new(index as nat, |i: int| i as u16),
        decreases vertical_len - index,
    {
        vertical_out.push(crate::optimal::u16_index(index));
        proof {
            assert(vertical_out@ =~= Seq::new(index as nat + 1, |i: int| i as u16));
        }
        index += 1;
    }
}

fn select_from_graph(
    _horizontal: &[ValuedChord],
    vertical: &[ValuedChord],
    adjacency: &SparseAdjacencyRef<'_>,
    scratch: &mut HkScratch,
    horizontal_out: &mut ChordBuffer<u16>,
    vertical_out: &mut ChordBuffer<u16>,
)
    requires
        proof::buffers_valid(old(scratch)),
        old(horizontal_out).valid(),
        old(vertical_out).valid(),
        old(horizontal_out)@.len() == 0,
        old(vertical_out)@.len() == 0,
        crate::optimal::graph::proof::graph_exact(
            _horizontal@,
            vertical@,
            adjacency.offsets@,
            adjacency.edges@,
        ),
        proof::adjacency_valid(adjacency, vertical@.len()),
        old(scratch).pair_right@.len() == vertical@.len(),
        proof::matching_valid(
            adjacency.offsets@,
            adjacency.edges@,
            old(scratch).pair_left@,
            old(scratch).pair_right@,
        ),
        proof::transposed(
            adjacency.offsets@,
            adjacency.edges@,
            old(scratch).transpose_offsets@,
            old(scratch).transpose_edges@,
            vertical@.len(),
        ),
    ensures
        proof::buffers_valid(final(scratch)),
        final(horizontal_out).valid(),
        final(vertical_out).valid(),
        proof::maximum_selection(
            _horizontal@,
            vertical@,
            final(horizontal_out)@,
            final(vertical_out)@,
        ),
        proof::layered_selection(
            _horizontal@,
            vertical@,
            final(horizontal_out)@,
            final(vertical_out)@,
        ),
        final(horizontal_out)@.len() <= 1953,
        final(vertical_out)@.len() <= 1953,
{
    crate::optimal::hk::maximum_matching(adjacency, vertical.len(), scratch);
    collect_flags(scratch.reachable_left.as_slice(), true, horizontal_out);
    collect_flags(scratch.reachable_right.as_slice(), false, vertical_out);
    proof {
        proof::maximum_from_marks(
            _horizontal@,
            vertical@,
            adjacency.offsets@,
            adjacency.edges@,
            scratch.pair_left@,
            scratch.pair_right@,
            scratch.reachable_left@,
            scratch.reachable_right@,
        );
        crate::optimal::hk::choice_proof::from_completed(
            _horizontal@,
            vertical@,
            adjacency,
            scratch,
        );
    }
}

fn collect_flags(flags: &[bool], value: bool, output: &mut ChordBuffer<u16>)
    requires
        flags@.len() <= 1953,
        old(output).valid(),
        old(output)@.len() == 0,
    ensures
        final(output).valid(),
        final(output)@ == proof::flag_ids(flags@, value, flags@.len() as int),
        final(output)@.len() <= flags@.len(),
{
    let mut next = 0;
    while next < flags.len()
        invariant
            next <= flags@.len() <= 1953,
            output.valid(),
            output@ == proof::flag_ids(flags@, value, next as int),
            output@.len() <= next,
        decreases flags@.len() - next,
    {
        proof {
            proof::flag_step(flags@, value, next as int);
        }
        if copy(flags, next) == value {
            output.push(crate::optimal::u16_index(next));
        }
        next += 1;
    }
}

} // verus!
#[cfg(verus_only)]
pub(super) mod proof {
    //! CSR 双向视图、匹配与反向搜索的组合规范。
    use super::*;

    verus! {

broadcast use vstd::seq_lib::group_seq_properties;

pub(crate) open spec fn valid_indices(ids: Seq<u16>, limit: nat) -> bool {
    ids.no_duplicates() && forall|i: int| 0 <= i < ids.len() ==> #[trigger] ids[i] < limit
}

pub(crate) open spec fn index_set(ids: Seq<u16>) -> Set<int> {
    Seq::new(ids.len(), |i: int| ids[i] as int).to_set()
}

pub(crate) open spec fn index_independent(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    left: Set<int>,
    right: Set<int>,
) -> bool {
    (forall|i: int| #[trigger] left.contains(i) ==> 0 <= i < horizontal.len()) && (forall|i: int|
     #[trigger]
        right.contains(i) ==> 0 <= i < vertical.len()) && forall|h: int, v: int|
        left.contains(h) && right.contains(v) ==> !crate::optimal::graph::proof::closed_conflict(
            horizontal[h],
            vertical[v],
        )
}

pub(crate) open spec fn maximum_selection(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    left: Seq<u16>,
    right: Seq<u16>,
) -> bool {
    valid_indices(left, horizontal.len()) && valid_indices(right, vertical.len())
        && index_independent(horizontal, vertical, index_set(left), index_set(right)) && forall|
        other_left: Set<int>,
        other_right: Set<int>,
    | #[trigger]
        index_independent(horizontal, vertical, other_left, other_right) ==> other_left.len()
            + other_right.len() <= left.len() + right.len()
}

pub(crate) open spec fn index_domain(size: nat) -> Set<int> {
    Seq::new(size, |i: int| i).to_set()
}

pub(crate) open spec fn index_maximum(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    left: Set<int>,
    right: Set<int>,
) -> bool {
    index_independent(horizontal, vertical, left, right) && forall|
        other_left: Set<int>,
        other_right: Set<int>,
    | #[trigger]
        index_independent(horizontal, vertical, other_left, other_right) ==> other_left.len()
            + other_right.len() <= left.len() + right.len()
}

pub(crate) open spec fn layered_selection(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    left: Seq<u16>,
    right: Seq<u16>,
) -> bool {
    maximum_selection(horizontal, vertical, left, right) && forall|u: Set<int>, v: Set<int>|
     #[trigger]
        index_maximum(horizontal, vertical, u, v) ==> index_set(right).subset_of(v)
}

pub(crate) proof fn maximum_sets(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    left: Seq<u16>,
    right: Seq<u16>,
)
    requires
        maximum_selection(horizontal, vertical, left, right),
    ensures
        index_maximum(horizontal, vertical, index_set(left), index_set(right)),
{
    index_set_view(left);
    index_set_view(right);
}

pub(crate) open spec fn marks_certificate(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    selected: Seq<bool>,
    excluded: Seq<bool>,
) -> bool {
    matching_valid(offsets, edges, lefts, rights) && selected.len() == lefts.len() && excluded.len()
        == rights.len() && (forall|l: int|
        0 <= l < lefts.len() && lefts[l] == u16::MAX ==> #[trigger] selected[l]) && (forall|r: int|
        0 <= r < rights.len() && rights[r] == u16::MAX ==> !#[trigger] excluded[r]) && (forall|
        l: int,
    |
        0 <= l < lefts.len() && lefts[l] != u16::MAX ==> #[trigger] selected[l]
            == excluded[lefts[l] as int]) && forall|l: int, r: int| #[trigger]
        edge_in(offsets, edges, l, r) ==> !(selected[l] && !excluded[r])
}

pub(crate) proof fn index_set_view(ids: Seq<u16>)
    ensures
        index_set(ids).len() <= ids.len(),
        ids.no_duplicates() ==> index_set(ids).len() == ids.len(),
        forall|id: int| #[trigger]
            index_set(ids).contains(id) <==> exists|i: int|
                0 <= i < ids.len() && ids[i] as int == id,
{
    let mapped = Seq::new(ids.len(), |i: int| ids[i] as int);
    mapped.lemma_cardinality_of_set();
    if ids.no_duplicates() {
        assert(mapped.no_duplicates());
        mapped.unique_seq_to_set();
    }
    assert forall|id: int| #[trigger]
        index_set(ids).contains(id) <==> exists|i: int|
            0 <= i < ids.len() && ids[i] as int == id by {
        if index_set(ids).contains(id) {
            let i = choose|i: int| 0 <= i < mapped.len() && mapped[i] == id;
            assert(ids[i] as int == id);
        }
        if exists|i: int| 0 <= i < ids.len() && ids[i] as int == id {
            let i = choose|i: int| 0 <= i < ids.len() && ids[i] as int == id;
            assert(mapped[i] == id);
            assert(mapped.contains(id));
        }
    }
}

pub(crate) open spec fn flag_ids(flags: Seq<bool>, value: bool, end: int) -> Seq<u16>
    decreases end,
{
    if end <= 0 {
        Seq::empty()
    } else {
        let before = flag_ids(flags, value, end - 1);
        if flags[end - 1] == value {
            before.push((end - 1) as u16)
        } else {
            before
        }
    }
}

pub(crate) proof fn flag_step(flags: Seq<bool>, value: bool, end: int)
    requires
        0 <= end < flags.len(),
    ensures
        flag_ids(flags, value, end + 1) == if flags[end] == value {
            flag_ids(flags, value, end).push(end as u16)
        } else {
            flag_ids(flags, value, end)
        },
{
}

pub(crate) proof fn flag_prefix(flags: Seq<bool>, value: bool, end: int)
    requires
        0 <= end <= flags.len(),
        end <= 1953,
    ensures
        flag_ids(flags, value, end).len() <= end,
        valid_indices(flag_ids(flags, value, end), end as nat),
        forall|left: int|
            0 <= left < end ==> (flags[left] == value <==> #[trigger] flag_ids(
                flags,
                value,
                end,
            ).contains(left as u16)),
        forall|i: int|
            0 <= i < flag_ids(flags, value, end).len() ==> flags[#[trigger] flag_ids(
                flags,
                value,
                end,
            )[i] as int] == value,
    decreases end,
{
    if end > 0 {
        flag_prefix(flags, value, end - 1);
        let previous = flag_ids(flags, value, end - 1);
        let current = flag_ids(flags, value, end);
        if flags[end - 1] == value {
            assert(!previous.contains((end - 1) as u16)) by {
                if previous.contains((end - 1) as u16) {
                    let i = choose|i: int|
                        0 <= i < previous.len() && previous[i] == (end - 1) as u16;
                }
            }
            assert forall|l: int| 0 <= l < end implies (flags[l] == value
                <==> #[trigger] current.contains(l as u16)) by {
                if l < end - 1 {
                    assert(l as u16 != (end - 1) as u16);
                }
            }
        }
    }
}

pub(in crate::optimal) proof fn flags_set(flags: Seq<bool>, value: bool)
    requires
        flags.len() <= 1953,
    ensures
        valid_indices(flag_ids(flags, value, flags.len() as int), flags.len()),
        index_set(flag_ids(flags, value, flags.len() as int))
            == crate::optimal::hk::cover_proof::chosen(flags, value),
{
    flag_prefix(flags, value, flags.len() as int);
    let ids = flag_ids(flags, value, flags.len() as int);
    index_set_view(ids);
    crate::optimal::hk::cover_proof::vertices_view(flags.len());
    assert(index_set(ids) =~= crate::optimal::hk::cover_proof::chosen(flags, value)) by {
        assert forall|l: int|
            index_set(ids).contains(l) <==> crate::optimal::hk::cover_proof::chosen(
                flags,
                value,
            ).contains(l) by {
            if index_set(ids).contains(l) {
                let i = choose|i: int| 0 <= i < ids.len() && ids[i] as int == l;
            }
            if 0 <= l < flags.len() && flags[l] == value {
                assert(ids.contains(l as u16));
                let i = choose|i: int| 0 <= i < ids.len() && ids[i] == l as u16;
            }
        }
    }
}

pub(in crate::optimal) proof fn full_indices(size: nat)
    requires
        size <= 1953,
    ensures
        valid_indices(Seq::new(size, |i: int| i as u16), size),
        index_set(Seq::new(size, |i: int| i as u16)) == crate::optimal::hk::cover_proof::vertices(
            size,
        ),
{
    let ids = Seq::new(size, |i: int| i as u16);
    assert(ids.no_duplicates());
    index_set_view(ids);
    crate::optimal::hk::cover_proof::vertices_view(size);
    assert(index_set(ids) =~= crate::optimal::hk::cover_proof::vertices(size)) by {
        assert forall|l: int| index_set(ids).contains(l) <==> 0 <= l < size by {
            if index_set(ids).contains(l) {
                let i = choose|i: int| 0 <= i < ids.len() && ids[i] as int == l;
            }
            if 0 <= l < size {
                assert(ids[l] as int == l);
            }
        }
    }
}

pub(crate) proof fn full_selection(horizontal: Seq<ValuedChord>, vertical: Seq<ValuedChord>)
    requires
        horizontal.len() <= 1953,
        vertical.len() <= 1953,
        forall|h: int, v: int|
            0 <= h < horizontal.len() && 0 <= v < vertical.len()
                ==> !crate::optimal::graph::proof::closed_conflict(
                #[trigger] horizontal[h],
                #[trigger] vertical[v],
            ),
    ensures
        maximum_selection(
            horizontal,
            vertical,
            Seq::new(horizontal.len(), |i: int| i as u16),
            Seq::new(vertical.len(), |i: int| i as u16),
        ),
{
    full_indices(horizontal.len());
    full_indices(vertical.len());
    crate::optimal::hk::cover_proof::vertices_view(horizontal.len());
    crate::optimal::hk::cover_proof::vertices_view(vertical.len());
    let left_domain = crate::optimal::hk::cover_proof::vertices(horizontal.len());
    let right_domain = crate::optimal::hk::cover_proof::vertices(vertical.len());
    assert forall|other_left: Set<int>, other_right: Set<int>| #[trigger]
        index_independent(horizontal, vertical, other_left, other_right) implies other_left.len()
        + other_right.len() <= horizontal.len() + vertical.len() by {
        assert(other_left.subset_of(left_domain));
        assert(other_right.subset_of(right_domain));
        vstd::set_lib::lemma_len_subset(other_left, left_domain);
        vstd::set_lib::lemma_len_subset(other_right, right_domain);
    }
}

pub(super) proof fn unopposed(h: Seq<ValuedChord>, v: Seq<ValuedChord>)
    requires
        h.len() <= 1953,
        v.len() <= 1953,
        h.len() == 0 || v.len() == 0,
    ensures
        canonical_selection(
            h,
            v,
            Seq::new(h.len(), |i: int| i as u16),
            Seq::new(v.len(), |i: int| i as u16),
        ),
{
    full_selection(h, v);
    full_indices(h.len());
    full_indices(v.len());
    crate::optimal::hk::cover_proof::vertices_view(h.len());
    crate::optimal::hk::cover_proof::vertices_view(v.len());
    let x = index_domain(h.len());
    let y = index_domain(v.len());
    assert(index_independent(h, v, x, y));
    assert forall|a: Set<int>, b: Set<int>| #[trigger] index_maximum(h, v, a, b) implies a == x && b
        == y by {
        assert(a.subset_of(x) && b.subset_of(y));
        vstd::set_lib::lemma_len_subset(a, x);
        vstd::set_lib::lemma_len_subset(b, y);
        vstd::set_lib::lemma_subset_equality(a, x);
        vstd::set_lib::lemma_subset_equality(b, y);
    }
}

pub(crate) open spec fn preferred(
    a: Seq<ValuedChord>,
    b: Seq<ValuedChord>,
    x: Seq<u16>,
    y: Seq<u16>,
) -> bool {
    maximum_selection(a, b, x, y) && forall|u: Set<int>, v: Set<int>| #[trigger]
        index_maximum(a, b, u, v) ==> index_set(x).subset_of(u)
}

pub(crate) open spec fn canonical_selection(
    h: Seq<ValuedChord>,
    v: Seq<ValuedChord>,
    x: Seq<u16>,
    y: Seq<u16>,
) -> bool {
    maximum_selection(h, v, x, y) && forall|u: Set<int>, w: Set<int>| #[trigger]
        index_maximum(h, v, u, w) ==> if crate::optimal::graph::proof::horizontal_first(h, v) {
            index_set(x).subset_of(u)
        } else {
            index_set(y).subset_of(w)
        }
}

proof fn swap_independent(a: Seq<ValuedChord>, b: Seq<ValuedChord>, x: Set<int>, y: Set<int>)
    requires
        index_independent(a, b, x, y),
    ensures
        index_independent(b, a, y, x),
{
    assert forall|i: int, j: int|
        y.contains(i) && x.contains(j) implies !crate::optimal::graph::proof::closed_conflict(
        b[i],
        a[j],
    ) by {
        assert(!crate::optimal::graph::proof::closed_conflict(a[j], b[i]));
    }
}

proof fn swap_optimum(a: Seq<ValuedChord>, b: Seq<ValuedChord>, x: Set<int>, y: Set<int>)
    requires
        index_maximum(a, b, x, y),
    ensures
        index_maximum(b, a, y, x),
{
    swap_independent(a, b, x, y);
    assert forall|u: Set<int>, v: Set<int>| #[trigger] index_independent(b, a, u, v) implies u.len()
        + v.len() <= x.len() + y.len() by {
        swap_independent(b, a, u, v);
    }
}

pub(super) proof fn swap_selection(
    a: Seq<ValuedChord>,
    b: Seq<ValuedChord>,
    x: Seq<u16>,
    y: Seq<u16>,
)
    requires
        maximum_selection(a, b, x, y),
    ensures
        maximum_selection(b, a, y, x),
{
    swap_independent(a, b, index_set(x), index_set(y));
    assert forall|u: Set<int>, v: Set<int>| #[trigger] index_independent(b, a, u, v) implies u.len()
        + v.len() <= x.len() + y.len() by {
        swap_independent(b, a, u, v);
    }
}

pub(super) proof fn vertical_first(
    h: Seq<ValuedChord>,
    v: Seq<ValuedChord>,
    x: Seq<u16>,
    y: Seq<u16>,
)
    requires
        !crate::optimal::graph::proof::horizontal_first(h, v),
        preferred(v, h, y, x),
    ensures
        canonical_selection(h, v, x, y),
{
    swap_selection(v, h, y, x);
    assert forall|u: Set<int>, w: Set<int>| #[trigger] index_maximum(h, v, u, w) implies index_set(
        y,
    ).subset_of(w) by {
        swap_optimum(h, v, u, w);
    }
}

pub(super) proof fn finish_one_way(
    a: Seq<ValuedChord>,
    b: Seq<ValuedChord>,
    o: Seq<u16>,
    e: Seq<u16>,
    l: Seq<u16>,
    r: Seq<u16>,
    x: Seq<u16>,
    y: Seq<u16>,
)
    requires
        crate::optimal::graph::proof::graph_exact(a, b, o, e),
        a.len() == l.len(),
        b.len() == r.len(),
        crate::optimal::greedy::solved(o, e, l, r, x, y),
    ensures
        preferred(a, b, x, y),
{
    use crate::optimal::hk::cover_proof::*;
    let (s, t) = choose|s: Seq<bool>, t: Seq<bool>| #[trigger]
        marks_certificate(o, e, l, r, s, t) && crate::optimal::greedy::forced_choice(o, e, l, r, t)
            && x == flag_ids(s, true, s.len() as int) && y == flag_ids(t, false, t.len() as int);
    maximum_from_marks(a, b, o, e, l, r, s, t);
    maximum_sets(a, b, x, y);
    flags_set(s, true);
    flags_set(t, false);
    index_set_view(x);
    index_set_view(y);
    vertices_view(l.len());
    vertices_view(r.len());
    assert forall|u: Set<int>, v: Set<int>| #[trigger] index_maximum(a, b, u, v) implies index_set(
        x,
    ).subset_of(u) by {
        assert(u.len() + v.len() == index_set(x).len() + index_set(y).len());
        assert(u.subset_of(vertices(l.len())));
        assert(v.subset_of(vertices(r.len())));
        assert forall|i: int, j: int| #[trigger] edge_in(o, e, i, j) implies !(u.contains(i)
            && v.contains(j)) by {
            if u.contains(i) && v.contains(j) {
                assert(crate::optimal::graph::proof::closed_conflict(a[i], b[j]));
            }
        }
        assert forall|i: int| 0 <= i < l.len() && l[i] != u16::MAX implies !(u.contains(i)
            && v.contains(#[trigger] l[i] as int)) by {
            assert(edge_in(o, e, i, l[i] as int));
        }
        equal_selection_saturated(o, e, l, r, s, t, u, v);
        assert forall|j: int| 0 <= j < r.len() && #[trigger] t[j] implies !v.contains(j) by {}
        assert forall|i: int| index_set(x).contains(i) implies #[trigger] u.contains(i) by {
            assert(0 <= i < l.len() && s[i]);
            if l[i] != u16::MAX {
                assert(t[l[i] as int]);
                assert(!v.contains(l[i] as int));
            }
        }
    }
}

pub(super) proof fn resume(
    o: Seq<u16>,
    e: Seq<u16>,
    t: Seq<u16>,
    u: Seq<u16>,
    l: Seq<u16>,
    r: Seq<u16>,
)
    requires
        transposed(o, e, t, u, r.len()),
        matching_valid(t, u, r, l),
        l.len() + 1 == o.len(),
    ensures
        matching_valid(o, e, l, r),
{
    assert forall|i: int| 0 <= i < l.len() && #[trigger] l[i] != u16::MAX implies edge_in(
        o,
        e,
        i,
        l[i] as int,
    ) by {
        assert(r[l[i] as int] == i);
        assert(edge_in(t, u, l[i] as int, i));
    }
}

pub(super) proof fn normalize(a: Seq<ValuedChord>, b: Seq<ValuedChord>, x: Seq<u16>, y: Seq<u16>)
    requires
        layered_selection(b, a, y, x),
    ensures
        preferred(a, b, x, y),
{
    swap_selection(b, a, y, x);
    assert forall|u: Set<int>, v: Set<int>| #[trigger] index_maximum(a, b, u, v) implies index_set(
        x,
    ).subset_of(u) by {
        swap_optimum(a, b, u, v);
    }
}

pub(crate) proof fn empty_graph(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    offsets: Seq<u16>,
    edges: Seq<u16>,
)
    requires
        crate::optimal::graph::proof::graph_exact(horizontal, vertical, offsets, edges),
        rows_valid(offsets, edges.len()),
        edges.len() == 0,
    ensures
        forall|h: int, v: int|
            0 <= h < horizontal.len() && 0 <= v < vertical.len()
                ==> !crate::optimal::graph::proof::closed_conflict(
                #[trigger] horizontal[h],
                #[trigger] vertical[v],
            ),
{
    assert forall|h: int, v: int|
        0 <= h < horizontal.len() && 0 <= v
            < vertical.len() implies !crate::optimal::graph::proof::closed_conflict(
        #[trigger] horizontal[h],
        #[trigger] vertical[v],
    ) by {
        row_bounds(offsets, edges.len(), h);
        assert(offsets[h] == 0 && offsets[h + 1] == 0);
        assert(edges.subrange(offsets[h] as int, offsets[h + 1] as int) =~= Seq::<u16>::empty());
        assert(!edge_in(offsets, edges, h, v));
    }
}

/// 真实 CSR、最终标记与实际输出编号的组合；不预设算法已经最大。
pub(crate) proof fn maximum_from_marks(
    horizontal: Seq<ValuedChord>,
    vertical: Seq<ValuedChord>,
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    selected: Seq<bool>,
    excluded: Seq<bool>,
)
    requires
        crate::optimal::graph::proof::graph_exact(horizontal, vertical, offsets, edges),
        horizontal.len() == lefts.len(),
        vertical.len() == rights.len(),
        marks_certificate(offsets, edges, lefts, rights, selected, excluded),
    ensures
        maximum_selection(
            horizontal,
            vertical,
            flag_ids(selected, true, selected.len() as int),
            flag_ids(excluded, false, excluded.len() as int),
        ),
{
    hide(rows_valid);
    hide(edge_in);
    flags_set(selected, true);
    flags_set(excluded, false);
    let left_ids = flag_ids(selected, true, selected.len() as int);
    let right_ids = flag_ids(excluded, false, excluded.len() as int);
    let chosen_left = index_set(left_ids);
    let chosen_right = index_set(right_ids);
    index_set_view(left_ids);
    index_set_view(right_ids);
    crate::optimal::hk::cover_proof::vertices_view(horizontal.len());
    crate::optimal::hk::cover_proof::vertices_view(vertical.len());
    assert(index_independent(horizontal, vertical, chosen_left, chosen_right)) by {
        assert forall|h: int, v: int|
            chosen_left.contains(h) && chosen_right.contains(
                v,
            ) implies !crate::optimal::graph::proof::closed_conflict(
            horizontal[h],
            vertical[v],
        ) by {
            assert(selected[h] && !excluded[v]);
            assert(edge_in(offsets, edges, h, v) <==> crate::optimal::graph::proof::closed_conflict(
                horizontal[h],
                vertical[v],
            ));
        }
    }
    assert forall|other_left: Set<int>, other_right: Set<int>| #[trigger]
        index_independent(horizontal, vertical, other_left, other_right) implies other_left.len()
        + other_right.len() <= left_ids.len() + right_ids.len() by {
        assert(other_left.subset_of(crate::optimal::hk::cover_proof::vertices(lefts.len())));
        assert(other_right.subset_of(crate::optimal::hk::cover_proof::vertices(rights.len())));
        assert forall|l: int| 0 <= l < lefts.len() && lefts[l] != u16::MAX implies !(
        other_left.contains(l) && other_right.contains(#[trigger] lefts[l] as int)) by {
            assert(edge_in(offsets, edges, l, lefts[l] as int));
            assert(crate::optimal::graph::proof::closed_conflict(
                horizontal[l],
                vertical[lefts[l] as int],
            ));
        }
        crate::optimal::hk::cover_proof::marks_bound(
            offsets,
            edges,
            lefts,
            rights,
            selected,
            excluded,
            other_left,
            other_right,
        );
    }
}

impl MatchingScratch {
    pub(crate) open(super) spec fn selection_ready(&self) -> bool {
        buffers_valid(&self.hk) && self.offsets.valid() && self.edges.valid()
            && self.selected_horizontal.valid() && self.selected_vertical.valid()
    }

    pub(crate) open(super) spec fn selected_horizontal_view(&self) -> Seq<u16> {
        self.selected_horizontal@
    }

    pub(crate) open(super) spec fn selected_vertical_view(&self) -> Seq<u16> {
        self.selected_vertical@
    }

    pub(crate) proof fn establish(tracked value: &Self)
        ensures
            value.selection_ready(),
    {
        HkScratch::establish(&value.hk);
        FixedVec::establish(&value.offsets);
        FixedVec::establish(&value.edges);
        FixedVec::establish(&value.selected_horizontal);
        FixedVec::establish(&value.selected_vertical);
    }
}

impl HkScratch {
    pub(in crate::optimal) proof fn establish(tracked value: &Self)
        ensures
            buffers_valid(value),
    {
        FixedVec::establish(&value.pair_left);
        FixedVec::establish(&value.pair_right);
        FixedVec::establish(&value.right_distance);
        FixedVec::establish(&value.queue);
        FixedVec::establish(&value.unmatched_lefts);
        FixedVec::establish(&value.shortest_roots);
        FixedVec::establish(&value.reachable_left);
        FixedVec::establish(&value.reachable_right);
        FixedVec::establish(&value.transpose_offsets);
        FixedVec::establish(&value.transpose_edges);
        FixedVec::establish(&value.dfs_stack);
    }
}

pub(crate) open spec fn rows_valid(offsets: Seq<u16>, length: nat) -> bool {
    0 < offsets.len() <= 1954 && length <= 3969 && offsets[0] == 0 && offsets[offsets.len() as int
        - 1] == length && forall|i: int, j: int|
        0 <= i <= j < offsets.len() ==> #[trigger] offsets[i] <= #[trigger] offsets[j]
}

pub(crate) open(in crate::optimal) spec fn adjacency_valid(
    graph: &SparseAdjacencyRef,
    right_size: nat,
) -> bool {
    rows_valid(graph.offsets@, graph.edges@.len()) && right_size <= 1953 && forall|i: int|
        0 <= i < graph.edges@.len() ==> #[trigger] graph.edges@[i] < right_size
}

pub(crate) open(in crate::optimal) spec fn buffers_valid(scratch: &HkScratch) -> bool {
    scratch.pair_left.valid() && scratch.pair_right.valid() && scratch.right_distance.valid()
        && scratch.queue.valid() && scratch.unmatched_lefts.valid()
        && scratch.shortest_roots.valid() && scratch.reachable_left.valid()
        && scratch.reachable_right.valid() && scratch.transpose_offsets.valid()
        && scratch.transpose_edges.valid() && scratch.dfs_stack.valid()
}

/// 两个 CSR 的邻接关系互为逆关系，行内顺序不参与匹配正确性。
pub(crate) open spec fn transposed(
    o: Seq<u16>,
    e: Seq<u16>,
    t: Seq<u16>,
    u: Seq<u16>,
    size: nat,
) -> bool {
    rows_valid(o, e.len()) && rows_valid(t, u.len()) && t.len() == size + 1 && (forall|i: int|
        0 <= i < e.len() ==> #[trigger] e[i] < size) && (forall|i: int|
        0 <= i < u.len() ==> #[trigger] u[i] < o.len() - 1) && (forall|x: int, y: int|
        #![trigger edge_in(o,e,x,y)]
        #![trigger edge_in(t,u,y,x)]
        0 <= x < o.len() - 1 && 0 <= y < size ==> (edge_in(o, e, x, y) <==> edge_in(t, u, y, x)))
}

pub(crate) open spec fn edge_in(offsets: Seq<u16>, edges: Seq<u16>, left: int, right: int) -> bool {
    0 <= left < offsets.len() - 1 && 0 <= right < 1953 && edges.subrange(
        offsets[left] as int,
        offsets[left + 1] as int,
    ).contains(right as u16)
}

pub(crate) proof fn edge_at(offsets: Seq<u16>, edges: Seq<u16>, left: int, edge: int)
    requires
        rows_valid(offsets, edges.len()),
        0 <= left < offsets.len() - 1,
        offsets[left] <= edge < offsets[left + 1],
        edges[edge] < 1953,
    ensures
        edge_in(offsets, edges, left, edges[edge] as int),
{
    let row = edges.subrange(offsets[left] as int, offsets[left + 1] as int);
    assert(row[edge - offsets[left]] == edges[edge]);
}

pub(in crate::optimal) proof fn adjacency_edge(
    graph: &SparseAdjacencyRef,
    right_size: nat,
    left: int,
    right: int,
)
    requires
        adjacency_valid(graph, right_size),
        edge_in(graph.offsets@, graph.edges@, left, right),
    ensures
        0 <= left < graph.offsets@.len() - 1,
        0 <= right < right_size,
{
    let row = graph.edges@.subrange(graph.offsets@[left] as int, graph.offsets@[left + 1] as int);
    row_bounds(graph.offsets@, graph.edges@.len(), left);
    let i = choose|i: int| 0 <= i < row.len() && row[i] == right as u16;
    assert(graph.edges@[i + graph.offsets@[left]] == right);
}

pub(crate) proof fn row_bounds(offsets: Seq<u16>, length: nat, row: int)
    requires
        rows_valid(offsets, length),
        0 <= row < offsets.len() - 1,
    ensures
        offsets[row] <= offsets[row + 1] <= length,
{
}

pub(crate) proof fn subrange_member(values: Seq<u16>, begin: int, end: int, index: int)
    requires
        0 <= begin <= index < end <= values.len(),
    ensures
        values.subrange(begin, end).contains(values[index]),
{
    let row = values.subrange(begin, end);
    assert(row[index - begin] == values[index]);
}

pub(crate) proof fn transpose_at(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    transpose_offsets: Seq<u16>,
    transpose_edges: Seq<u16>,
    right_size: nat,
    right: int,
    slot: int,
)
    requires
        transposed(offsets, edges, transpose_offsets, transpose_edges, right_size),
        right_size <= 1953,
        0 <= right < right_size,
        transpose_offsets[right] <= slot < transpose_offsets[right + 1],
    ensures
        transpose_edges[slot] < offsets.len() - 1,
        edge_in(offsets, edges, transpose_edges[slot] as int, right),
{
    let left = transpose_edges[slot] as int;
    edge_at(transpose_offsets, transpose_edges, right, slot);
    assert(edge_in(transpose_offsets, transpose_edges, right, left));
}

pub(crate) proof fn transpose_edge(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    transpose_offsets: Seq<u16>,
    transpose_edges: Seq<u16>,
    right_size: nat,
    left: int,
    right: int,
)
    requires
        transposed(offsets, edges, transpose_offsets, transpose_edges, right_size),
        right_size <= 1953,
        0 <= right < right_size,
        edge_in(offsets, edges, left, right),
    ensures
        exists|slot: int|
            transpose_offsets[right] <= slot < transpose_offsets[right + 1] && (
            #[trigger] transpose_edges[slot]) == left,
{
    assert(edge_in(transpose_offsets, transpose_edges, right, left));
    let row = transpose_edges.subrange(
        transpose_offsets[right] as int,
        transpose_offsets[right + 1] as int,
    );
    let k = choose|k: int| 0 <= k < row.len() && row[k] == left;
    assert(transpose_edges[k + transpose_offsets[right]] == left);
}

pub(crate) proof fn reverse_from_transpose(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    transpose_offsets: Seq<u16>,
    transpose_edges: Seq<u16>,
)
    requires
        matching_valid(offsets, edges, lefts, rights),
        transposed(offsets, edges, transpose_offsets, transpose_edges, rights.len()),
    ensures
        crate::optimal::hk::levels_proof::reverse_arrays(
            transpose_offsets,
            transpose_edges,
            lefts,
            rights,
        ),
{
}

pub(crate) open spec fn matching_valid(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
) -> bool {
    rows_valid(offsets, edges.len()) && lefts.len() + 1 == offsets.len() && lefts.len() <= 1953
        && rights.len() <= 1953 && (forall|left: int|
        0 <= left < lefts.len() ==> #[trigger] lefts[left] == u16::MAX || lefts[left] < rights.len()
            && rights[lefts[left] as int] == left && edge_in(
            offsets,
            edges,
            left,
            lefts[left] as int,
        )) && (forall|right: int|
        0 <= right < rights.len() ==> #[trigger] rights[right] == u16::MAX || rights[right]
            < lefts.len() && lefts[rights[right] as int] == right)
}

pub(crate) open spec fn matched_count(pairs: Seq<u16>, end: int) -> nat
    recommends
        0 <= end <= pairs.len(),
    decreases end,
{
    if end <= 0 {
        0
    } else {
        matched_count(pairs, end - 1) + if pairs[end - 1] == u16::MAX {
            0nat
        } else {
            1nat
        }
    }
}

pub(crate) open spec fn matched_preserved(before: Seq<u16>, after: Seq<u16>) -> bool {
    before.len() == after.len() && forall|i: int|
        0 <= i < before.len() && before[i] != u16::MAX ==> #[trigger] after[i] != u16::MAX
}

pub(crate) open spec fn free_lefts(pairs: Seq<u16>, ids: Seq<u16>) -> bool {
    ids.no_duplicates() && (forall|i: int|
        0 <= i < ids.len() ==> (#[trigger] ids[i]) < pairs.len() && pairs[ids[i] as int]
            == u16::MAX) && (forall|left: int|
        0 <= left < pairs.len() ==> (pairs[left] == u16::MAX <==> #[trigger] ids.contains(
            left as u16,
        ))) && (forall|i: int, j: int|
        0 <= i < j < ids.len() ==> #[trigger] ids[i] < #[trigger] ids[j])
}

pub(crate) proof fn matched_added(
    before: Seq<u16>,
    after: Seq<u16>,
    changed: int,
    value: u16,
    end: int,
)
    requires
        0 <= changed < before.len(),
        before[changed] == u16::MAX,
        value != u16::MAX,
        after == before.update(changed, value),
        0 <= end <= before.len(),
    ensures
        matched_count(after, end) == matched_count(before, end) + if changed < end {
            1nat
        } else {
            0nat
        },
    decreases end,
{
    if end > 0 {
        matched_added(before, after, changed, value, end - 1);
    }
}

pub(crate) proof fn free_matched(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    left: int,
    right: int,
)
    requires
        matching_valid(offsets, edges, lefts, rights),
        0 <= left < lefts.len(),
        0 <= right < rights.len(),
        lefts[left] == u16::MAX,
        rights[right] == u16::MAX,
        edge_in(offsets, edges, left, right),
    ensures
        matching_valid(
            offsets,
            edges,
            lefts.update(left, right as u16),
            rights.update(right, left as u16),
        ),
        matched_count(lefts.update(left, right as u16), lefts.len() as int) == matched_count(
            lefts,
            lefts.len() as int,
        ) + 1,
{
    let new_lefts = lefts.update(left, right as u16);
    let new_rights = rights.update(right, left as u16);
    assert forall|l: int| 0 <= l < lefts.len() implies #[trigger] new_lefts[l] == u16::MAX
        || new_lefts[l] < rights.len() && new_rights[new_lefts[l] as int] == l && edge_in(
        offsets,
        edges,
        l,
        new_lefts[l] as int,
    ) by {
        if l != left && lefts[l] != u16::MAX {
            assert(lefts[l] != right);
        }
    }
    assert forall|r: int| 0 <= r < rights.len() implies #[trigger] new_rights[r] == u16::MAX
        || new_rights[r] < lefts.len() && new_lefts[new_rights[r] as int] == r by {
        if r != right && rights[r] != u16::MAX {
            assert(rights[r] != left);
        }
    }
    matched_added(lefts, new_lefts, left, right as u16, lefts.len() as int);
}

pub(crate) open(in crate::optimal) spec fn path_right(
    edges: Seq<u16>,
    stack: Seq<DfsFrame>,
    terminal: u16,
    index: int,
) -> u16 {
    if index + 1 < stack.len() {
        edges[stack[index].next_edge as int - 1]
    } else {
        terminal
    }
}

pub(crate) open(in crate::optimal) spec fn path_links(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    stack: Seq<DfsFrame>,
    terminal: u16,
) -> bool {
    matching_valid(offsets, edges, lefts, rights) && 0 < stack.len() <= lefts.len() && terminal
        < rights.len() && rights[terminal as int] == u16::MAX && (forall|i: int|
        0 <= i < stack.len() ==> (#[trigger] stack[i]).left < lefts.len()) && (forall|
        i: int,
        j: int,
    |
        #![auto]
        0 <= i < j < stack.len() ==> stack[i].left != stack[j].left) && lefts[stack[0].left as int]
        == u16::MAX && edge_in(offsets, edges, stack.last().left as int, terminal as int) && forall|
        i: int,
    |
        0 <= i < stack.len() - 1 ==> offsets[(#[trigger] stack[i]).left as int] < stack[i].next_edge
            <= offsets[stack[i].left as int + 1] && edges[stack[i].next_edge as int - 1]
            < rights.len() && rights[edges[stack[i].next_edge as int - 1] as int] == stack[i
            + 1].left
}

pub(crate) open(in crate::optimal) spec fn path_valid(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    stack: Seq<DfsFrame>,
    terminal: u16,
) -> bool {
    path_links(offsets, edges, lefts, rights, stack, terminal) && (forall|i: int, j: int|
        #![auto]
        0 <= i < j < stack.len() ==> stack[i].left != stack[j].left) && (forall|i: int|
        0 <= i < stack.len() ==> stack[i].left < lefts.len() && #[trigger] path_right(
            edges,
            stack,
            terminal,
            i,
        ) < rights.len() && edge_in(
            offsets,
            edges,
            stack[i].left as int,
            path_right(edges, stack, terminal, i) as int,
        ) && (i > 0 ==> lefts[stack[i].left as int] != u16::MAX)) && forall|i: int, j: int|
        0 <= i < j < stack.len() ==> #[trigger] path_right(edges, stack, terminal, i)
            != #[trigger] path_right(edges, stack, terminal, j)
}

pub(in crate::optimal) proof fn path_entry(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    stack: Seq<DfsFrame>,
    terminal: u16,
    i: int,
)
    requires
        path_links(offsets, edges, lefts, rights, stack, terminal),
        0 <= i < stack.len(),
    ensures
        path_right(edges, stack, terminal, i) < rights.len(),
        edge_in(offsets, edges, stack[i].left as int, path_right(edges, stack, terminal, i) as int),
        i > 0 ==> lefts[stack[i].left as int] != u16::MAX,
        i + 1 < stack.len() ==> rights[path_right(edges, stack, terminal, i) as int] == stack[i
            + 1].left,
        i + 1 == stack.len() ==> path_right(edges, stack, terminal, i) == terminal,
{
    hide(edge_in);
    hide(rows_valid);
    if i + 1 < stack.len() {
        edge_at(offsets, edges, stack[i].left as int, stack[i].next_edge as int - 1);
    }
    if i > 0 {
        let previous = edges[stack[i - 1].next_edge as int - 1] as int;
        assert(previous < rights.len());
        assert(rights[previous] == stack[i].left);
        assert(rights[previous] != u16::MAX);
        assert(lefts[rights[previous] as int] == previous);
        assert(lefts[stack[i].left as int] == edges[stack[i - 1].next_edge as int - 1]);
    }
}

pub(crate) proof fn complete_path_links(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    stack: Seq<DfsFrame>,
    terminal: u16,
)
    requires
        path_links(offsets, edges, lefts, rights, stack, terminal),
    ensures
        path_valid(offsets, edges, lefts, rights, stack, terminal),
{
    hide(edge_in);
    hide(rows_valid);
    hide(path_right);

    assert forall|i: int| 0 <= i < stack.len() implies stack[i].left < lefts.len()
        && #[trigger] path_right(edges, stack, terminal, i) < rights.len() && edge_in(
        offsets,
        edges,
        stack[i].left as int,
        path_right(edges, stack, terminal, i) as int,
    ) && (i > 0 ==> lefts[stack[i].left as int] != u16::MAX) by {
        path_entry(offsets, edges, lefts, rights, stack, terminal, i);
    }
    assert forall|i: int, j: int| 0 <= i < j < stack.len() implies #[trigger] path_right(
        edges,
        stack,
        terminal,
        i,
    ) != #[trigger] path_right(edges, stack, terminal, j) by {
        path_entry(offsets, edges, lefts, rights, stack, terminal, i);
        path_entry(offsets, edges, lefts, rights, stack, terminal, j);
        if j + 1 < stack.len() {
            assert(stack[i + 1].left != stack[j + 1].left);
        } else {
            assert(rights[path_right(edges, stack, terminal, i) as int] != rights[terminal as int]);
        }
    }
}

pub(crate) open(in crate::optimal) spec fn path_has_left(
    stack: Seq<DfsFrame>,
    from: int,
    left: int,
) -> bool {
    exists|i: int| from <= i < stack.len() && (#[trigger] stack[i]).left == left
}

pub(crate) open(in crate::optimal) spec fn path_has_right(
    edges: Seq<u16>,
    stack: Seq<DfsFrame>,
    terminal: u16,
    from: int,
    right: int,
) -> bool {
    exists|i: int|
        from <= i < stack.len() && #[trigger] path_right(edges, stack, terminal, i) == right
}

pub(crate) open(in crate::optimal) spec fn path_state(
    initial_left: Seq<u16>,
    initial_right: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    edges: Seq<u16>,
    stack: Seq<DfsFrame>,
    terminal: u16,
    from: int,
) -> bool {
    0 <= from <= stack.len() && lefts.len() == initial_left.len() && rights.len()
        == initial_right.len() && (forall|i: int|
        from <= i < stack.len() ==> #[trigger] lefts[stack[i].left as int] == path_right(
            edges,
            stack,
            terminal,
            i,
        )) && (forall|i: int|
        from <= i < stack.len() ==> #[trigger] rights[path_right(edges, stack, terminal, i) as int]
            == stack[i].left) && (forall|left: int|
        0 <= left < lefts.len() && !path_has_left(stack, from, left) ==> #[trigger] lefts[left]
            == initial_left[left]) && (forall|right: int|
        0 <= right < rights.len() && !path_has_right(edges, stack, terminal, from, right)
            ==> #[trigger] rights[right] == initial_right[right])
}

pub(in crate::optimal) proof fn fold_path_state(
    initial_left: Seq<u16>,
    initial_right: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    edges: Seq<u16>,
    stack: Seq<DfsFrame>,
    terminal: u16,
    from: int,
)
    requires
        0 <= from <= stack.len(),
        lefts.len() == initial_left.len(),
        rights.len() == initial_right.len(),
        forall|i: int|
            from <= i < stack.len() ==> #[trigger] lefts[stack[i].left as int] == path_right(
                edges,
                stack,
                terminal,
                i,
            ),
        forall|i: int|
            from <= i < stack.len() ==> #[trigger] rights[path_right(
                edges,
                stack,
                terminal,
                i,
            ) as int] == stack[i].left,
        forall|left: int|
            0 <= left < lefts.len() && !path_has_left(stack, from, left) ==> #[trigger] lefts[left]
                == initial_left[left],
        forall|right: int|
            0 <= right < rights.len() && !path_has_right(edges, stack, terminal, from, right)
                ==> #[trigger] rights[right] == initial_right[right],
    ensures
        path_state(initial_left, initial_right, lefts, rights, edges, stack, terminal, from),
{
}

pub(in crate::optimal) proof fn path_advance(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    initial_left: Seq<u16>,
    initial_right: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    stack: Seq<DfsFrame>,
    terminal: u16,
    next: int,
)
    requires
        path_valid(offsets, edges, initial_left, initial_right, stack, terminal),
        0 <= next < stack.len(),
        path_state(initial_left, initial_right, lefts, rights, edges, stack, terminal, next + 1),
    ensures
        path_state(
            initial_left,
            initial_right,
            lefts.update(stack[next].left as int, path_right(edges, stack, terminal, next)),
            rights.update(path_right(edges, stack, terminal, next) as int, stack[next].left),
            edges,
            stack,
            terminal,
            next,
        ),
{
    hide(path_links);
    hide(path_right);
    hide(edge_in);
    hide(rows_valid);
    let left = stack[next].left as int;
    let right = path_right(edges, stack, terminal, next) as int;
    assert(0 <= left < lefts.len());
    assert(0 <= right < rights.len());
    let new_lefts = lefts.update(left, right as u16);
    let new_rights = rights.update(right, left as u16);
    assert forall|i: int| next <= i < stack.len() implies #[trigger] new_lefts[stack[i].left as int]
        == path_right(edges, stack, terminal, i) by {
        if i > next {
            assert(stack[i].left != left);
            assert(lefts[stack[i].left as int] == path_right(edges, stack, terminal, i));
        } else {
            assert(new_lefts[left] == path_right(edges, stack, terminal, next));
        }
    }
    assert forall|i: int| next <= i < stack.len() implies #[trigger] new_rights[path_right(
        edges,
        stack,
        terminal,
        i,
    ) as int] == stack[i].left by {
        if i > next {
            assert(path_right(edges, stack, terminal, i) != right);
            assert(rights[path_right(edges, stack, terminal, i) as int] == stack[i].left);
        } else {
            assert(new_rights[right] == stack[next].left);
        }
    }
    assert forall|l: int|
        0 <= l < lefts.len() && !path_has_left(stack, next, l) implies #[trigger] new_lefts[l]
        == initial_left[l] by {
        assert(l != left);
        assert(!path_has_left(stack, next + 1, l));
    }
    assert forall|r: int|
        0 <= r < rights.len() && !path_has_right(
            edges,
            stack,
            terminal,
            next,
            r,
        ) implies #[trigger] new_rights[r] == initial_right[r] by {
        assert(r != right);
        assert(!path_has_right(edges, stack, terminal, next + 1, r));
    }
    fold_path_state(
        initial_left,
        initial_right,
        new_lefts,
        new_rights,
        edges,
        stack,
        terminal,
        next,
    );
}

pub(crate) proof fn matched_one_new(before: Seq<u16>, after: Seq<u16>, changed: int, end: int)
    requires
        before.len() == after.len(),
        0 <= changed < before.len(),
        before[changed] == u16::MAX,
        after[changed] != u16::MAX,
        0 <= end <= before.len(),
        forall|i: int|
            0 <= i < before.len() && i != changed ==> ((#[trigger] before[i]) == u16::MAX <==> (
            #[trigger] after[i]) == u16::MAX),
    ensures
        matched_count(after, end) == matched_count(before, end) + if changed < end {
            1nat
        } else {
            0nat
        },
    decreases end,
{
    if end > 0 {
        matched_one_new(before, after, changed, end - 1);
    }
}

pub(crate) proof fn path_complete(
    offsets: Seq<u16>,
    edges: Seq<u16>,
    initial_left: Seq<u16>,
    initial_right: Seq<u16>,
    lefts: Seq<u16>,
    rights: Seq<u16>,
    stack: Seq<DfsFrame>,
    terminal: u16,
)
    requires
        path_valid(offsets, edges, initial_left, initial_right, stack, terminal),
        path_state(initial_left, initial_right, lefts, rights, edges, stack, terminal, 0),
    ensures
        matching_valid(offsets, edges, lefts, rights),
        matched_preserved(initial_left, lefts),
        matched_preserved(initial_right, rights),
        matched_count(lefts, lefts.len() as int) == matched_count(
            initial_left,
            initial_left.len() as int,
        ) + 1,
{
    hide(edge_in);
    hide(rows_valid);
    hide(path_right);
    hide(matched_count);
    assert forall|left: int| 0 <= left < lefts.len() implies #[trigger] lefts[left] == u16::MAX
        || lefts[left] < rights.len() && rights[lefts[left] as int] == left && edge_in(
        offsets,
        edges,
        left,
        lefts[left] as int,
    ) by {
        if path_has_left(stack, 0, left) {
            let i = choose|i: int| 0 <= i < stack.len() && (#[trigger] stack[i]).left == left;
        } else if initial_left[left] != u16::MAX {
            let right = initial_left[left] as int;
            assert(initial_right[right] == left);
            if path_has_right(edges, stack, terminal, 0, right) {
                let i = choose|i: int|
                    0 <= i < stack.len() && #[trigger] path_right(edges, stack, terminal, i)
                        == right;
                path_entry(offsets, edges, initial_left, initial_right, stack, terminal, i);
                if i + 1 < stack.len() {
                    assert(initial_right[right] == stack[i + 1].left);
                    assert(path_has_left(stack, 0, stack[i + 1].left as int));
                }
            }
            assert(!path_has_right(edges, stack, terminal, 0, right));
        }
    }
    assert forall|right: int| 0 <= right < rights.len() implies #[trigger] rights[right] == u16::MAX
        || rights[right] < lefts.len() && lefts[rights[right] as int] == right by {
        if path_has_right(edges, stack, terminal, 0, right) {
            let i = choose|i: int|
                0 <= i < stack.len() && #[trigger] path_right(edges, stack, terminal, i) == right;
            assert(lefts[stack[i].left as int] == path_right(edges, stack, terminal, i));
            assert(rights[right] == stack[i].left);
        } else if initial_right[right] != u16::MAX {
            let left = initial_right[right] as int;
            assert(initial_left[left] == right);
            if path_has_left(stack, 0, left) {
                let i = choose|i: int| 0 <= i < stack.len() && (#[trigger] stack[i]).left == left;
                if i > 0 {
                    path_entry(offsets, edges, initial_left, initial_right, stack, terminal, i - 1);
                    assert(initial_left[left] == path_right(edges, stack, terminal, i - 1));
                    assert(path_has_right(edges, stack, terminal, 0, right));
                }
            }
            assert(!path_has_left(stack, 0, left));
        }
    }
    assert forall|left: int|
        0 <= left < lefts.len() && initial_left[left] != u16::MAX implies #[trigger] lefts[left]
        != u16::MAX by {
        if path_has_left(stack, 0, left) {
            let i = choose|i: int| 0 <= i < stack.len() && (#[trigger] stack[i]).left == left;
        }
    }
    assert forall|right: int|
        0 <= right < rights.len() && initial_right[right]
            != u16::MAX implies #[trigger] rights[right] != u16::MAX by {
        if path_has_right(edges, stack, terminal, 0, right) {
            let i = choose|i: int|
                0 <= i < stack.len() && #[trigger] path_right(edges, stack, terminal, i) == right;
            assert(lefts[stack[i].left as int] == path_right(edges, stack, terminal, i));
            assert(rights[right] == stack[i].left);
        }
    }
    let root = stack[0].left as int;
    assert forall|left: int| 0 <= left < lefts.len() && left != root implies ((
    #[trigger] initial_left[left]) == u16::MAX <==> (#[trigger] lefts[left]) == u16::MAX) by {
        if path_has_left(stack, 0, left) {
            let i = choose|i: int| 0 <= i < stack.len() && (#[trigger] stack[i]).left == left;
            assert(i > 0);
        }
    }
    matched_one_new(initial_left, lefts, root, lefts.len() as int);
}

fn matching_three_edges_preserves_unvisited_left() {
    let offsets = [0u16, 1, 3, 3];
    let edges = [0u16, 0, 1];
    let adjacency = SparseAdjacencyRef { offsets: &offsets, edges: &edges };
    let mut lefts = [u16::MAX;3];
    let mut rights = [u16::MAX;2];
    #[cfg(reject_match_nonedge)]
    match_free(&adjacency, 0, 1, &mut lefts, &mut rights);
    match_free(&adjacency, 1, 0, &mut lefts, &mut rights);
    #[cfg(reject_match_occupied)]
    match_free(&adjacency, 0, 0, &mut lefts, &mut rights);
    let stack = [DfsFrame { left: 0, next_edge: 1 }, DfsFrame { left: 1, next_edge: 2 }];
    commit_path(&adjacency, &stack, 1, &mut lefts, &mut rights);
    assert(lefts@[stack@[0].left as int] == path_right(edges@, stack@, 1, 0));
    assert(lefts@[stack@[1].left as int] == path_right(edges@, stack@, 1, 1));
    assert(lefts@ =~= seq![0u16, 1, u16::MAX]);
    assert(rights@ =~= seq![0u16, 1]);
    reveal_with_fuel(matched_count, 4);
    assert(matched_count(lefts@, 3) == 2);
    #[cfg(reject_match_flip_loss)]
    assert(lefts[1] == 0);
    #[cfg(reject_match_frame)]
    assert(lefts[2] != u16::MAX);
}

#[verifier::spinoff_prover]
fn commit_five_edge_path_preserves_other_left() {
    let offsets = [0u16, 1, 3, 5, 5];
    let edges = [0u16, 0, 1, 1, 2];
    let adjacency = SparseAdjacencyRef { offsets: &offsets, edges: &edges };
    let mut lefts = [u16::MAX, 0, 1, u16::MAX];
    let mut rights = [1u16, 2, u16::MAX];
    let mut stack = [
        DfsFrame { left: 0, next_edge: 1 },
        DfsFrame { left: 1, next_edge: 3 },
        DfsFrame { left: 2, next_edge: 3 },
    ];
    #[cfg(reject_path_link)]
    {
        stack[1].next_edge = 2;
    }
    commit_path(&adjacency, &stack, 2, &mut lefts, &mut rights);
    assert(lefts@[stack@[0].left as int] == path_right(edges@, stack@, 2, 0));
    assert(lefts@[stack@[1].left as int] == path_right(edges@, stack@, 2, 1));
    assert(lefts@[stack@[2].left as int] == path_right(edges@, stack@, 2, 2));
    assert(!path_has_left(stack@, 0, 3));
    assert(lefts@ =~= seq![0u16, 1, 2, u16::MAX]);
    assert(rights@ =~= seq![0u16, 1, 2]);
    reveal_with_fuel(matched_count, 5);
    assert(matched_count(lefts@, 4) == 3);
    #[cfg(reject_path_count)]
    assert(matched_count(lefts@, 4) == 2) by (nonlinear_arith)
        requires
            matched_count(lefts@, 4) == 3,
    ;
    #[cfg(reject_path_frame)]
    assert(lefts[3] != u16::MAX);
}

fn real_single_conflict_selection() {
    let horizontal = [ValuedChord::on_axis::<true>(2, 1, 3, 1)];
    let vertical = [ValuedChord::on_axis::<false>(2, 1, 3, 1)];
    let offsets = [0u16, 1];
    let edges = [0u16];

    let adjacency = SparseAdjacencyRef { offsets: &offsets, edges: &edges };
    let mut scratch = HkScratch::new();
    let mut left = ChordBuffer::<u16>::new(0);
    let mut right = ChordBuffer::<u16>::new(0);
    scratch.transpose_offsets.clear();
    scratch.transpose_edges.clear();
    scratch.transpose_offsets.push(0);
    scratch.transpose_offsets.push(1);
    scratch.transpose_edges.push(0);
    scratch.pair_left.clear();
    scratch.pair_right.clear();
    scratch.pair_right.resize(vertical.len(), u16::MAX);
    scratch.pair_left.resize(horizontal.len(), u16::MAX);
    select_from_graph(&horizontal, &vertical, &adjacency, &mut scratch, &mut left, &mut right);
    proof {
        crate::optimal::hk::levels_proof::ids_bound(left@, 1nat);
        crate::optimal::hk::levels_proof::ids_bound(right@, 1nat);
        index_set_view(left@);
        index_set_view(right@);
        assert(index_independent(horizontal@, vertical@, set![0int], Set::empty()));
        assert(left@.len() + right@.len() >= 1);
        if left@.len() > 0 && right@.len() > 0 {
            assert(left@[0] == 0 && right@[0] == 0);
            assert(index_set(left@).contains(0) && index_set(right@).contains(0));
            assert(!crate::optimal::graph::proof::closed_conflict(horizontal@[0], vertical@[0]));
            assert(false);
        }
        assert(left@.len() + right@.len() == 1);
        assert(index_independent(horizontal@, vertical@, Set::empty(), index_domain(1)));
        crate::optimal::hk::cover_proof::vertices_view(1);
        assert(index_maximum(horizontal@, vertical@, Set::empty(), index_domain(1)));
        assert(index_maximum(horizontal@, vertical@, set![0int], Set::empty()));
        assert(index_set(right@).subset_of(Set::empty()));
        assert(index_set(right@) =~= Set::<int>::empty());
        assert(left@.len() == 1 && right@.len() == 0);
        #[cfg(reject_maximum_empty)]
        assert(left@.len() + right@.len() == 0);
        #[cfg(reject_maximum_conflict)]
        assert(left@.len() + right@.len() == 2);
        #[cfg(reject_canonical_left_tie)]
        assert(left@.len() == 0);
    }
}

fn real_incomplete_left_chooses_minimum_right() {
    let horizontal = [
        ValuedChord::on_axis::<true>(2, 1, 3, 1),
        ValuedChord::on_axis::<true>(5, 1, 3, 1),
    ];
    let vertical = [ValuedChord::on_axis::<false>(2, 1, 3, 1)];
    let offsets = [0u16, 1, 1];
    let edges = [0u16];

    let adjacency = SparseAdjacencyRef { offsets: &offsets, edges: &edges };
    let mut scratch = HkScratch::new();
    let mut left = ChordBuffer::<u16>::new(0);
    let mut right = ChordBuffer::<u16>::new(0);
    scratch.transpose_offsets.clear();
    scratch.transpose_edges.clear();
    scratch.transpose_offsets.push(0);
    scratch.transpose_offsets.push(1);
    scratch.transpose_edges.push(0);
    scratch.pair_left.clear();
    scratch.pair_right.clear();
    scratch.pair_right.resize(vertical.len(), u16::MAX);
    scratch.pair_left.resize(horizontal.len(), u16::MAX);
    select_from_graph(&horizontal, &vertical, &adjacency, &mut scratch, &mut left, &mut right);
    proof {
        crate::optimal::hk::cover_proof::vertices_view(2);
        crate::optimal::hk::cover_proof::vertices_view(1);
        index_set_view(left@);
        index_set_view(right@);
        assert(index_independent(horizontal@, vertical@, index_domain(2), Set::empty()));
        assert(left@.len() + right@.len() >= 2);
        assert(!index_maximum(horizontal@, vertical@, Set::empty(), index_domain(1)));
        assert forall|other_left: Set<int>, other_right: Set<int>| #[trigger]
            index_independent(
                horizontal@,
                vertical@,
                other_left,
                other_right,
            ) implies other_left.len() + other_right.len() <= 2 by {
            assert(other_left.subset_of(index_domain(2)) && other_right.subset_of(index_domain(1)));
            vstd::set_lib::lemma_len_subset(other_left, index_domain(2));
            vstd::set_lib::lemma_len_subset(other_right, index_domain(1));
            if other_left.len() == 2 && other_right.len() == 1 {
                vstd::set_lib::lemma_subset_equality(other_left, index_domain(2));
                vstd::set_lib::lemma_subset_equality(other_right, index_domain(1));
                assert(other_left.contains(0) && other_right.contains(0));
                assert(!crate::optimal::graph::proof::closed_conflict(
                    horizontal@[0],
                    vertical@[0],
                ));
                assert(false);
            }
        }
        assert(index_maximum(horizontal@, vertical@, index_domain(2), Set::empty()));
        assert(index_set(right@).subset_of(Set::empty()));
        assert(index_set(right@) =~= Set::<int>::empty());
        if right@.len() > 0 {
            assert(index_set(right@).contains(right@[0] as int));
            assert(false);
        }
        assert(right@.len() == 0);
        #[cfg(reject_canonical_extra_right)]
        assert(right@.len() > 0);
    }
}

} // verus!
}
#[cfg(verus_only)]
mod negative_checks {
    use super::proof::*;
    use super::*;
    verus! {

proof fn transpose_example() {
    broadcast use vstd::seq_lib::group_seq_properties;

    let o = seq![0u16, 2, 3];
    let e = seq![1u16, 0, 1];
    let t = seq![0u16, 1, 3, 3];
    let u = seq![0u16, 0, 1];
    assert(rows_valid(o, 3));
    assert(rows_valid(t, 3));
    assert forall|i: int, j: int|
        #![trigger edge_in(o,e,i,j)]
        #![trigger edge_in(t,u,j,i)]
        0 <= i < 2 && 0 <= j < 3 implies (edge_in(o, e, i, j) <==> edge_in(t, u, j, i)) by {
        if i == 0 {
            assert(e.subrange(o[i] as int, o[i + 1] as int) =~= seq![1u16, 0]);
        } else {
            assert(e.subrange(o[i] as int, o[i + 1] as int) =~= seq![1u16]);
        }
        if j == 0 {
            assert(u.subrange(t[j] as int, t[j + 1] as int) =~= seq![0u16]);
        } else if j == 1 {
            assert(u.subrange(t[j] as int, t[j + 1] as int) =~= seq![0u16, 1]);
        } else {
            assert(u.subrange(t[j] as int, t[j + 1] as int) =~= Seq::<u16>::empty());
        }
    }
    assert(transposed(o, e, t, u, 3));
    #[cfg(reject_transpose_degree)]
    assert(transposed(o, e, seq![0u16, 1, 2, 3], u, 3));
    #[cfg(reject_transpose_row_start)]
    assert(transposed(o, e, seq![0u16, 0, 3, 3], u, 3));
    #[cfg(reject_transpose_edge)]
    assert(transposed(o, e, t, seq![0u16, 0, 0], 3));
}

#[cfg(reject_right_order_duplicate)]
proof fn reject_right_order_duplicate(ids: Seq<u16>)
    requires
        valid_indices(ids, 1953),
        ids.len() >= 2,
{
    assert(ids[0] == ids[1]);
}

} // verus!
}
