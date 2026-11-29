//! 局部树叶片的直接覆盖；Ptr 导入另由分层映射连接。
use super::super::dense_chunks::proof as dense;
use super::super::ordered::proof::{BuiltSource, EditModel, PatchModel, Payload, StreamModel};
use super::super::proof::BatchModel;
use super::*;
use vstd::arithmetic::power2::*;
use vstd::prelude::*;
pub(crate) mod stream_proof {
    //! 独立局部树覆盖与惰性原生流的对应；只有完整输入要求首段缓存协议。
    use super::*;
    use crate::write::{
        fill_uniform::{UniformFill, proof as fill},
        ordered::proof as ordered,
        set_cells::proof as cells,
    };
    use crate::{morton::proof as morton, state};
    use vstd::prelude::*;

    verus! {

broadcast use vstd::seq_lib::group_seq_properties;

pub(super) open spec fn part_edit(region: BuiltRegion, part: nat) -> EditModel {
    EditModel {
        path: dense::path(morton::value(region.path), lod(region.tree), part as u64),
        lod: lod(region.tree) / 2,
        payload: part_view(region.tree, part as int),
    }
}

pub(super) open spec fn block(region: BuiltRegion, part: nat) -> Seq<EditModel> {
    Seq::new(
        (root_count(lod(region.tree)) - part) as nat,
        |i: int| part_edit(region, (part + i) as nat),
    )
}

proof fn geometry(region: BuiltRegion, part: nat)
    requires
        ready(region),
        !small(region.tree),
        part < root_count(lod(region.tree)),
    ensures
        ordered::edit_shape(part_edit(region, part)),
        state::span((lod(region.tree) / 2) as nat) > 0,
        ordered::base(part_edit(region, part)) == morton::value(region.path) as int + part
            * state::span((lod(region.tree) / 2) as nat),
        ordered::end(part_edit(region, part)) == morton::value(region.path) as int + (part + 1)
            * state::span((lod(region.tree) / 2) as nat),
        root_count(lod(region.tree)) * state::span((lod(region.tree) / 2) as nat)
            == crate::write::validate::proof::size(lod(region.tree)),
{
    let uniform = UniformFill { path: region.path, lod: lod(region.tree), data: 0 };
    let code = morton::value(region.path);
    let mask = (crate::write::validate::proof::size(lod(region.tree)) - 1) as u64;
    assert(code & !mask == code) by (bit_vector)
        requires
            code & mask == 0,
    ;
    assert(crate::write::validate::proof::base(uniform) == code);
    fill::part_geometry(uniform, part);
    assert(2 <= lod(region.tree) <= 20);
    assert(part_edit(region, part).path == fill::part_edit(uniform, part).path);
}

proof fn part_value(region: BuiltRegion, part: nat, initial: spec_fn(int) -> u32, point: int)
    requires
        ready(region),
        !small(region.tree),
        part < root_count(lod(region.tree)),
        ordered::covers(part_edit(region, part), point),
    ensures
        ordered::payload_value(part_edit(region, part), initial, point) == tree_value(
            region.tree,
            point - morton::value(region.path) as int,
        ),
{
    geometry(region, part);
    let width = state::span((lod(region.tree) / 2) as nat) as int;
    let local = point - ordered::base(part_edit(region, part));
    vstd::arithmetic::div_mod::lemma_fundamental_div_mod_converse(
        point - morton::value(region.path) as int,
        width,
        part as int,
        local,
    );
}

proof fn block_value(
    region: BuiltRegion,
    part: nat,
    initial: spec_fn(int) -> u32,
    point: int,
    count: nat,
)
    requires
        ready(region),
        !small(region.tree),
        part < root_count(lod(region.tree)),
        count <= block(region, part).len(),
    ensures
        ordered::stream_effect(block(region, part), initial, point, count) == if morton::value(
            region.path,
        ) as int + part * state::span((lod(region.tree) / 2) as nat) <= point < morton::value(
            region.path,
        ) as int + (part + count) * state::span((lod(region.tree) / 2) as nat) {
            tree_value(region.tree, point - morton::value(region.path) as int)
        } else {
            initial(point)
        },
    decreases count,
{
    if count > 0 {
        block_value(region, part, initial, point, (count - 1) as nat);
        let last = (part + count - 1) as nat;
        geometry(region, part);
        geometry(region, last);
        assert(block(region, part)[(count - 1) as int] == part_edit(region, last));
        if ordered::covers(part_edit(region, last), point) {
            part_value(region, last, initial, point);
        }
        let width = state::span((lod(region.tree) / 2) as nat);
        assert(part * width <= last * width) by (nonlinear_arith)
            requires
                part <= last,
        ;
    }
}

proof fn block_ordered(region: BuiltRegion)
    requires
        ready(region),
        !small(region.tree),
    ensures
        ordered::stream_ordered(block(region, 0)),
        block(region, 0).len() > 0,
        ordered::base(block(region, 0)[0]) == morton::value(region.path),
        ordered::end(block(region, 0).last()) == region_end(region),
{
    let output = block(region, 0);
    let n = root_count(lod(region.tree));
    assert forall|i: int| 0 <= i < output.len() implies #[trigger] ordered::edit_shape(
        output[i],
    ) by {
        geometry(region, i as nat);
    }
    assert forall|i: int| 0 <= i && i + 1 < output.len() implies ordered::end(#[trigger] output[i])
        <= ordered::base(output[i + 1]) by {
        geometry(region, i as nat);
        geometry(region, (i + 1) as nat);
    }
    assert forall|i: int| 0 <= i < output.len() implies if i == 0 {
        match output[i].payload {
            Payload::Built(_, p) => p == 0,
            _ => true,
        }
    } else {
        #[trigger] ordered::built_continuation(output[i - 1], output[i])
    } by {}
    geometry(region, 0);
    geometry(region, (n - 1) as nat);
}

proof fn split_high(regions: Seq<BuiltRegion>, part: nat)
    requires
        batch_prefix(regions, regions.len()),
        regions.len() > 0,
        !small(regions[0].tree),
        part < root_count(lod(regions[0].tree)),
    ensures
        stream(regions, part) == block(regions[0], part) + stream(regions.drop_first(), 0),
    decreases root_count(lod(regions[0].tree)) - part,
{
    assert(batch_at(regions, 0));
    assert(group(regions, 1));
    group_found(regions, 1);
    assert(regions.subrange(0, 1) =~= seq![regions[0]]);
    assert(regions.subrange(1, regions.len() as int) =~= regions.drop_first());
    if part + 1 < root_count(lod(regions[0].tree)) {
        split_high(regions, part + 1);
        assert(block(regions[0], part) =~= seq![part_edit(regions[0], part)] + block(
            regions[0],
            part + 1,
        ));
        assert(seq![part_edit(regions[0], part)] + (block(regions[0], part + 1) + stream(
            regions.drop_first(),
            0,
        )) =~= (seq![part_edit(regions[0], part)] + block(regions[0], part + 1)) + stream(
            regions.drop_first(),
            0,
        ));
    } else {
        assert(block(regions[0], part) =~= seq![part_edit(regions[0], part)]);
    }
}

proof fn suffix(regions: Seq<BuiltRegion>, start: nat)
    requires
        healthy(regions),
        batch_prefix(regions, regions.len()),
        start <= regions.len(),
    ensures
        healthy(regions.subrange(start as int, regions.len() as int)),
        batch_prefix(
            regions.subrange(start as int, regions.len() as int),
            (regions.len() - start) as nat,
        ),
{
    let rest = regions.subrange(start as int, regions.len() as int);
    assert forall|i: nat| i < rest.len() implies #[trigger] batch_at(rest, i) by {
        assert(batch_at(regions, start + i));
    }
}

spec fn source_domains(regions: Seq<BuiltRegion>) -> bool {
    forall|i: int|
        0 <= i < regions.len() ==> #[trigger] ready(regions[i])
            && crate::write::import::proof::source_valid(regions[i].tree)
}

proof fn sources(regions: Seq<BuiltRegion>)
    requires
        healthy(regions),
        batch_prefix(regions, regions.len()),
    ensures
        source_domains(regions),
{
    assert forall|i: int| 0 <= i < regions.len() implies #[trigger] ready(regions[i])
        && crate::write::import::proof::source_valid(regions[i].tree) by {
        assert(batch_at(regions, i as nat));
        assert(regions[i].tree.valid_local());
    }
}

proof fn later_region(regions: Seq<BuiltRegion>, left: nat, right: nat)
    requires
        batch_prefix(regions, regions.len()),
        left < right < regions.len(),
    ensures
        morton::value(regions[right as int].path) as int >= region_end(regions[left as int]),
    decreases right - left,
{
    assert(batch_at(regions, right));
    if right > left + 1 {
        later_region(regions, left, (right - 1) as nat);
        assert(batch_at(regions, (right - 1) as nat));
        crate::write::validate::proof::span_safe(lod(regions[(right - 1) as int].tree));
    }
}

proof fn high_aligned(region: BuiltRegion)
    requires
        ready(region),
        !small(region.tree),
    ensures
        morton::value(region.path) % 64 == 0,
{
    let code = morton::value(region.path);
    let l = lod(region.tree);
    let bits = (l as u32 * 3) as u32;
    assert(code & 63 == 0) by (bit_vector)
        requires
            2u8 <= l <= 20u8,
            bits == (l as u32 * 3u32) as u32,
            code & (((1u64 << bits) - 1u64) as u64) == 0,
    ;
    crate::write::patch::proof::slot_bits(code);
}

proof fn low_size(region: BuiltRegion)
    requires
        ready(region),
        small(region.tree),
    ensures
        region_end(region) == morton::value(region.path) as int + count(region.tree),
        count(region.tree) > 0,
{
    let l = lod(region.tree);
    let bits = (l as u32 * 3) as u32;
    if l == 0 {
        assert(1u64 << bits == 1u64) by (bit_vector)
            requires
                bits == 0u32,
        ;
    } else {
        assert(l == 1);
        assert(1u64 << bits == 8u64) by (bit_vector)
            requires
                bits == 3u32,
        ;
    }
}

proof fn group_scan(regions: Seq<BuiltRegion>, limit: nat)
    requires
        0 < limit <= regions.len(),
        small(regions[0].tree),
        forall|i: int|
            0 <= i < limit ==> #[trigger] small(regions[i].tree) && morton::value(regions[i].path)
                >> 6 == morton::value(regions[0].path) >> 6,
    ensures
        group(regions, group_end(regions)),
    decreases regions.len() - limit,
{
    if limit == regions.len() || !small(regions[limit as int].tree) || morton::value(
        regions[limit as int].path,
    ) >> 6 != morton::value(regions[0].path) >> 6 {
        group_found(regions, limit);
    } else {
        group_scan(regions, limit + 1);
    }
}

pub(super) open spec fn low_head(regions: Seq<BuiltRegion>) -> EditModel {
    EditModel {
        path: morton::value(regions[0].path),
        lod: 1,
        payload: Payload::Patch(
            |values: Seq<u32>|
                apply(values, regions.take(group_end(regions) as int), group_end(regions)),
        ),
    }
}

proof fn low_parts(regions: Seq<BuiltRegion>)
    requires
        healthy(regions),
        batch_prefix(regions, regions.len()),
        regions.len() > 0,
        small(regions[0].tree),
    ensures
        group(regions, group_end(regions)),
        leaf_regions(regions.take(group_end(regions) as int)),
        ordered::edit_shape(low_head(regions)),
        stream(regions, 0) == seq![low_head(regions)] + stream(
            regions.subrange(group_end(regions) as int, regions.len() as int),
            0,
        ),
        ordered::base(low_head(regions)) == morton::value(regions[0].path) as int / 64 * 64,
        ordered::end(low_head(regions)) == ordered::base(low_head(regions)) + 64,
        forall|i: int|
            0 <= i < group_end(regions) ==> morton::value(#[trigger] regions[i].path) as int / 64
                == morton::value(regions[0].path) as int / 64,
        forall|i: int|
            group_end(regions) <= i < regions.len() ==> morton::value(
                #[trigger] regions[i].path,
            ) as int >= ordered::end(low_head(regions)),
{
    sources(regions);
    group_scan(regions, 1);
    let limit = group_end(regions);
    leaf_group_ready(regions, limit);
    assert(batch_at(regions, 0));
    reveal_with_fuel(state::span, 2);
    low_size(regions[0]);
    let first = morton::value(regions[0].path);
    cells::code_parts(first);
    let l = lod(regions[0].tree);
    assert(l <= 1);
    assert(0u64 << ((l / 2u8) as u32 * 6u32) == 0u64) by (bit_vector)
        requires
            l <= 1u8,
    ;
    assert(dense::path(first, l, 0) == first);
    assert(regions.take(limit as int) =~= regions.subrange(0, limit as int));
    assert forall|i: int| 0 <= i < limit implies morton::value(#[trigger] regions[i].path) as int
        / 64 == first as int / 64 by {
        assert(small(regions[i].tree));
        cells::code_parts(morton::value(regions[i].path));
    }
    if limit < regions.len() {
        assert(ready(regions[limit as int]));
        later_region(regions, 0, limit);
        let next = morton::value(regions[limit as int].path);
        cells::code_parts(next);
        if !small(regions[limit as int].tree) {
            high_aligned(regions[limit as int]);
        } else {
            assert(next >> 6 != first >> 6);
        }
        assert(next as int / 64 > first as int / 64);
        assert forall|i: int| limit <= i < regions.len() implies morton::value(
            #[trigger] regions[i].path,
        ) as int >= ordered::end(low_head(regions)) by {
            if i > limit {
                later_region(regions, limit, i as nat);
                crate::write::validate::proof::span_safe(lod(regions[limit as int].tree));
            }
        }
    }
}

proof fn low_tree_value(region: BuiltRegion, local: int)
    requires
        ready(region),
        leaf_region(region),
        0 <= local < count(region.tree),
    ensures
        tree_value(region.tree, local) == match region.tree.roots@[local] {
            Child::Leaf(v) => v,
            Child::Ptr(_) => 0,
        },
{
    reveal_with_fuel(state::span, 2);
    assert(region.tree.roots@[local] is Leaf);
    assert(region.tree.lod == Some(0) || region.tree.lod == Some(1));
    assert(lod(region.tree) / 2 == 0);
    assert(root_count(lod(region.tree)) == count(region.tree));
    assert(0 <= local / 1 < root_count(lod(region.tree)));
    assert(tree_value(region.tree, local) == state::eval(
        state::pools_view(&region.tree.pools),
        region.tree.roots@[local],
        0,
        0,
    ));
    match region.tree.roots@[local] {
        Child::Leaf(value) => {
            assert(tree_value(region.tree, local) == value);
        },
        Child::Ptr(_) => {
            assert(false);
        },
    }
}

proof fn apply_length(values: Seq<u32>, regions: Seq<BuiltRegion>, limit: nat)
    requires
        values.len() == 64,
        limit <= regions.len(),
    ensures
        apply(values, regions, limit).len() == 64,
    decreases limit,
{
    if limit > 0 {
        apply_length(values, regions, (limit - 1) as nat);
    }
}

spec fn low_domains(regions: Seq<BuiltRegion>, base: int) -> bool {
    forall|i: int|
        0 <= i < regions.len() ==> #[trigger] ready(regions[i]) && morton::value(
            regions[i].path,
        ) as int / 64 == base / 64
}

proof fn low_apply_value(
    regions: Seq<BuiltRegion>,
    initial: spec_fn(int) -> u32,
    base: int,
    target: int,
    limit: nat,
)
    requires
        limit <= regions.len(),
        leaf_regions(regions),
        base >= 0,
        base % 64 == 0,
        0 <= target < 64,
        low_domains(regions, base),
    ensures
        apply(Seq::new(64, |i: int| initial(base + i)), regions, limit)[target] == batch_effect(
            regions,
            initial,
            base + target,
            limit,
        ),
    decreases limit,
{
    if limit > 0 {
        low_apply_value(regions, initial, base, target, (limit - 1) as nat);
        let region = regions[(limit - 1) as int];
        assert(ready(region));
        assert(leaf_region(region));
        low_size(region);
        cells::group_address(morton::value(region.path), base);
        if start(region) <= target < start(region) + count(region.tree) {
            low_tree_value(region, target - start(region));
        }
    }
}

proof fn effect_prefix(
    a: Seq<BuiltRegion>,
    b: Seq<BuiltRegion>,
    initial: spec_fn(int) -> u32,
    point: int,
    n: nat,
)
    requires
        n <= a.len(),
        n <= b.len(),
        forall|i: int| 0 <= i < n ==> #[trigger] a[i] == b[i],
    ensures
        batch_effect(a, initial, point, n) == batch_effect(b, initial, point, n),
    decreases n,
{
    if n > 0 {
        effect_prefix(a, b, initial, point, (n - 1) as nat);
    }
}

proof fn effect_concat(
    a: Seq<BuiltRegion>,
    b: Seq<BuiltRegion>,
    initial: spec_fn(int) -> u32,
    point: int,
)
    ensures
        batch_effect(a + b, initial, point, a.len() + b.len()) == batch_effect(
            b,
            |p: int| batch_effect(a, initial, p, a.len()),
            point,
            b.len(),
        ),
    decreases b.len(),
{
    if b.len() > 0 {
        effect_concat(a, b.drop_last(), initial, point);
        effect_prefix(a + b, a + b.drop_last(), initial, point, (a.len() + b.len() - 1) as nat);
        effect_prefix(
            b,
            b.drop_last(),
            |p: int| batch_effect(a, initial, p, a.len()),
            point,
            (b.len() - 1) as nat,
        );
    } else {
        assert(a + b =~= a);
    }
}

proof fn effect_initial(
    regions: Seq<BuiltRegion>,
    a: spec_fn(int) -> u32,
    b: spec_fn(int) -> u32,
    point: int,
    n: nat,
)
    requires
        n <= regions.len(),
        a(point) == b(point),
    ensures
        batch_effect(regions, a, point, n) == batch_effect(regions, b, point, n),
    decreases n,
{
    if n > 0 {
        effect_initial(regions, a, b, point, (n - 1) as nat);
    }
}

proof fn effect_absent(regions: Seq<BuiltRegion>, initial: spec_fn(int) -> u32, point: int, n: nat)
    requires
        n <= regions.len(),
        forall|i: int|
            0 <= i < n ==> !(morton::value(#[trigger] regions[i].path) as int <= point < region_end(
                regions[i],
            )),
    ensures
        batch_effect(regions, initial, point, n) == initial(point),
    decreases n,
{
    if n > 0 {
        effect_absent(regions, initial, point, (n - 1) as nat);
    }
}

pub(super) open spec fn initial_base(regions: Seq<BuiltRegion>) -> int {
    if small(regions[0].tree) {
        morton::value(regions[0].path) as int / 64 * 64
    } else {
        morton::value(regions[0].path) as int
    }
}

pub(super) open spec fn stream_state(regions: Seq<BuiltRegion>) -> bool {
    ordered::stream_ordered(stream(regions, 0)) && (regions.len() > 0 ==> stream(regions, 0).len()
        > 0 && ordered::base(stream(regions, 0)[0]) == initial_base(regions))
}

proof fn next_base(regions: Seq<BuiltRegion>, bound: int)
    requires
        regions.len() > 0,
        morton::value(regions[0].path) as int >= bound,
        bound >= 0,
        bound % 64 == 0,
    ensures
        initial_base(regions) >= bound,
{
    if small(regions[0].tree) {
        dense::floor_bound(morton::value(regions[0].path) as int, bound);
    }
}

proof fn effect_tail(regions: Seq<BuiltRegion>, initial: spec_fn(int) -> u32, point: int, n: nat)
    requires
        0 < n <= regions.len(),
        !(morton::value(regions[0].path) as int <= point < region_end(regions[0])),
    ensures
        batch_effect(regions, initial, point, n) == batch_effect(
            regions.drop_first(),
            initial,
            point,
            (n - 1) as nat,
        ),
    decreases n,
{
    reveal_with_fuel(batch_effect, 2);
    if n > 1 {
        effect_tail(regions, initial, point, (n - 1) as nat);
        assert(regions[(n - 1) as int] == regions.drop_first()[(n - 2) as int]);
    }
}

proof fn effect_head_hit(
    regions: Seq<BuiltRegion>,
    initial: spec_fn(int) -> u32,
    point: int,
    n: nat,
)
    requires
        batch_prefix(regions, regions.len()),
        0 < n <= regions.len(),
        morton::value(regions[0].path) as int <= point < region_end(regions[0]),
    ensures
        batch_effect(regions, initial, point, n) == tree_value(
            regions[0].tree,
            point - morton::value(regions[0].path) as int,
        ),
    decreases n,
{
    if n > 1 {
        later_region(regions, 0, (n - 1) as nat);
        effect_head_hit(regions, initial, point, (n - 1) as nat);
    }
}

proof fn input_low_hit(regions: Seq<BuiltRegion>, initial: spec_fn(int) -> u32, point: int)
    requires
        healthy(regions),
        batch_prefix(regions, regions.len()),
        regions.len() > 0,
        small(regions[0].tree),
        ordered::covers(low_head(regions), point),
    ensures
        batch_effect(regions, initial, point, regions.len()) == batch_effect(
            regions.take(group_end(regions) as int),
            initial,
            point,
            group_end(regions),
        ),
{
    hide(batch_effect);
    low_parts(regions);
    let group = regions.take(group_end(regions) as int);
    let rest = regions.subrange(group_end(regions) as int, regions.len() as int);
    assert(regions =~= group + rest);
    effect_concat(group, rest, initial, point);
    effect_absent(rest, |p: int| batch_effect(group, initial, p, group.len()), point, rest.len());
}

proof fn input_low_miss(regions: Seq<BuiltRegion>, initial: spec_fn(int) -> u32, point: int)
    requires
        healthy(regions),
        batch_prefix(regions, regions.len()),
        regions.len() > 0,
        small(regions[0].tree),
        !ordered::covers(low_head(regions), point),
    ensures
        batch_effect(regions, initial, point, regions.len()) == batch_effect(
            regions.subrange(group_end(regions) as int, regions.len() as int),
            initial,
            point,
            (regions.len() - group_end(regions)) as nat,
        ),
{
    hide(batch_effect);
    low_parts(regions);
    sources(regions);
    let group = regions.take(group_end(regions) as int);
    let rest = regions.subrange(group_end(regions) as int, regions.len() as int);
    let base = ordered::base(low_head(regions));
    assert(regions =~= group + rest);
    effect_concat(group, rest, initial, point);
    assert forall|i: int| 0 <= i < group.len() implies !(morton::value(
        #[trigger] group[i].path,
    ) as int <= point < region_end(group[i])) by {
        assert(ready(group[i]));
        assert(leaf_region(group[i]));
        low_size(group[i]);
        cells::group_address(morton::value(group[i].path), base);
    }
    effect_absent(group, initial, point, group.len());
    effect_initial(
        rest,
        |p: int| batch_effect(group, initial, p, group.len()),
        initial,
        point,
        rest.len(),
    );
}

proof fn low_payload(regions: Seq<BuiltRegion>, initial: spec_fn(int) -> u32, point: int)
    requires
        healthy(regions),
        batch_prefix(regions, regions.len()),
        regions.len() > 0,
        small(regions[0].tree),
        ordered::covers(low_head(regions), point),
    ensures
        ordered::payload_value(low_head(regions), initial, point) == batch_effect(
            regions.take(group_end(regions) as int),
            initial,
            point,
            group_end(regions),
        ),
{
    hide(batch_effect);
    low_parts(regions);
    sources(regions);
    let group = regions.take(group_end(regions) as int);
    let base = ordered::base(low_head(regions));
    assert forall|i: int| 0 <= i < group.len() implies #[trigger] ready(group[i]) && morton::value(
        group[i].path,
    ) as int / 64 == base / 64 by {
        assert(ready(regions[i]));
    }
    low_apply_value(group, initial, base, point - base, group.len());
    apply_length(Seq::new(64, |i: int| initial(base + i)), group, group.len());
}

proof fn low_value_join(regions: Seq<BuiltRegion>, initial: spec_fn(int) -> u32, point: int)
    requires
        healthy(regions),
        batch_prefix(regions, regions.len()),
        regions.len() > 0,
        small(regions[0].tree),
        group(regions, group_end(regions)),
        stream_state(regions.subrange(group_end(regions) as int, regions.len() as int)),
        ordered::stream_effect(
            stream(regions.subrange(group_end(regions) as int, regions.len() as int), 0),
            initial,
            point,
            stream(regions.subrange(group_end(regions) as int, regions.len() as int), 0).len(),
        ) == batch_effect(
            regions.subrange(group_end(regions) as int, regions.len() as int),
            initial,
            point,
            (regions.len() - group_end(regions)) as nat,
        ),
    ensures
        stream_state(regions),
        ordered::stream_effect(stream(regions, 0), initial, point, stream(regions, 0).len())
            == batch_effect(regions, initial, point, regions.len()),
{
    hide(stream);
    hide(batch_effect);
    low_parts(regions);
    let rest = regions.subrange(group_end(regions) as int, regions.len() as int);
    let head = low_head(regions);
    let tail = stream(rest, 0);
    dense::aligned_end(head);
    if rest.len() > 0 {
        next_base(rest, ordered::end(head));
    } else {
        reveal(stream);
    }
    ordered::append_ordered(seq![head], tail);
    if ordered::covers(head, point) {
        input_low_hit(regions, initial, point);
        low_payload(regions, initial, point);
        ordered::stream_head_hit(head, tail, initial, point);
    } else {
        input_low_miss(regions, initial, point);
        ordered::stream_skip_head(head, tail, initial, point);
    }
}

proof fn high_value_join(regions: Seq<BuiltRegion>, initial: spec_fn(int) -> u32, point: int)
    requires
        healthy(regions),
        batch_prefix(regions, regions.len()),
        regions.len() > 0,
        !small(regions[0].tree),
        stream_state(regions.drop_first()),
        ordered::stream_effect(
            stream(regions.drop_first(), 0),
            initial,
            point,
            stream(regions.drop_first(), 0).len(),
        ) == batch_effect(regions.drop_first(), initial, point, regions.drop_first().len()),
    ensures
        stream_state(regions),
        ordered::stream_effect(stream(regions, 0), initial, point, stream(regions, 0).len())
            == batch_effect(regions, initial, point, regions.len()),
{
    hide(stream);
    hide(batch_effect);
    assert(batch_at(regions, 0));
    let region = regions[0];
    let rest = regions.drop_first();
    let a = block(region, 0);
    let b = stream(rest, 0);
    block_ordered(region);
    split_high(regions, 0);
    geometry(region, (root_count(lod(region.tree)) - 1) as nat);
    dense::aligned_end(a.last());
    if rest.len() > 0 {
        assert(batch_at(regions, 1));
        next_base(rest, region_end(region));
    } else {
        reveal(stream);
    }
    ordered::append_ordered(a, b);
    block_value(region, 0, initial, point, a.len());
    ordered::append_value(a, b, initial, point);
    if morton::value(region.path) as int <= point < region_end(region) {
        ordered::stream_before(b, initial, point);
        effect_head_hit(regions, initial, point, regions.len());
    } else {
        effect_tail(regions, initial, point, regions.len());
        if !ordered::stream_hits(b, point) {
            ordered::stream_no_cover(b, initial, point);
        }
    }
}

proof fn stream_contract(regions: Seq<BuiltRegion>, initial: spec_fn(int) -> u32, point: int)
    requires
        healthy(regions),
        batch_prefix(regions, regions.len()),
    ensures
        stream_state(regions),
        ordered::stream_effect(stream(regions, 0), initial, point, stream(regions, 0).len())
            == batch_effect(regions, initial, point, regions.len()),
    decreases regions.len(),
{
    hide(stream);
    hide(batch_effect);
    if regions.len() == 0 {
        reveal(stream);
        reveal(batch_effect);
    } else {
        assert(batch_at(regions, 0));
        if small(regions[0].tree) {
            low_parts(regions);
            let end = group_end(regions);
            let tail = regions.subrange(end as int, regions.len() as int);
            suffix(regions, end);
            stream_contract(tail, initial, point);
            low_value_join(regions, initial, point);
        } else {
            let tail = regions.drop_first();
            suffix(regions, 1);
            assert(tail =~= regions.subrange(1, regions.len() as int));
            stream_contract(tail, initial, point);
            high_value_join(regions, initial, point);
        }
    }
}

pub(in super::super) proof fn input_stream(
    regions: Seq<BuiltRegion>,
    initial: spec_fn(int) -> u32,
    point: int,
)
    requires
        healthy(regions),
        batch_prefix(regions, regions.len()),
    ensures
        ordered::stream_ordered(stream(regions, 0)),
        ordered::stream_effect(stream(regions, 0), initial, point, stream(regions, 0).len())
            == batch_effect(regions, initial, point, regions.len()),
{
    stream_contract(regions, initial, point);
}

} // verus!
}

verus! {

broadcast use vstd::seq_lib::group_seq_properties;

pub open(super) spec fn input_valid(lod: u8, len: usize) -> bool {
    lod <= 20 && super::super::validate::proof::dense_count(lod) == Some(len)
}

pub(super) proof fn empty_graph(pools: &[Pool; 10])
    requires
        crate::state::well_formed(pools),
        forall|l: int| 0 <= l < 10 ==> #[trigger] pools@[l].state().nodes.len() == 0,
    ensures
        crate::state::all_occupied_live(crate::state::pools_view(pools)),
        crate::state::balanced(crate::state::pools_view(pools), Seq::empty()),
        forall|l: int|
            0 <= l < 10 ==> #[trigger] crate::state::pools_view(pools)[l].free.len() == 0,
{
    let states = crate::state::pools_view(pools);
    assert forall|l: int| 0 <= l < 10 implies #[trigger] states[l].nodes.len() == 0
        && states[l].free.len() == 0 by {
        assert(pools@[l].state().nodes.len() == 0);
        pools@[l].valid_model();
        if states[l].free.len() > 0 {
            assert(0 <= crate::node::proof::idx(states[l].free[0]) < states[l].nodes.len());
        }
    }
    assert forall|l: int, i: int| 0 <= l < 10 implies !crate::state::occupied(states[l], i) by {
        assert(states[l].nodes.len() == 0);
    }
}

pub(super) proof fn no_free(before: crate::state::Pools, after: crate::state::Pools)
    requires
        crate::state::build_step(before, after),
        forall|l: int| 0 <= l < 10 ==> #[trigger] before[l].free.len() == 0,
    ensures
        forall|l: int| 0 <= l < 10 ==> #[trigger] after[l].free.len() == 0,
{
    assert forall|l: int| 0 <= l < 10 implies #[trigger] after[l].free.len() == 0 by {
        assert(after[l].free.is_prefix_of(before[l].free));
    }
}

pub(super) proof fn parts_phase(
    before: crate::state::Pools,
    after: crate::state::Pools,
    roots: Seq<Child>,
    values: Seq<u32>,
    height: nat,
    done: nat,
    count: nat,
)
    requires
        crate::state::valid_pools(before),
        crate::state::valid_pools(after),
        crate::state::frozen(before, after),
        height <= 10,
        built_parts(before, roots, values, height, done, count),
    ensures
        built_parts(after, roots, values, height, done, count),
{
    assert forall|part: int| 0 <= part < done implies #[trigger] crate::state::child_valid(
        after,
        roots[part],
        height,
    ) && dense::content(after, roots[part], height) == values.subrange(
        (part * count) as int,
        ((part + 1) * count) as int,
    ) by {
        assert(crate::state::child_valid(before, roots[part], height));
        assert(dense::content(before, roots[part], height) == values.subrange(
            (part * count) as int,
            ((part + 1) * count) as int,
        ));
        crate::canonical::frozen_value(before, after, roots[part], height, 0);
        assert forall|path: int|
            0 <= path < crate::state::span(height) implies #[trigger] dense::content(
            before,
            roots[part],
            height,
        )[path] == dense::content(after, roots[part], height)[path] by {
            crate::canonical::frozen_value(before, after, roots[part], height, path);
        }
        assert(dense::content(before, roots[part], height) =~= dense::content(
            after,
            roots[part],
            height,
        ));
    }
}

impl LocalBuilder {
    pub open(super) spec fn empty_builder(&self) -> bool {
        self.frames@.len() == 0
    }
}

impl LocalTree {
    pub open(in super::super) spec fn built_lod(&self) -> Option<u8> {
        self.lod
    }

    pub open(super) spec fn built_from(&self, lod: u8, values: Seq<u32>) -> bool {
        self.lod == Some(lod) && lod <= 20 && crate::state::well_formed(&self.pools)
            && crate::state::all_occupied_live(crate::state::pools_view(&self.pools))
            && crate::state::balanced(crate::state::pools_view(&self.pools), Seq::empty()) && (
        forall|l: int|
            0 <= l < 10 ==> #[trigger] crate::state::pools_view(&self.pools)[l].free.len() == 0
                && !crate::state::pools_view(&self.pools)[l].constructing) && built_parts(
            crate::state::pools_view(&self.pools),
            self.roots@,
            values,
            (lod / 2) as nat,
            root_count(lod),
            crate::state::span((lod / 2) as nat),
        ) && values.len() == root_count(lod) * crate::state::span((lod / 2) as nat)
    }
}

pub(super) open spec fn region_end(region: BuiltRegion) -> int {
    crate::morton::proof::value(region.path) as int + super::super::validate::proof::size(
        lod(region.tree),
    ) as int
}

pub(super) open spec fn batch_at(regions: Seq<BuiltRegion>, index: nat) -> bool {
    ready(regions[index as int]) && region_end(regions[index as int]) <= u64::MAX && (index == 0
        || crate::morton::proof::value(regions[index as int].path) as int >= region_end(
        regions[(index - 1) as int],
    ))
}

pub open(super) spec fn batch_prefix(regions: Seq<BuiltRegion>, limit: nat) -> bool {
    limit <= regions.len() && forall|i: nat| i < limit ==> #[trigger] batch_at(regions, i)
}

pub(crate) open(super) spec fn tree_value(tree: &LocalTree, path: int) -> u32 {
    let h = lod(tree) / 2;
    let width = crate::state::span(h as nat) as int;
    if lod(tree) <= 20 && width > 0 && 0 <= path && 0 <= path / width < root_count(lod(tree)) {
        crate::state::eval(
            crate::state::pools_view(&tree.pools),
            tree.roots@[path / width],
            h as nat,
            path % width,
        )
    } else {
        0
    }
}

pub open(super) spec fn batch_effect(
    regions: Seq<BuiltRegion>,
    initial: spec_fn(int) -> u32,
    path: int,
    limit: nat,
) -> u32
    decreases limit,
{
    if limit == 0 {
        initial(path)
    } else {
        let region = regions[(limit - 1) as int];
        let base = crate::morton::proof::value(region.path) as int;
        if base <= path < region_end(region) {
            tree_value(region.tree, path - base)
        } else {
            batch_effect(regions, initial, path, (limit - 1) as nat)
        }
    }
}

impl BatchModel for BuiltBatch<'_, '_> {
    open(super) spec fn accepted(&self) -> bool {
        batch_prefix(self.0@, self.0@.len())
    }

    open(super) spec fn effect(&self, initial: spec_fn(int) -> u32, path: int) -> u32 {
        batch_effect(self.0@, initial, path, self.0@.len())
    }
}

pub open(in crate::write) spec fn healthy(regions: Seq<BuiltRegion>) -> bool {
    forall|i: int| 0 <= i < regions.len() ==> #[trigger] regions[i].tree.valid_local()
}

impl HashDag {
    pub open(in crate::write) spec fn set_built_post(
        &self,
        before: &HashDag,
        root: RootId,
        regions: &[BuiltRegion],
        result: Result<(), Error>,
    ) -> bool {
        super::super::proof::input_written(
            before,
            self,
            root,
            batch_prefix(regions@, regions@.len()),
            |initial: spec_fn(int) -> u32, path: int|
                batch_effect(regions@, initial, path, regions@.len()),
            result,
        )
    }
}

pub(super) proof fn batch_failure(regions: Seq<BuiltRegion>, index: nat)
    requires
        index < regions.len(),
        !batch_at(regions, index),
    ensures
        !batch_prefix(regions, regions.len()),
{
}

pub(super) proof fn batch_validated(regions: Seq<BuiltRegion>, index: nat)
    requires
        index < regions.len(),
        batch_prefix(regions, index),
        batch_at(regions, index),
    ensures
        batch_prefix(regions, index + 1),
{
}

impl<'a, 'v> BuiltBatch<'a, 'v> {
    #[verifier::type_invariant]
    pub(super) open spec fn healthy_sources(self) -> bool {
        healthy(self.0@)
    }
}

pub(super) open spec fn root_count(lod: u8) -> nat {
    if lod % 2 == 0 {
        1
    } else {
        8
    }
}

pub(super) proof fn input_parts(lod: u8, len: usize)
    requires
        lod <= 20,
        super::super::validate::proof::dense_count(lod) == Some(len),
    ensures
        0 < root_count(lod) <= 8,
        len == root_count(lod) * crate::state::span((lod / 2) as nat),
        (len as nat) / root_count(lod) == crate::state::span((lod / 2) as nat),
{
    let bits = (lod as u32 * 3) as usize;
    let height = (lod / 2) as u8;
    vstd::bits::lemma_usize_pow2_no_overflow(bits as nat);
    vstd::bits::lemma_usize_shl_is_mul(1, bits);
    super::super::frontier::proof::span_bits(height);
    vstd::bits::lemma_u64_pow2_no_overflow((height as nat * 6) as nat);
    vstd::bits::lemma_u64_shl_is_mul(1, (height as nat * 6) as u64);
    lemma2_to64();
    vstd::arithmetic::div_mod::lemma_fundamental_div_mod(lod as int, 2);
    if lod % 2 == 0 {
        lemma_pow2_adds((height as nat * 6) as nat, 0);
    } else {
        lemma_pow2_adds((height as nat * 6) as nat, 3);
    }
    assert(len == root_count(lod) * crate::state::span((lod / 2) as nat));
    vstd::arithmetic::div_mod::lemma_div_by_multiple(
        crate::state::span((lod / 2) as nat) as int,
        root_count(lod) as int,
    );
}

pub(super) open spec fn built_parts(
    pools: crate::state::Pools,
    roots: Seq<Child>,
    values: Seq<u32>,
    height: nat,
    done: nat,
    count: nat,
) -> bool {
    roots.len() == 8 && done <= 8 && count == crate::state::span(height) && forall|part: int|
        0 <= part < done ==> #[trigger] crate::state::child_valid(pools, roots[part], height)
            && dense::content(pools, roots[part], height) == values.subrange(
            (part * count) as int,
            ((part + 1) * count) as int,
        )
}

pub(super) proof fn parts_frozen(
    before: crate::state::Pools,
    after: crate::state::Pools,
    roots: Seq<Child>,
    values: Seq<u32>,
    height: nat,
    done: nat,
    count: nat,
)
    requires
        crate::state::build_step(before, after),
        height <= 10,
        built_parts(before, roots, values, height, done, count),
    ensures
        built_parts(after, roots, values, height, done, count),
{
    assert forall|part: int| 0 <= part < done implies #[trigger] crate::state::child_valid(
        after,
        roots[part],
        height,
    ) && dense::content(after, roots[part], height) == values.subrange(
        (part * count) as int,
        ((part + 1) * count) as int,
    ) by {
        assert(crate::state::child_valid(before, roots[part], height));
        assert(dense::content(before, roots[part], height) == values.subrange(
            (part * count) as int,
            ((part + 1) * count) as int,
        ));
        dense::content_frozen(before, after, roots[part], height);
    }
}

pub(super) proof fn part_added(
    pools: crate::state::Pools,
    before: Seq<Child>,
    after: Seq<Child>,
    values: Seq<u32>,
    height: nat,
    done: nat,
    count: nat,
    child: Child,
)
    requires
        built_parts(pools, before, values, height, done, count),
        done < 8,
        after == before.update(done as int, child),
        crate::state::child_valid(pools, child, height),
        dense::content(pools, child, height) == values.subrange(
            (done * count) as int,
            ((done + 1) * count) as int,
        ),
    ensures
        built_parts(pools, after, values, height, done + 1, count),
{
    assert forall|part: int| 0 <= part < done + 1 implies #[trigger] crate::state::child_valid(
        pools,
        after[part],
        height,
    ) && dense::content(pools, after[part], height) == values.subrange(
        (part * count) as int,
        ((part + 1) * count) as int,
    ) by {
        if part != done {
            assert(after[part] == before[part]);
            assert(crate::state::child_valid(pools, before[part], height));
        }
    }
}

pub(super) proof fn part_bounds(len: nat, parts: nat, count: nat, part: nat)
    requires
        len == parts * count,
        part < parts,
    ensures
        part * count + count <= len,
        part * count + count == (part + 1) * count,
{
    assert(part * count + count <= parts * count) by (nonlinear_arith)
        requires
            part < parts,
    ;
    assert(part * count + count == (part + 1) * count) by (nonlinear_arith);
}

impl LocalTree {
    pub open(super) spec fn empty_local(&self) -> bool {
        self.lod is None && crate::state::well_formed(&self.pools) && (forall|i: int|
            0 <= i < 10 ==> #[trigger] self.pools@[i].state().nodes.len() == 0) && (forall|i: int|
            0 <= i < 8 ==> #[trigger] self.roots@[i] == Child::Leaf(0))
    }
}

pub(super) proof fn local_cleared(tree: &LocalTree)
    requires
        tree.lod is None,
        forall|i: int| 0 <= i < 8 ==> #[trigger] tree.roots@[i] == Child::Leaf(0),
        forall|i: int|
            0 <= i < 10 ==> #[trigger] tree.pools@[i].valid() && tree.pools@[i].state().nodes.len()
                == 0,
    ensures
        tree.empty_local(),
{
    let pools = crate::state::pools_view(&tree.pools);
    assert(pools.len() == 10);
    assert forall|level: int| 0 <= level < 10 implies crate::state::valid_pool(
        #[trigger] crate::state::pools_view(&tree.pools)[level],
    ) by {
        tree.pools@[level].valid_model();
    }
    assert forall|level: int| 0 <= level < 10 implies #[trigger] pools[level].nodes.len() == 0 by {
        assert(tree.pools@[level].valid());
        assert(tree.pools@[level].state().nodes.len() == 0);
    }
    assert forall|level: int, index: int| 0 <= level < 10 implies !crate::state::occupied(
        pools[level],
        index,
    ) by {
        assert(pools[level].nodes.len() == 0);
    }
    assert(crate::state::valid_pools(pools));
    assert(crate::state::well_formed(&tree.pools));
    assert forall|i: int| 0 <= i < 10 implies #[trigger] tree.pools@[i].state().nodes.len()
        == 0 by {
        assert(tree.pools@[i].valid());
    }
}

impl ImportScratch {
    pub(crate) open(in super::super) spec fn empty(&self) -> bool {
        (forall|i: int| 0 <= i < 10 ==> #[trigger] self.maps@[i]@.len() == 0) && (forall|i: int|
            0 <= i < 8 ==> #[trigger] self.roots@[i] == Child::Leaf(0))
    }
}

pub(crate) open(in super::super) spec fn source(tree: &LocalTree) -> BuiltSource {
    BuiltSource { pools: crate::state::pools_view(&tree.pools), roots: tree.roots@, lod: lod(tree) }
}

pub(crate) open(in super::super) spec fn part_view(tree: &LocalTree, part: int) -> Payload {
    Payload::Built(source(tree), part)
}

pub(super) open spec fn small(tree: &LocalTree) -> bool {
    tree.lod == Some(0) || tree.lod == Some(1)
}

pub(crate) open(in super::super) spec fn lod(tree: &LocalTree) -> u8 {
    match tree.lod {
        Some(lod) => lod,
        None => 255,
    }
}

pub(super) open spec fn ready(region: BuiltRegion) -> bool {
    crate::morton::proof::value(region.path) < 0x1000_0000_0000_0000u64 && region.tree.lod is Some
        && lod(region.tree) <= 20 && crate::morton::proof::value(region.path) & ((
    super::super::validate::proof::size(lod(region.tree)) - 1) as u64) == 0
}

pub(super) open spec fn group(regions: Seq<BuiltRegion>, limit: nat) -> bool {
    0 < limit <= regions.len() && if small(regions[0].tree) {
        (forall|i: int|
            0 <= i < limit ==> small(#[trigger] regions[i].tree) && crate::morton::proof::value(
                regions[i].path,
            ) >> 6 == crate::morton::proof::value(regions[0].path) >> 6) && (limit == regions.len()
            || !small(regions[limit as int].tree) || crate::morton::proof::value(
            regions[limit as int].path,
        ) >> 6 != crate::morton::proof::value(regions[0].path) >> 6)
    } else {
        limit == 1
    }
}

pub(super) open spec fn group_end(regions: Seq<BuiltRegion>) -> nat {
    choose|limit: nat| group(regions, limit)
}

pub(super) proof fn group_found(regions: Seq<BuiltRegion>, limit: nat)
    requires
        group(regions, limit),
    ensures
        group_end(regions) == limit,
{
    assert(exists|candidate: nat| group(regions, candidate));
    let selected = group_end(regions);
    assert(group(regions, selected));
    if small(regions[0].tree) {
        if selected < limit {
            assert(small(regions[selected as int].tree));
            assert(crate::morton::proof::value(regions[selected as int].path) >> 6
                == crate::morton::proof::value(regions[0].path) >> 6);
        } else if limit < selected {
            assert(small(regions[limit as int].tree));
            assert(crate::morton::proof::value(regions[limit as int].path) >> 6
                == crate::morton::proof::value(regions[0].path) >> 6);
        }
    }
}

pub(super) open spec fn stream(regions: Seq<BuiltRegion>, part: nat) -> Seq<EditModel>
    decreases (regions.len() * 8 - part) as nat,
{
    if regions.len() == 0 {
        Seq::empty()
    } else {
        let region = regions[0];
        let limit = group_end(regions);
        let count = if small(region.tree) {
            1nat
        } else {
            super::super::dense_chunks::proof::parts(lod(region.tree))
        };
        if 0 < limit <= regions.len() && lod(region.tree) <= 20 && part < count {
            let group = regions.subrange(0, limit as int);
            seq![
                EditModel {
                    path: super::super::dense_chunks::proof::path(
                        crate::morton::proof::value(region.path),
                        lod(region.tree),
                        part as u64,
                    ),
                    lod: if small(region.tree) {
                        1
                    } else {
                        lod(region.tree) / 2
                    },
                    payload: if small(region.tree) {
                        Payload::Patch(|before: Seq<u32>| apply(before, group, group.len()))
                    } else {
                        part_view(region.tree, part as int)
                    },
                },
            ] + if part + 1 == count {
                stream(regions.subrange(limit as int, regions.len() as int), 0)
            } else {
                stream(regions, part + 1)
            }
        } else {
            Seq::empty()
        }
    }
}

impl BuiltEdits<'_, '_> {
    pub(super) open spec fn valid(&self) -> bool {
        (forall|i: int|
            0 <= i < self.pending@.len() ==> #[trigger] ready(self.pending@[i])
                && super::super::import::proof::source_valid(self.pending@[i].tree))
            && if self.pending@.len() == 0 || small(self.pending@[0].tree) {
            self.part == 0
        } else {
            self.part < super::super::dense_chunks::proof::parts(lod(self.pending@[0].tree))
        }
    }

    pub(super) open spec fn stream(&self) -> Seq<EditModel> {
        stream(self.pending@, self.part as nat)
    }
}

pub(super) proof fn leaf_group_ready(regions: Seq<BuiltRegion>, limit: nat)
    requires
        group(regions, limit),
        small(regions[0].tree),
        forall|i: int|
            0 <= i < regions.len() ==> #[trigger] ready(regions[i])
                && super::super::import::proof::source_valid(regions[i].tree),
    ensures
        leaf_regions(regions.take(limit as int)),
{
    assert forall|i: int| 0 <= i < limit implies #[trigger] leaf_region(
        regions.take(limit as int)[i],
    ) by {
        let region = regions[i];
        let code = crate::morton::proof::value(region.path);
        assert(ready(regions[i]));
        assert(super::super::import::proof::source_valid(region.tree));
        assert(small(region.tree));
        if region.tree.lod == Some(1) {
            assert(lod(region.tree) == 1);
            assert((1u64 << 3u32) == 8u64) by (bit_vector);
            assert(super::super::validate::proof::size(1) == 8);
            assert(code & 7u64 == 0);
            assert(code % 64u64 + 8u64 <= 64u64) by (bit_vector)
                requires
                    code & 7u64 == 0,
            ;
        }
        assert forall|part: int|
            0 <= part < count(region.tree) implies #[trigger] region.tree.roots@[part] is Leaf by {
            assert(part < super::super::import::proof::parts(region.tree.lod->Some_0));
            assert((region.tree.lod->Some_0 / 2) as nat == 0);
            assert(crate::state::child_valid(
                crate::state::pools_view(&region.tree.pools),
                region.tree.roots@[part],
                0,
            ));
        }
    }
}

pub(super) proof fn ready_suffix(regions: Seq<BuiltRegion>, limit: nat)
    requires
        limit <= regions.len(),
        forall|i: int|
            0 <= i < regions.len() ==> #[trigger] ready(regions[i])
                && super::super::import::proof::source_valid(regions[i].tree),
    ensures
        forall|i: int|
            0 <= i < regions.subrange(limit as int, regions.len() as int).len()
                ==> #[trigger] ready(regions.subrange(limit as int, regions.len() as int)[i]),
        forall|i: int|
            0 <= i < regions.subrange(limit as int, regions.len() as int).len()
                ==> #[trigger] super::super::import::proof::source_valid(
                regions.subrange(limit as int, regions.len() as int)[i].tree,
            ),
{
    let rest = regions.subrange(limit as int, regions.len() as int);
    assert forall|i: int| 0 <= i < rest.len() implies #[trigger] ready(rest[i]) by {
        assert(ready(regions[limit + i]));
    }
    assert forall|i: int|
        0 <= i < rest.len() implies #[trigger] super::super::import::proof::source_valid(
        rest[i].tree,
    ) by {
        assert(ready(regions[limit + i]));
    }
}

impl StreamModel for BuiltEdits<'_, '_> {
    open(super) spec fn stream_valid(&self) -> bool {
        self.valid()
    }

    open(super) spec fn remaining(&self) -> Seq<EditModel> {
        self.stream()
    }
}

pub(crate) open(super) spec fn count(tree: &LocalTree) -> nat {
    if tree.lod == Some(0) {
        1
    } else {
        8
    }
}

pub(crate) open(super) spec fn start(region: BuiltRegion) -> int {
    (crate::morton::proof::value(region.path) % 64) as int
}

pub(crate) open(super) spec fn leaf_region(region: BuiltRegion) -> bool {
    (region.tree.lod == Some(0) || region.tree.lod == Some(1)) && start(region) + count(region.tree)
        <= 64 && forall|i: int|
        0 <= i < count(region.tree) ==> #[trigger] region.tree.roots@[i] is Leaf
}

pub(crate) open(super) spec fn leaf_regions(regions: Seq<BuiltRegion>) -> bool {
    forall|i: int| 0 <= i < regions.len() ==> #[trigger] leaf_region(regions[i])
}

pub(crate) open(super) spec fn region_apply(
    before: Seq<u32>,
    region: BuiltRegion,
    limit: nat,
) -> Seq<u32> {
    Seq::new(
        64,
        |i: int|
            if start(region) <= i < start(region) + limit {
                match region.tree.roots@[i - start(region)] {
                    Child::Leaf(value) => value,
                    Child::Ptr(_) => 0,
                }
            } else {
                before[i]
            },
    )
}

pub(crate) open(super) spec fn apply(
    before: Seq<u32>,
    regions: Seq<BuiltRegion>,
    limit: nat,
) -> Seq<u32>
    decreases limit,
{
    if limit == 0 {
        before
    } else {
        let region = regions[(limit - 1) as int];
        region_apply(apply(before, regions, (limit - 1) as nat), region, count(region.tree))
    }
}

impl PatchModel for &[BuiltRegion<'_>] {
    open(super) spec fn valid(self) -> bool {
        leaf_regions(self@)
    }

    open(super) spec fn effect(self, before: Seq<u32>) -> Seq<u32> {
        apply(before, self@, self@.len())
    }
}

pub(super) proof fn region_step(
    before: Seq<u32>,
    region: BuiltRegion,
    position: nat,
    after: Seq<u32>,
)
    requires
        before.len() == 64,
        leaf_region(region),
        position < count(region.tree),
        after == region_apply(before, region, position).update(
            start(region) + position,
            match region.tree.roots@[position as int] {
                Child::Leaf(value) => value,
                Child::Ptr(_) => 0,
            },
        ),
    ensures
        after == region_apply(before, region, position + 1),
{
    assert(after =~= region_apply(before, region, position + 1));
}

pub(super) open spec fn kept(regions: Seq<BuiltRegion>, limit: nat, value: u32) -> bool {
    limit <= regions.len() && forall|i: int, j: int|
        0 <= i < limit && 0 <= j < count(regions[i].tree) ==> #[trigger] regions[i].tree.roots@[j]
            == Child::Leaf(value)
}

pub(super) proof fn kept_step(regions: Seq<BuiltRegion>, limit: nat, value: u32)
    requires
        limit < regions.len(),
        kept(regions, limit, value),
        forall|i: int|
            0 <= i < count(regions[limit as int].tree)
                ==> #[trigger] regions[limit as int].tree.roots@[i] == Child::Leaf(value),
    ensures
        kept(regions, limit + 1, value),
{
}

pub(super) proof fn keeps(regions: Seq<BuiltRegion>, limit: nat, value: u32)
    requires
        limit <= regions.len(),
        kept(regions, limit, value),
    ensures
        apply(Seq::new(64, |i: int| value), regions, limit) == Seq::new(64, |i: int| value),
    decreases limit,
{
    if limit > 0 {
        keeps(regions, (limit - 1) as nat, value);
        let region = regions[(limit - 1) as int];
        assert(region_apply(Seq::new(64, |i: int| value), region, count(region.tree)) =~= Seq::new(
            64,
            |i: int| value,
        ));
    }
}

} // verus!
