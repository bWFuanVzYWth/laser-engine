//! 逐轴比较相邻两条线。两条线变化点并集的相邻坐标之间，各自颜色恒定。
//! 在两端都恰有一侧换色，且内部两侧同色非零时，得到一条闭弦。
use super::{ChordBuffer, DenseLabels64, ValuedChord};
#[cfg(verus_only)]
use super::{
    chord_proof::*,
    proof::{bit, cleared_lowest},
};
#[cfg(verus_only)]
use crate::partition::good;
use vstd::prelude::*;

verus! {

pub(super) open spec fn changes(l: Seq<u16>, v: bool, i: int, p: int) -> bool {
    cell(l, v, i, p - 1) != cell(l, v, i, p)
}

pub(super) open spec fn boundary(l: Seq<u16>, v: bool, i: int, m: u64) -> bool {
    forall|p: u64| p < 64 ==> (#[trigger] bit(m, p) <==> changes(l, v, i, p as int))
}

pub(super) open spec fn tip(l: Seq<u16>, v: bool, i: int, p: int) -> bool {
    0 < p < 64 && changes(l, v, i - 1, p) != changes(l, v, i, p)
}

spec fn quiet(l: Seq<u16>, v: bool, i: int, x: int) -> bool {
    !changes(l, v, i, x) && !changes(l, v, i - 1, x)
}

proof fn chord_ends(l: Seq<u16>, v: bool, i: int, a: int, b: int, c: u16)
    requires
        good::chord(l, v, i, a, b, c),
    ensures
        tip(l, v, i, a),
        tip(l, v, i, b),
        forall|x: int| a < x < b ==> #[trigger] quiet(l, v, i, x),
{
    assert(good::unit_inside(l, v, i, a, c));
    assert(good::unit_inside(l, v, i, b - 1, c));
    assert forall|x: int| a < x < b implies #[trigger] quiet(l, v, i, x) by {
        assert(good::unit_inside(l, v, i, x - 1, c));
        assert(good::unit_inside(l, v, i, x, c));
    }
}

pub(super) proof fn constant(l: Seq<u16>, v: bool, i: int, a: int, b: int)
    requires
        0 <= a <= b < 64,
        forall|x: int| a < x <= b ==> !#[trigger] changes(l, v, i, x),
    ensures
        cell(l, v, i, a) == cell(l, v, i, b),
    decreases b - a,
{
    if b > a {
        assert(!changes(l, v, i, b));
        constant(l, v, i, a, b - 1);
    }
}

spec fn span(l: Seq<u16>, v: bool, i: int, a: int, b: int) -> bool {
    0 < a < b <= 64 && tip(l, v, i, a) && (b < 64 ==> changes(l, v, i, b) || changes(
        l,
        v,
        i - 1,
        b,
    )) && forall|x: int| a < x < b ==> !#[trigger] changes(l, v, i, x) && !changes(l, v, i - 1, x)
}

proof fn span_chord(l: Seq<u16>, v: bool, i: int, a: int, b: int, c: u16)
    requires
        1 <= i < 64,
        span(l, v, i, a, b),
        tip(l, v, i, b),
        cell(l, v, i, a) == c,
        cell(l, v, i - 1, a) == c,
        c != 0,
    ensures
        good::chord(l, v, i, a, b, c),
{
    assert forall|x: int| a <= x < b implies #[trigger] good::unit_inside(l, v, i, x, c) by {
        constant(l, v, i, a, x);
        assert forall|k: int| a < k <= x implies !#[trigger] changes(l, v, i - 1, k) by {
            assert(!changes(l, v, i, k));
        }
        constant(l, v, i - 1, a, x);
    }
    assert(good::unit_inside(l, v, i, b - 1, c));
}

proof fn span_unique(l: Seq<u16>, v: bool, i: int, a: int, b: int, id: int)
    requires
        span(l, v, i, a, b),
        good::good(l, id),
        good::vertical(id) == v,
        good::line(id) == i,
        good::start(id) == a,
    ensures
        good::end(id) == b,
        tip(l, v, i, b),
        cell(l, v, i, a) == cell(l, v, i - 1, a),
        cell(l, v, i, a) != 0,
        id == good::encode(v, i, a, b),
{
    let e = good::end(id);
    chord_ends(l, v, i, a, e, good::value(l, id));
    assert(good::unit_inside(l, v, i, a, good::value(l, id)));
    if e < b {
        assert(!changes(l, v, i, e));
    }
    if b < e {
        assert(quiet(l, v, i, b));
    }
    assert(id == id / 262144 * 262144 + id % 262144);
    assert(id % 262144 == id % 262144 / 4096 * 4096 + id % 4096);
    assert(id % 4096 == id % 4096 / 64 * 64 + id % 64);
}

spec fn front(l: Seq<u16>, v: bool, i: int, t: u64, out: Seq<ValuedChord>) -> bool {
    all_good(l, v, out) && ordered(out) && ids(out).no_duplicates() && (forall|x: u64|
        x < 64 && #[trigger] bit(t, x) ==> candidate(l, v, i, x as int)) && (forall|k: int|
        0 <= k < out.len() ==> (#[trigger] out[k]).line() <= i && (out[k].line() == i ==> forall|
            x: u64,
        |
            x < 64 && #[trigger] bit(t, x) ==> out[k].start() < x)) && (forall|id: int|
        good::good(l, id) && good::vertical(id) == v && good::line(id) <= i && !#[trigger] ids(
            out,
        ).contains(id) ==> good::line(id) == i && bit(t, good::start(id) as u64))
}

pub(super) open spec fn candidate(l: Seq<u16>, v: bool, i: int, p: int) -> bool {
    tip(l, v, i, p) && cell(l, v, i, p) == cell(l, v, i - 1, p) && cell(l, v, i, p) != 0
}

pub(super) open spec fn starts(l: Seq<u16>, v: bool, i: int, t: u64) -> bool {
    forall|p: u64| 0 < p < 64 ==> (#[trigger] bit(t, p) <==> candidate(l, v, i, p as int))
}

proof fn begin(l: Seq<u16>, v: bool, i: int, t: u64, out: Seq<ValuedChord>)
    requires
        1 <= i < 64,
        starts(l, v, i, t),
        !bit(t, 0),
        axis_collected(l, v, out, i),
    ensures
        front(l, v, i, t, out),
{
    assert forall|id: int|
        good::good(l, id) && good::vertical(id) == v && good::line(id) <= i && !#[trigger] ids(
            out,
        ).contains(id) implies good::line(id) == i && bit(t, good::start(id) as u64) by {
        chord_ends(l, v, i, good::start(id), good::end(id), good::value(l, id));
        assert(good::unit_inside(l, v, i, good::start(id), good::value(l, id)));
        assert(candidate(l, v, i, good::start(id)));
    }
}

proof fn next_boundary(
    l: Seq<u16>,
    v: bool,
    i: int,
    a: u64,
    b: u64,
    s: u64,
    m: u64,
    e: u64,
    right: bool,
)
    requires
        boundary(l, v, i - 1, a),
        boundary(l, v, i, b),
        0 < s < 64,
        tip(l, v, i, s as int),
        m == (a | b) & ((u64::MAX << s) << 1u64),
        e == vstd::std_specs::bits::u64_trailing_zeros(m),
        right == (e < 64 && bit(a ^ b, e)),
    ensures
        span(l, v, i, s as int, e as int),
        right == tip(l, v, i, e as int),
{
    vstd::std_specs::bits::axiom_u64_trailing_zeros(m);
    assert forall|x: u64| x < 64 implies (#[trigger] bit(m, x) <==> s < x && (bit(a, x) || bit(
        b,
        x,
    ))) by {
        assert(bit(m, x) <==> s < x && (bit(a, x) || bit(b, x))) by (bit_vector)
            requires
                m == (a | b) & ((u64::MAX << s) << 1u64),
                0 < s < 64,
                x < 64,
        ;
    }
    assert forall|x: int| s < x < e implies !#[trigger] changes(l, v, i, x) && !changes(
        l,
        v,
        i - 1,
        x,
    ) by {
        assert(!bit(m, x as u64));
        assert(!bit(a, x as u64) && !bit(b, x as u64));
    }

    if e < 64 {
        assert(bit(m, e));
        assert(bit(a, e) == changes(l, v, i - 1, e as int));
        assert(bit(b, e) == changes(l, v, i, e as int));
        assert(bit(a ^ b, e) == (bit(a, e) != bit(b, e))) by (bit_vector)
            requires
                e < 64,
        ;
    }
}

} // verus!
verus! {

proof fn push_ready(
    l: Seq<u16>,
    v: bool,
    i: int,
    t: u64,
    s: u64,
    item: ValuedChord,
    out: Seq<ValuedChord>,
)
    requires
        front(l, v, i, t, out),
        bit(t, s),
        s < 64,
        native_good(l, v, item),
        item.line() == i,
        item.start() == s,
    ensures
        out.len() < 1953,
        all_good(l, v, out.push(item)),
        ordered(out.push(item)),
        ids(out.push(item)).no_duplicates(),
        ids(out.push(item)) == ids(out).push(item.id()),
{
    broadcast use vstd::seq_lib::group_seq_properties;

    assert forall|k: int| 0 <= k < out.len() implies #[trigger] out[k].id() < item.id() by {
        assert(native_good(l, v, out[k]));
        assert(out[k].line() < i || out[k].start() < s);
    }
    if ids(out).contains(item.id()) {
        let k = choose|k: int| 0 <= k < ids(out).len() && ids(out)[k] == item.id();
        assert(out[k].id() == item.id());
    }
    append_capacity(l, v, out, item);
    let after = out.push(item);
    assert forall|j: int, k: int| 0 <= j < k < after.len() implies (#[trigger] after[j]).id() < (
    #[trigger] after[k]).id() by {
        assert(after[j] == out[j]);
        if k < out.len() {
            assert(after[k] == out[k]);
        }
    }
}

proof fn advance(
    l: Seq<u16>,
    v: bool,
    i: int,
    t: u64,
    s: u64,
    e: u64,
    rem: u64,
    before: Seq<ValuedChord>,
    after: Seq<ValuedChord>,
)
    requires
        front(l, v, i, t, before),
        t != 0,
        s == vstd::std_specs::bits::u64_trailing_zeros(t),
        rem == t & ((t - 1) as u64),
        span(l, v, i, s as int, e as int),
        all_good(l, v, after),
        ordered(after),
        ids(after).no_duplicates(),
        after == before || (after.len() == before.len() + 1 && after.take(before.len() as int)
            == before && after.last().line() == i && after.last().start() == s),
        tip(l, v, i, e as int) && cell(l, v, i, s as int) == cell(l, v, i - 1, s as int) && cell(
            l,
            v,
            i,
            s as int,
        ) != 0 ==> ids(after).contains(good::encode(v, i, s as int, e as int)),
    ensures
        front(l, v, i, rem, after),
        rem < t,
{
    broadcast use vstd::seq_lib::group_seq_properties;

    cleared_lowest(t, s, rem);
    assert(after.take(before.len() as int) == before);
    prefix_ids(before, after);
    assert forall|k: int| 0 <= k < after.len() implies (#[trigger] after[k]).line() <= i && (
    after[k].line() == i ==> forall|x: u64|
        x < 64 && #[trigger] bit(rem, x) ==> after[k].start() < x) by {
        if k < before.len() {
            assert(after[k] == before[k]);
            assert(before[k].line() < i || before[k].start() < s);
        } else {
            assert(after[k] == after.last());
        }
    }
    assert forall|id: int|
        good::good(l, id) && good::vertical(id) == v && good::line(id) <= i && !#[trigger] ids(
            after,
        ).contains(id) implies good::line(id) == i && bit(rem, good::start(id) as u64) by {
        assert(!ids(before).contains(id));
        if good::start(id) == s {
            span_unique(l, v, i, s as int, e as int, id);
        }
    }
}

fn line<const H: bool>(
    labels: &DenseLabels64,
    i: usize,
    a: u64,
    b: u64,
    out: &mut ChordBuffer<ValuedChord>,
    initial: u64,
)
    requires
        1 <= i < 64,
        boundary(labels@, !H, i as int - 1, a),
        boundary(labels@, !H, i as int, b),
        starts(labels@, !H, i as int, initial),
        old(out).valid(),
        axis_collected(labels@, !H, old(out)@, i as int),
    ensures
        final(out).valid(),
        axis_collected(labels@, !H, final(out)@, i as int + 1),
{
    let mut pending = initial & !1u64;
    proof {
        assert forall|p: u64| p < 64 implies (#[trigger] bit(pending, p) <==> p > 0 && bit(
            initial,
            p,
        )) by {
            assert(bit(pending, p) <==> p > 0 && bit(initial, p)) by (bit_vector)
                requires
                    p < 64,
                    pending == initial & !1u64,
            ;
        }
        begin(labels@, !H, i as int, pending, out@);
    }
    let rows = labels.rows();
    while pending != 0
        invariant
            1 <= i < 64,
            boundary(labels@, !H, i as int - 1, a),
            boundary(labels@, !H, i as int, b),
            labels@.len() == 4096,
            forall|y: int, x: int|
                0 <= y < 64 && 0 <= x < 64 ==> #[trigger] rows@[y]@[x] == labels@[y * 64 + x],
            out.valid(),
            front(labels@, !H, i as int, pending, out@),
        decreases pending,
    {
        let ghost prior = out@;
        let start = pending.trailing_zeros() as u64;
        let rest = pending & (pending - 1);

        proof {
            cleared_lowest(pending, start, rest);
            assert(tip(labels@, !H, i as int, start as int));
        }
        let m = (a | b) & ((u64::MAX << start) << 1);
        let end = m.trailing_zeros() as u64;
        let right = end < 64 && ((a ^ b) >> end) & 1 == 1;
        proof {
            next_boundary(labels@, !H, i as int, a, b, start, m, end, right);
        }
        if right {
            let x = start as usize;
            let w = if H {
                rows[i][x]
            } else {
                rows[x][i]
            };
            proof {
                assert(cell(labels@, !H, i as int, start as int) == w);
                assert(candidate(labels@, !H, i as int, start as int));
            }
            {
                let item = ValuedChord::on_axis::<H>(i as u8, start as u8, end as u8, w);
                proof {
                    span_chord(labels@, !H, i as int, start as int, end as int, w);
                    push_ready(labels@, !H, i as int, pending, start, item, out@);
                }
                out.push(item);
                proof {
                    broadcast use vstd::seq_lib::group_seq_properties;

                    assert(out@.take(prior.len() as int) == prior);
                    assert(ids(out@).contains(item.id()));
                }
            }
        }
        proof {
            advance(labels@, !H, i as int, pending, start, end, rest, prior, out@);
        }
        pending = rest;
    }
    proof {
        assert forall|id: int|
            good::good(labels@, id) && good::vertical(id) == !H && good::line(id) < i
                + 1 implies #[trigger] ids(out@).contains(id) by {
            let s = good::start(id) as u64;
            assert(!bit(0, s)) by (bit_vector);
        }
    }
}

/// 输入每条线的位 t 表示该线相邻格 t-1 和 t 的标签不同。
pub(super) fn extract<const H: bool>(
    labels: &DenseLabels64,
    masks: &[u64; 64],
    start_masks: &[u64; 64],
    out: &mut ChordBuffer<ValuedChord>,
)
    requires
        old(out).valid(),
        forall|i: int| 0 <= i < 64 ==> boundary(labels@, !H, i, #[trigger] masks@[i]),
        forall|i: int| 0 < i < 64 ==> starts(labels@, !H, i, #[trigger] start_masks@[i]),
    ensures
        final(out).valid(),
        axis_collected(labels@, !H, final(out)@, 64),
{
    out.clear();
    let mut i = 1;
    while i < 64
        invariant
            out.valid(),
            1 <= i <= 64,
            axis_collected(labels@, !H, out@, i as int),
            forall|p: int| 0 < p < 64 ==> starts(labels@, !H, p, #[trigger] start_masks@[p]),
            forall|j: int| 0 <= j < 64 ==> boundary(labels@, !H, j, #[trigger] masks@[j]),
        decreases 64 - i,
    {
        line::<H>(labels, i, masks[i - 1], masks[i], out, start_masks[i]);
        i += 1;
    }
}

} // verus!
verus! {

#[cfg(reject_chord_missing_unit)]
proof fn reject_chord_missing_unit(l: Seq<u16>, v: bool, id: int, items: Seq<ValuedChord>)
    requires
        good::good(l, id),
        good::vertical(id) == v,
        good::end(id) == good::start(id) + 1,
        axis_collected(l, v, items, 64),
{
    assert(!ids(items).contains(id));
}

} // verus!
