//! 原生叶修改的擦除语义；每个生产批内核分别连接其逐槽覆盖规范。
use super::*;
use crate::write::patch::proof as patch;
use crate::{node::proof as node, state};
use vstd::prelude::*;

verus! {

pub(crate) struct BuiltSource {
    pub pools: state::Pools,
    pub roots: Seq<Child>,
    pub lod: u8,
}

pub(crate) enum Payload {
    Uniform(u32),
    Dense(Seq<u32>),
    Built(BuiltSource, int),
    Patch(spec_fn(Seq<u32>) -> Seq<u32>),
}

pub(crate) struct EditModel {
    pub path: u64,
    pub lod: u8,
    pub payload: Payload,
}

pub(crate) open(in super::super) spec fn edit_view<P: LeafPatch>(edit: Edit<P>) -> EditModel {
    EditModel {
        path: crate::morton::proof::value(edit.path),
        lod: edit.lod,
        payload: match edit.data {
            EditData::Uniform(value) => Payload::Uniform(value),
            EditData::Dense(values) => Payload::Dense(values@),
            EditData::Built { tree, part } => super::super::built::proof::part_view(
                tree,
                part as int,
            ),
            EditData::Patch(patch) => Payload::Patch(|before: Seq<u32>| patch.effect(before)),
        },
    }
}

pub(crate) open(in super::super) spec fn edit_ready<P: LeafPatch>(edit: Edit<P>) -> bool {
    edit.lod <= 10 && match edit.data {
        EditData::Uniform(_) => true,
        EditData::Dense(values) => values@.len() == state::span(edit.lod as nat),
        EditData::Built { tree, part } => super::super::import::proof::source_valid(tree)
            && edit.lod == tree.lod->Some_0 / 2 && part < super::super::import::proof::parts(
            tree.lod->Some_0,
        ),
        EditData::Patch(patch) => edit.lod == 1 && patch.valid(),
    }
}

pub(crate) open spec fn same_edit(actual: EditModel, expected: EditModel) -> bool {
    actual.path == expected.path && actual.lod == expected.lod && match (
        actual.payload,
        expected.payload,
    ) {
        (Payload::Uniform(a), Payload::Uniform(b)) => a == b,
        (Payload::Dense(a), Payload::Dense(b)) => a == b,
        (Payload::Built(a, part_a), Payload::Built(b, part_b)) => a == b && part_a == part_b,
        (Payload::Patch(a), Payload::Patch(b)) => forall|before: Seq<u32>|
            before.len() == 64 ==> a(before) == b(before),
        _ => false,
    }
}

pub(crate) open spec fn scope(edit: EditModel) -> int {
    state::span(edit.lod as nat) as int
}

pub(crate) open spec fn base(edit: EditModel) -> int {
    (edit.path as int / scope(edit)) * scope(edit)
}

pub(crate) open spec fn end(edit: EditModel) -> int {
    base(edit) + scope(edit)
}

pub(crate) open spec fn covers(edit: EditModel, path: int) -> bool {
    base(edit) <= path < end(edit)
}

pub(crate) open spec fn edit_shape(edit: EditModel) -> bool {
    edit.lod <= 10 && edit.path < 0x1000_0000_0000_0000u64 && match edit.payload {
        Payload::Uniform(_) => true,
        Payload::Dense(values) => values.len() == state::span(edit.lod as nat),
        Payload::Built(source, part) => 2 <= source.lod <= 20 && source.lod / 2 == edit.lod
            && source.roots.len() == 8 && 0 <= part < if source.lod % 2 == 0 {
            1int
        } else {
            8int
        },
        Payload::Patch(_) => edit.lod == 1,
    }
}

pub(crate) open spec fn built_continuation(previous: EditModel, current: EditModel) -> bool {
    match current.payload {
        Payload::Built(source, part) => part == 0 || match previous.payload {
            Payload::Built(old_source, old_part) => old_source == source && old_part + 1 == part
                && previous.lod == current.lod,
            _ => false,
        },
        _ => true,
    }
}

pub(crate) open spec fn stream_ordered(edits: Seq<EditModel>) -> bool {
    (forall|i: int| 0 <= i < edits.len() ==> #[trigger] edit_shape(edits[i])) && (forall|i: int|
        0 <= i && i + 1 < edits.len() ==> end(#[trigger] edits[i]) <= base(edits[i + 1])) && (
    edits.len() > 0 ==> match edits[0].payload {
        Payload::Built(_, part) => part == 0,
        _ => true,
    }) && (forall|i: int|
        0 < i < edits.len() ==> #[trigger] built_continuation(edits[i - 1], edits[i]))
}

pub(crate) open spec fn payload_value(
    edit: EditModel,
    initial: spec_fn(int) -> u32,
    path: int,
) -> u32 {
    let offset = path - base(edit);
    match edit.payload {
        Payload::Uniform(value) => value,
        Payload::Dense(values) => if 0 <= offset < values.len() {
            values[offset]
        } else {
            0
        },
        Payload::Built(source, part) => if 0 <= part < source.roots.len() {
            state::eval(source.pools, source.roots[part], edit.lod as nat, offset)
        } else {
            0
        },
        Payload::Patch(patch) => {
            let values = patch(Seq::new(64, |i: int| initial(base(edit) + i)));
            if 0 <= offset < values.len() {
                values[offset]
            } else {
                0
            }
        },
    }
}

pub(crate) open spec fn stream_effect(
    edits: Seq<EditModel>,
    initial: spec_fn(int) -> u32,
    path: int,
    count: nat,
) -> u32
    recommends
        count <= edits.len(),
    decreases count,
{
    if count == 0 {
        initial(path)
    } else {
        let edit = edits[(count - 1) as int];
        if covers(edit, path) {
            payload_value(edit, initial, path)
        } else {
            stream_effect(edits, initial, path, (count - 1) as nat)
        }
    }
}

/// 两段各自从合法首项开始，边界互不重叠时可拼接；Built 的首段仍为 0。
pub(crate) proof fn append_ordered(prefix: Seq<EditModel>, suffix: Seq<EditModel>)
    requires
        prefix.len() > 0,
        stream_ordered(prefix),
        stream_ordered(suffix),
        suffix.len() > 0 ==> end(prefix.last()) <= base(suffix[0]),
    ensures
        stream_ordered(prefix + suffix),
{
    broadcast use vstd::seq_lib::group_seq_properties;

    let joined = prefix + suffix;
    assert forall|i: int| 0 <= i < joined.len() implies #[trigger] edit_shape(joined[i]) by {
        if i < prefix.len() {
            assert(joined[i] == prefix[i]);
        } else {
            assert(joined[i] == suffix[i - prefix.len()]);
        }
    }
    assert forall|i: int| 0 <= i && i + 1 < joined.len() implies end(#[trigger] joined[i]) <= base(
        joined[i + 1],
    ) by {
        if i + 1 < prefix.len() {
            assert(joined[i] == prefix[i] && joined[i + 1] == prefix[i + 1]);
        } else if i + 1 == prefix.len() {
            assert(joined[i] == prefix.last() && joined[i + 1] == suffix[0]);
        } else {
            assert(joined[i] == suffix[i - prefix.len()] && joined[i + 1] == suffix[i + 1
                - prefix.len()]);
        }
    }
    assert forall|i: int| 0 < i < joined.len() implies #[trigger] built_continuation(
        joined[i - 1],
        joined[i],
    ) by {
        if i < prefix.len() {
            assert(joined[i - 1] == prefix[i - 1] && joined[i] == prefix[i]);
        } else if i == prefix.len() {
            assert(joined[i] == suffix[0]);
            if let Payload::Built(_, part) = suffix[0].payload {
                assert(part == 0);
            }
        } else {
            let j = i - prefix.len();
            assert(joined[i - 1] == suffix[j - 1] && joined[i] == suffix[j]);
        }
    }
    assert(joined[0] == prefix[0]);
}

pub(crate) open spec fn stream_hits(edits: Seq<EditModel>, point: int) -> bool {
    exists|i: int| 0 <= i < edits.len() && #[trigger] covers(edits[i], point)
}

proof fn stream_prefix(
    a: Seq<EditModel>,
    b: Seq<EditModel>,
    initial: spec_fn(int) -> u32,
    point: int,
    count: nat,
)
    requires
        count <= a.len(),
        count <= b.len(),
        forall|i: int| 0 <= i < count ==> #[trigger] a[i] == b[i],
    ensures
        stream_effect(a, initial, point, count) == stream_effect(b, initial, point, count),
    decreases count,
{
    if count > 0 {
        assert(a[(count - 1) as int] == b[(count - 1) as int]);
        stream_prefix(a, b, initial, point, (count - 1) as nat);
    }
}

pub(crate) proof fn stream_no_cover(edits: Seq<EditModel>, initial: spec_fn(int) -> u32, point: int)
    requires
        forall|i: int| 0 <= i < edits.len() ==> !#[trigger] covers(edits[i], point),
    ensures
        stream_effect(edits, initial, point, edits.len()) == initial(point),
    decreases edits.len(),
{
    if edits.len() > 0 {
        let prefix = edits.drop_last();
        stream_no_cover(prefix, initial, point);
        stream_prefix(edits, prefix, initial, point, prefix.len());
    }
}

/// 每个编辑仍从同一初始视图取值。随后覆盖该点的编辑决定其最终值。
pub(crate) proof fn append_value(
    a: Seq<EditModel>,
    b: Seq<EditModel>,
    initial: spec_fn(int) -> u32,
    point: int,
)
    ensures
        stream_effect(a + b, initial, point, a.len() + b.len()) == if stream_hits(b, point) {
            stream_effect(b, initial, point, b.len())
        } else {
            stream_effect(a, initial, point, a.len())
        },
    decreases b.len(),
{
    broadcast use vstd::seq_lib::group_seq_properties;

    if b.len() == 0 {
        assert(a + b =~= a);
    } else {
        let prefix = b.drop_last();
        append_value(a, prefix, initial, point);
        stream_prefix(a + b, a + prefix, initial, point, a.len() + prefix.len());
        stream_prefix(b, prefix, initial, point, prefix.len());
        assert(stream_hits(b, point) == (stream_hits(prefix, point) || covers(b.last(), point)))
            by {
            if stream_hits(b, point) {
                let i = choose|i: int| 0 <= i < b.len() && covers(b[i], point);
                if i < prefix.len() {
                    assert(prefix[i] == b[i]);
                }
            }
            if stream_hits(prefix, point) {
                let i = choose|i: int| 0 <= i < prefix.len() && covers(prefix[i], point);
                assert(prefix[i] == b[i]);
            }
        }
    }
}

pub(crate) proof fn stream_prepend(
    head: EditModel,
    tail: Seq<EditModel>,
    initial: spec_fn(int) -> u32,
    point: int,
)
    ensures
        stream_effect(seq![head] + tail, initial, point, tail.len() + 1) == if stream_hits(
            tail,
            point,
        ) {
            stream_effect(tail, initial, point, tail.len())
        } else if covers(head, point) {
            payload_value(head, initial, point)
        } else {
            initial(point)
        },
{
    append_value(seq![head], tail, initial, point);
    reveal_with_fuel(stream_effect, 2);
}

pub(crate) proof fn stream_skip_head(
    head: EditModel,
    tail: Seq<EditModel>,
    initial: spec_fn(int) -> u32,
    point: int,
)
    requires
        !covers(head, point),
    ensures
        stream_effect(seq![head] + tail, initial, point, tail.len() + 1) == stream_effect(
            tail,
            initial,
            point,
            tail.len(),
        ),
{
    stream_prepend(head, tail, initial, point);
    if !stream_hits(tail, point) {
        stream_no_cover(tail, initial, point);
    }
}

proof fn later_edit(edits: Seq<EditModel>, i: int)
    requires
        stream_ordered(edits),
        0 <= i < edits.len(),
    ensures
        base(edits[i]) >= base(edits[0]),
    decreases i,
{
    if i > 0 {
        later_edit(edits, i - 1);
        crate::canonical::span_positive(edits[i - 1].lod as nat);
    }
}

pub(crate) proof fn stream_before(edits: Seq<EditModel>, initial: spec_fn(int) -> u32, point: int)
    requires
        stream_ordered(edits),
        edits.len() == 0 || point < base(edits[0]),
    ensures
        !stream_hits(edits, point),
        stream_effect(edits, initial, point, edits.len()) == initial(point),
{
    assert forall|i: int| 0 <= i < edits.len() implies !#[trigger] covers(edits[i], point) by {
        later_edit(edits, i);
    }
    stream_no_cover(edits, initial, point);
}

pub(crate) proof fn stream_head_hit(
    head: EditModel,
    tail: Seq<EditModel>,
    initial: spec_fn(int) -> u32,
    point: int,
)
    requires
        covers(head, point),
        stream_ordered(tail),
        tail.len() > 0 ==> end(head) <= base(tail[0]),
    ensures
        stream_effect(seq![head] + tail, initial, point, tail.len() + 1) == payload_value(
            head,
            initial,
            point,
        ),
{
    stream_before(tail, initial, point);
    stream_prepend(head, tail, initial, point);
}

pub(crate) trait PatchModel {
    spec fn valid(self) -> bool;

    spec fn effect(self, before: Seq<u32>) -> Seq<u32>;
}

pub(crate) trait StreamModel {
    spec fn stream_valid(&self) -> bool;

    spec fn remaining(&self) -> Seq<EditModel>;
}

pub(in crate::write) open(in crate::write) spec fn replacement_valid<P: LeafPatch>(
    replacement: Replacement<P>,
) -> bool {
    match replacement {
        Replacement::Value(_) => true,
        Replacement::Patch(patch) => patch.valid(),
    }
}

pub(in crate::write) open(in crate::write) spec fn replacement_kept<P: LeafPatch>(
    replacement: Replacement<P>,
    child: Child,
) -> bool {
    match child {
        Child::Ptr(_) => false,
        Child::Leaf(value) => match replacement {
            Replacement::Value(other) => other == child,
            Replacement::Patch(patch) => patch.effect(Seq::new(64, |i: int| value)) == Seq::new(
                64,
                |i: int| value,
            ),
        },
    }
}

pub(in crate::write) open(in crate::write) spec fn resolved<P: LeafPatch>(
    before: state::Pools,
    after: state::Pools,
    replacement: Replacement<P>,
    original: Child,
    result: Result<Child, Error>,
) -> bool {
    match replacement {
        Replacement::Value(child) => result == Ok(child) && before == after,
        Replacement::Patch(patch) => result is Ok ==> patch.effect(
            leaf_values(before, original),
        ).len() == 64 && state::child_valid(after, result->Ok_0, 1)
            && super::super::commit::proof::image(after[0], result->Ok_0) == Seq::new(
            64,
            |i: int| Child::Leaf(patch.effect(leaf_values(before, original))[i]),
        ),
    }
}

pub(crate) open spec fn leaf_values(pools: state::Pools, child: Child) -> Seq<u32> {
    match child {
        Child::Leaf(value) => Seq::new(64, |i: int| value),
        Child::Ptr(index) => {
            let k = node::idx(index);
            if pools.len() > 0 && state::occupied(pools[0], k) {
                Seq::new(
                    64,
                    |i: int|
                        match pools[0].nodes[k]->Some_0[i] {
                            Child::Leaf(value) => value,
                            Child::Ptr(_) => 0,
                        },
                )
            } else {
                Seq::new(64, |i: int| 0)
            }
        },
    }
}

pub(crate) proof fn leaf_image(pools: state::Pools, child: Child)
    requires
        state::valid_pools(pools),
        state::child_valid(pools, child, 1),
    ensures
        super::super::commit::proof::image(pools[0], child) == Seq::new(
            64,
            |i: int| Child::Leaf(leaf_values(pools, child)[i]),
        ),
{
    match child {
        Child::Leaf(_) => {},
        Child::Ptr(index) => {
            let row = pools[0].nodes[node::idx(index)]->Some_0;
            assert(state::occupied(pools[0], node::idx(index)));
            assert forall|i: int| 0 <= i < 64 implies #[trigger] row[i] is Leaf by {
                assert(state::child_valid(pools, row[i], 0));
            }
            assert(row =~= Seq::new(64, |i: int| Child::Leaf(leaf_values(pools, child)[i])));
        },
    }
}

pub(crate) proof fn decoded_leaf(
    pools: state::Pools,
    view: crate::node::NodeRef,
    index: crate::NodeIdx,
)
    requires
        state::valid_pools(pools),
        state::live(pools[0], node::idx(index)),
        node::ref_children(view) == pools[0].nodes[node::idx(index)]->Some_0,
    ensures
        node::values(*view.values) == leaf_values(pools, Child::Ptr(index)),
{
    let row = node::ref_children(view);
    assert(state::occupied(pools[0], node::idx(index)));
    assert forall|i: int| 0 <= i < 64 implies #[trigger] node::values(*view.values)[i]
        == leaf_values(pools, Child::Ptr(index))[i] by {
        assert(state::child_valid(pools, row[i], 0));
        assert(row[i] is Leaf);
    }
    assert(node::values(*view.values) =~= leaf_values(pools, Child::Ptr(index)));
}

impl PatchModel for &[SetCell] {
    open(crate) spec fn valid(self) -> bool {
        true
    }

    open(crate) spec fn effect(self, before: Seq<u32>) -> Seq<u32> {
        patch::apply(before, self@, self@.len())
    }
}

impl PatchModel for &[DenseRegion<'_>] {
    open(crate) spec fn valid(self) -> bool {
        patch::leaf_regions(self@)
    }

    open(crate) spec fn effect(self, before: Seq<u32>) -> Seq<u32> {
        patch::dense_apply(before, self@, self@.len())
    }
}

impl PatchModel for Infallible {
    open(crate) spec fn valid(self) -> bool {
        false
    }

    open(crate) spec fn effect(self, before: Seq<u32>) -> Seq<u32> {
        before
    }
}

} // verus!
