//! 闭弦扫线事件可用于统计非孤立弦、检查端点覆盖和生成邻接表。
#[cfg(verus_only)]
use super::matching::proof::{edge_in, rows_valid, transposed};
use super::{
    fixed::FixedVec,
    matching::{IMAGE64_MAX_CONFLICT_EDGES, OFFSET_COUNT},
    types::ValuedChord,
};
use vstd::prelude::*;

#[cfg(verus_only)]
pub(super) mod proof {
    use super::*;
    verus! {

pub(crate) open spec fn chords_valid(chords: Seq<ValuedChord>, vertical: bool) -> bool {
    chords.len() <= 1953 && (forall|i: int|
        0 <= i < chords.len() ==> (#[trigger] chords[i]).well_formed(vertical)) && forall|
        i: int,
        j: int,
    |
        #![auto]
        0 <= i < j < chords.len() ==> chords[i].line() < chords[j].line() || chords[i].line()
            == chords[j].line() && chords[i].end() < chords[j].start()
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

pub(crate) open spec fn adjacent(c: ValuedChord, b: Seq<ValuedChord>) -> bool {
    exists|j: int| 0 <= j < b.len() && #[trigger] closed_conflict(c, b[j])
}

pub(crate) open spec fn involved(a: Seq<ValuedChord>, b: Seq<ValuedChord>, n: int) -> Set<int> {
    crate::optimal::matching::proof::index_domain(n as nat).filter(|i: int| adjacent(a[i], b))
}

pub(crate) open spec fn horizontal_first(h: Seq<ValuedChord>, v: Seq<ValuedChord>) -> bool {
    involved(h, v, h.len() as int).len() < involved(v, h, v.len() as int).len()
}

pub(super) proof fn count_step(a: Seq<ValuedChord>, b: Seq<ValuedChord>, i: int)
    requires
        0 <= i < a.len(),
    ensures
        involved(a, b, i + 1).len() == involved(a, b, i).len() + if adjacent(a[i], b) {
            1int
        } else {
            0int
        },
{
    broadcast use vstd::set_lib::group_set_properties;

    crate::optimal::hk::cover_proof::vertices_view(i as nat);
    crate::optimal::hk::cover_proof::vertices_view((i + 1) as nat);
    let prev = involved(a, b, i);
    if adjacent(a[i], b) {
        assert(!prev.contains(i));
        assert(involved(a, b, i + 1) =~= prev.insert(i));
    } else {
        assert(involved(a, b, i + 1) =~= prev);
    }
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

pub(crate) open spec fn built(
    a: Seq<ValuedChord>,
    b: Seq<ValuedChord>,
    o: Seq<u16>,
    e: Seq<u16>,
) -> bool {
    graph_exact(a, b, o, e) && rows_valid(o, e.len()) && (forall|k: int|
        0 <= k < e.len() ==> #[trigger] e[k] < b.len())
}

pub(crate) proof fn dual(
    a: Seq<ValuedChord>,
    b: Seq<ValuedChord>,
    o: Seq<u16>,
    e: Seq<u16>,
    t: Seq<u16>,
    u: Seq<u16>,
)
    requires
        built(a, b, o, e),
        built(b, a, t, u),
    ensures
        transposed(o, e, t, u, b.len()),
{
}

} // verus!
}
#[cfg(verus_only)]
use proof::*;
verus! {

spec fn prefix(a: Seq<ValuedChord>, b: Seq<ValuedChord>, n: int, o: Seq<u16>, e: Seq<u16>) -> bool {
    0 <= n <= a.len() && o.len() == n + 1 && rows_valid(o, e.len()) && (forall|k: int|
        0 <= k < e.len() ==> #[trigger] e[k] < b.len()) && (forall|i: int|
        0 <= i < n ==> #[trigger] row(a[i], b, 0, e.subrange(o[i] as int, o[i + 1] as int))) && (n
        < a.len() ==> e.len() <= (a[n].line() - 1) * 63 + a[n].start() - 1)
}

proof fn add_row(
    a: Seq<ValuedChord>,
    b: Seq<ValuedChord>,
    v: bool,
    i: int,
    o: Seq<u16>,
    e: Seq<u16>,
    f: Seq<u16>,
)
    requires
        chords_valid(a, !v),
        chords_valid(b, v),
        prefix(a, b, i, o, e),
        i < a.len(),
        e.len() <= f.len() <= 3969,
        f.take(e.len() as int) == e,
        row(a[i], b, 0, f.skip(e.len() as int)),
    ensures
        prefix(a, b, i + 1, o.push(f.len() as u16), f),
{
    let p = o.push(f.len() as u16);
    assert forall|j: int, k: int| 0 <= j <= k < p.len() implies #[trigger] p[j]
        <= #[trigger] p[k] by {
        if k < o.len() {
            assert(o[j] <= o[k]);
        } else if j < o.len() {
            assert(o[j] <= o[i]);
        }
    }
    assert forall|k: int| 0 <= k < f.len() implies #[trigger] f[k] < b.len() by {
        if k < e.len() {
            assert(f[k] == e[k]);
        } else {
            assert(f.skip(e.len() as int)[k - e.len()] == f[k]);
        }
    }
    assert forall|j: int| 0 <= j <= i implies #[trigger] row(
        a[j],
        b,
        0,
        f.subrange(p[j] as int, p[j + 1] as int),
    ) by {
        if j == i {
            assert(f.subrange(p[j] as int, p[j + 1] as int) =~= f.skip(e.len() as int));
        } else {
            assert(o[j + 1] <= o[i]);
            assert(f.subrange(p[j] as int, p[j + 1] as int) =~= e.subrange(
                o[j] as int,
                o[j + 1] as int,
            ));
        }
    }
    if i + 1 < a.len() {
        assert(a[i].well_formed(!v));
        assert(a[i + 1].well_formed(!v));
    }
}

proof fn complete(a: Seq<ValuedChord>, b: Seq<ValuedChord>, v: bool, o: Seq<u16>, e: Seq<u16>)
    requires
        chords_valid(a, !v),
        chords_valid(b, v),
        prefix(a, b, a.len() as int, o, e),
    ensures
        built(a, b, o, e),
{
    assert forall|i: int, j: int| 0 <= i < a.len() && 0 <= j < b.len() implies (#[trigger] edge_in(
        o,
        e,
        i,
        j,
    ) <==> closed_conflict(a[i], b[j])) by {
        let r = e.subrange(o[i] as int, o[i + 1] as int);
        assert(row(a[i], b, 0, r));
        let p = b[j].line() as u64;
        assert((0u64 >> p) & 1 == 0) by (bit_vector);
        assert(!bit(0, b[j].line()));
    }
}

// 判别根侧时只需要知道有没有邻点，无需逐个枚举交点。
pub(super) struct Sweep {
    open: [u64; 64],
    close: [u64; 64],
    owner: [u16; 64],
}

impl Sweep {
    pub(super) closed spec fn ready(&self, b: Seq<ValuedChord>) -> bool {
        events(b, 0, self.open@, self.close@) && cursor(b, 0, 0, self.owner@)
    }

    #[inline]
    pub(super) fn prepare<const V: bool>(b: &[ValuedChord]) -> (result: Self)
        requires
            chords_valid(b@, V),
        ensures
            result.ready(b@),
    {
        let mut result = Self { open: [0u64;64], close: [0u64;64], owner: [0u16;64] };
        init::<V>(b, &mut result.open, &mut result.close, &mut result.owner);
        result
    }

    #[inline]
    pub(super) fn count<const H: bool>(&self, a: &[ValuedChord], _b: &[ValuedChord]) -> (result:
        usize)
        requires
            chords_valid(a@, !H),
            chords_valid(_b@, H),
            self.ready(_b@),
        ensures
            result == involved(a@, _b@, a@.len() as int).len(),
    {
        let mut planes = [0u64;64];
        let mut pos = 0usize;
        let mut m = 0u64;
        proof {
            assert forall|y: int| 0 <= y < 64 implies !#[trigger] bit(0, y) by {
                let p = y as u64;
                assert((0u64 >> p) & 1 == 0) by (bit_vector);
            }
        }
        while pos < 63
            invariant
                pos < 64,
                active(_b@, pos as int, m),
                chords_valid(_b@, H),
                self.ready(_b@),
                forall|x: int| 0 < x <= pos ==> active(_b@, x, #[trigger] planes@[x]),
            decreases 63 - pos,
        {
            proof {
                advance_mask(_b@, H, pos as int, m, self.open@, self.close@);
            }
            m = (m & !self.close[pos]) | self.open[pos + 1];
            pos += 1;
            planes[pos] = m;
        }
        proof {
            crate::optimal::hk::cover_proof::vertices_view(0);
            assert(involved(a@, _b@, 0) =~= Set::<int>::empty());
        }
        let mut n = 0usize;
        let mut i = 0usize;
        while i < a.len()
            invariant
                i <= a@.len(),
                chords_valid(a@, !H),
                chords_valid(_b@, H),
                forall|x: int| 0 < x < 64 ==> active(_b@, x, #[trigger] planes@[x]),
                n == involved(a@, _b@, i as int).len(),
                n <= i,
            decreases a@.len() - i,
        {
            let c = a[i].chord;
            let (l, r, k) = if H {
                (c.x1, c.x2, c.y1)
            } else {
                (c.y1, c.y2, c.x1)
            };
            let m = planes[k as usize];
            let hits = m & (u64::MAX << l) & (u64::MAX >> (63 - r));
            proof {
                has_neighbor(a@[i as int], _b@, H, m, hits);
                count_step(a@, _b@, i as int);
            }
            n += (hits != 0) as usize;
            i += 1;
        }
        n
    }
}

proof fn has_neighbor(c: ValuedChord, b: Seq<ValuedChord>, v: bool, m: u64, hits: u64)
    requires
        c.well_formed(!v),
        chords_valid(b, v),
        active(b, c.line(), m),
        hits == m & (u64::MAX << (c.start() as u8)) & (u64::MAX >> ((63 - c.end()) as u8)),
    ensures
        hits != 0 <==> adjacent(c, b),
{
    let s = c.start() as u8;
    let e = c.end() as u8;
    assert forall|y: int| 0 <= y < 64 implies (#[trigger] bit(hits, y) <==> s <= y <= e && live(
        b,
        c.line(),
        y,
    )) by {
        let p = y as u64;
        assert(((hits >> p) & 1 == 1) == (s <= p <= e && (m >> p) & 1 == 1)) by (bit_vector)
            requires
                hits == m & (u64::MAX << s) & (u64::MAX >> ((63 - e) as u8)),
                p < 64,
                s <= e < 64,
        ;
        assert(bit(m, y) == live(b, c.line(), y));
    }
    if hits != 0 {
        let y = vstd::std_specs::bits::u64_trailing_zeros(hits) as u64;
        clear(hits, y, hits & ((hits - 1) as u64));
        assert(live(b, c.line(), y as int));
        let j = choose|j: int|
            0 <= j < b.len() && (#[trigger] b[j]).line() == y && b[j].start() <= c.line()
                <= b[j].end();
        assert(closed_conflict(c, b[j]));
    } else if adjacent(c, b) {
        let j = choose|j: int| 0 <= j < b.len() && #[trigger] closed_conflict(c, b[j]);
        let y = b[j].line();
        assert(b[j].well_formed(v));
        assert(live(b, c.line(), y));
        assert(bit(hits, y));
        let p = y as u64;
        assert(((0u64 >> p) & 1) == 0) by (bit_vector);
    }
}

/// 两端都计入邻接。按格线和起点递增处理，同向互斥保证每个交点仅写一次。
pub(super) fn build<const H: bool>(
    a: &[ValuedChord],
    b: &[ValuedChord],
    offsets: &mut FixedVec<u16, OFFSET_COUNT>,
    edges: &mut FixedVec<u16, IMAGE64_MAX_CONFLICT_EDGES>,
)
    requires
        chords_valid(a@, !H),
        chords_valid(b@, H),
        old(offsets).valid(),
        old(edges).valid(),
    ensures
        final(offsets).valid(),
        final(edges).valid(),
        built(a@, b@, final(offsets)@, final(edges)@),
{
    let initial = Sweep::prepare::<H>(b);
    build_from::<H>(a, b, &initial, offsets, edges);
}

/// 两端都计入邻接。按格线和起点递增处理，同向互斥保证每个交点仅写一次。
pub(super) fn build_from<const H: bool>(
    a: &[ValuedChord],
    _b: &[ValuedChord],
    initial: &Sweep,
    offsets: &mut FixedVec<u16, OFFSET_COUNT>,
    edges: &mut FixedVec<u16, IMAGE64_MAX_CONFLICT_EDGES>,
)
    requires
        initial.ready(_b@),
        chords_valid(a@, !H),
        chords_valid(_b@, H),
        old(offsets).valid(),
        old(edges).valid(),
    ensures
        final(offsets).valid(),
        final(edges).valid(),
        built(a@, _b@, final(offsets)@, final(edges)@),
{
    let mut owner = initial.owner;
    let open = &initial.open;
    let close = &initial.close;
    edges.clear();
    offsets.clear();
    offsets.push(0);
    let mut i = 0;
    let mut pos = 0usize;
    let mut mask = 0u64;
    proof {
        assert forall|y: int| 0 <= y < 64 implies !#[trigger] bit(0, y) by {
            let p = y as u64;
            assert(((0u64 >> p) & 1) == 0) by (bit_vector);
        }
        if a@.len() > 0 {
            assert(a@[0].well_formed(!H));
        }
    }
    while i < a.len()
        invariant
            chords_valid(a@, !H),
            chords_valid(_b@, H),
            events(_b@, 0, open@, close@),
            cursor(_b@, 0, pos as int, owner@),
            active(_b@, pos as int, mask),
            i <= a@.len(),
            i < a@.len() ==> pos <= a@[i as int].line(),
            edges.valid(),
            offsets.valid(),
            prefix(a@, _b@, i as int, offsets@, edges@),
        decreases a@.len() - i,
    {
        let c = a[i];
        let line = if H {
            c.chord.y1
        } else {
            c.chord.x1
        };
        while pos < line as usize
            invariant
                pos <= line <= 63,
                chords_valid(_b@, H),
                events(_b@, 0, open@, close@),
                cursor(_b@, 0, pos as int, owner@),
                active(_b@, pos as int, mask),
            decreases line - pos,
        {
            let done = close[pos];
            let ghost prior = owner@;
            expire(&mut owner, done);
            proof {
                forward(_b@, H, pos as int, prior, owner@, mask, open@, close@);
            }
            pos += 1;
            mask = (mask & !done) | open[pos];
        }
        let ghost prev = edges@;
        emit::<H>(c, Ghost(_b@), &owner, mask, edges);
        proof {
            add_row(a@, _b@, H, i as int, offsets@, prev, edges@);
        }
        offsets.push(edges.len() as u16);
        i += 1;
    }
    proof {
        complete(a@, _b@, H, offsets@, edges@);
    }
}

} // verus!
verus! {

spec fn bit(m: u64, y: int) -> bool {
    (m >> (y as u64)) & 1 == 1
}

spec fn event(b: Seq<ValuedChord>, first: int, x: int, y: int, start: bool) -> bool {
    exists|j: int|
        first <= j < b.len() && (#[trigger] b[j]).line() == y && if start {
            b[j].start() == x
        } else {
            b[j].end() == x
        }
}

spec fn events(b: Seq<ValuedChord>, first: int, op: Seq<u64>, cl: Seq<u64>) -> bool {
    op.len() == 64 && cl.len() == 64 && forall|x: int, y: int|
        #![trigger bit(op[x],y)]
        #![trigger bit(cl[x],y)]
        0 <= x < 64 && 0 <= y < 64 ==> (bit(op[x], y) == event(b, first, x, y, true) && bit(
            cl[x],
            y,
        ) == event(b, first, x, y, false))
}

spec fn first_at(b: Seq<ValuedChord>, first: int, pos: int, j: int) -> bool {
    first <= j < b.len() && pos <= b[j].end() && (j == first || b[j - 1].line() != b[j].line()
        || b[j - 1].end() < pos)
}

spec fn cursor(b: Seq<ValuedChord>, first: int, pos: int, owner: Seq<u16>) -> bool {
    owner.len() == 64 && forall|j: int| #[trigger]
        first_at(b, first, pos, j) ==> owner[b[j].line()] == j
}

spec fn live(b: Seq<ValuedChord>, x: int, y: int) -> bool {
    exists|j: int|
        0 <= j < b.len() && (#[trigger] b[j]).line() == y && b[j].start() <= x <= b[j].end()
}

spec fn active(b: Seq<ValuedChord>, x: int, m: u64) -> bool {
    forall|y: int| 0 <= y < 64 ==> (#[trigger] bit(m, y) == live(b, x, y))
}

proof fn mark(m: u64, x: u8)
    requires
        x < 64,
    ensures
        forall|y: int|
            0 <= y < 64 ==> (#[trigger] bit(m | (1u64 << x), y) <==> bit(m, y) || y == x),
{
    assert forall|y: int| 0 <= y < 64 implies (#[trigger] bit(m | (1u64 << x), y) <==> bit(m, y)
        || y == x) by {
        let k = y as u64;
        assert((((m | (1u64 << x)) >> k) & 1 == 1) == ((m >> k) & 1 == 1 || k == x)) by (bit_vector)
            requires
                x < 64,
                k < 64,
        ;
    }
}

proof fn event_step(
    b: Seq<ValuedChord>,
    j: int,
    op: Seq<u64>,
    cl: Seq<u64>,
    owner: Seq<u16>,
    v: bool,
)
    requires
        chords_valid(b, v),
        0 <= j < b.len(),
        events(b, j + 1, op, cl),
        cursor(b, j + 1, 0, owner),
    ensures
        events(
            b,
            j,
            op.update(b[j].start(), op[b[j].start()] | (1u64 << (b[j].line() as u8))),
            cl.update(b[j].end(), cl[b[j].end()] | (1u64 << (b[j].line() as u8))),
        ),
        cursor(b, j, 0, owner.update(b[j].line(), j as u16)),
{
    let c = b[j];
    mark(op[c.start()], c.line() as u8);
    mark(cl[c.end()], c.line() as u8);
    let a = op.update(c.start(), op[c.start()] | (1u64 << (c.line() as u8)));
    let d = cl.update(c.end(), cl[c.end()] | (1u64 << (c.line() as u8)));
    assert forall|x: int, y: int|
        #![trigger bit(a[x],y)]
        #![trigger bit(d[x],y)]
        0 <= x < 64 && 0 <= y < 64 implies (bit(a[x], y) == event(b, j, x, y, true) && bit(d[x], y)
        == event(b, j, x, y, false)) by {
        assert(bit(op[x], y) == event(b, j + 1, x, y, true));
        assert(bit(cl[x], y) == event(b, j + 1, x, y, false));
        if x == c.start() {
            assert(bit(a[x], y) == (bit(op[x], y) || y == c.line()));
        }
        if x == c.end() {
            assert(bit(d[x], y) == (bit(cl[x], y) || y == c.line()));
        }
    }
    assert forall|k: int| #[trigger] first_at(b, j, 0, k) implies owner.update(
        c.line(),
        j as u16,
    )[b[k].line()] == k by {
        if k > j {
            assert(first_at(b, j + 1, 0, k));
            if k > j + 1 {
                assert(b[j].line() <= b[k - 1].line() <= b[k].line());
            }
        }
    }
}

fn init<const V: bool>(
    b: &[ValuedChord],
    op: &mut [u64; 64],
    cl: &mut [u64; 64],
    owner: &mut [u16; 64],
)
    requires
        chords_valid(b@, V),
    ensures
        events(b@, 0, final(op)@, final(cl)@),
        cursor(b@, 0, 0, final(owner)@),
{
    *op = [0;64];
    *cl = [0;64];
    let mut j = b.len();
    proof {
        assert forall|y: int| 0 <= y < 64 implies !#[trigger] bit(0, y) by {
            let p = y as u64;
            assert(((0u64 >> p) & 1) == 0) by (bit_vector);
        }
    }
    while j > 0
        invariant
            chords_valid(b@, V),
            j <= b@.len(),
            events(b@, j as int, op@, cl@),
            cursor(b@, j as int, 0, owner@),
        decreases j,
    {
        j -= 1;
        proof {
            event_step(b@, j as int, op@, cl@, owner@, V);
        }
        let c = b[j].chord;
        let (line, x, e) = if V {
            (c.x1, c.y1, c.y2)
        } else {
            (c.y1, c.x1, c.x2)
        };
        owner[line as usize] = j as u16;
        op[x as usize] |= 1u64 << line;
        cl[e as usize] |= 1u64 << line;
    }
}

proof fn clear(m: u64, k: u64, next: u64)
    requires
        m != 0,
        k == vstd::std_specs::bits::u64_trailing_zeros(m),
        next == m & ((m - 1) as u64),
    ensures
        next < m,
        k < 64,
        bit(m, k as int),
        forall|p: int| 0 <= p < 64 ==> (#[trigger] bit(next, p) <==> bit(m, p) && p != k),
        forall|p: int| 0 <= p < 64 && #[trigger] bit(next, p) ==> k < p,
{
    super::sparse::proof::cleared_lowest(m, k, next);
    assert forall|p: int| 0 <= p < 64 implies (#[trigger] bit(next, p) <==> bit(m, p) && p
        != k) by {
        assert(super::sparse::proof::bit(next, p as u64) == bit(next, p));
    }
}

fn expire(owner: &mut [u16; 64], mask: u64)
    ensures
        forall|y: int|
            0 <= y < 64 && old(owner)@[y] < 1953 ==> #[trigger] final(owner)@[y] == old(owner)@[y]
                + if bit(mask, y) {
                1int
            } else {
                0int
            },
{
    let mut done = mask;
    while done != 0
        invariant
            forall|y: int| 0 <= y < 64 && #[trigger] bit(done, y) ==> bit(mask, y),
            forall|y: int|
                0 <= y < 64 && old(owner)@[y] < 1953 ==> #[trigger] owner@[y] == old(owner)@[y]
                    + if bit(mask, y) && !bit(done, y) {
                    1int
                } else {
                    0int
                },
        decreases done,
    {
        let slot = done.trailing_zeros() as u64;
        let next = done & (done - 1);
        proof {
            clear(done, slot, next);
        }
        owner[slot as usize] = owner[slot as usize].wrapping_add(1);
        done = next;
    }
    proof {
        assert forall|y: int| 0 <= y < 64 implies !#[trigger] bit(0, y) by {
            let p = y as u64;
            assert(((0u64 >> p) & 1) == 0) by (bit_vector);
        }
    }
}

proof fn advance_mask(b: Seq<ValuedChord>, v: bool, x: int, m: u64, op: Seq<u64>, cl: Seq<u64>)
    requires
        chords_valid(b, v),
        0 <= x < 63,
        active(b, x, m),
        events(b, 0, op, cl),
    ensures
        active(b, x + 1, (m & !cl[x]) | op[x + 1]),
{
    let c = cl[x];
    let s = op[x + 1];
    assert forall|y: int| 0 <= y < 64 implies (#[trigger] bit((m & !c) | s, y) == live(
        b,
        x + 1,
        y,
    )) by {
        let p = y as u64;
        assert(((((m & !c) | s) >> p) & 1 == 1) == (((m >> p) & 1 == 1 && (c >> p) & 1 != 1) || (s
            >> p) & 1 == 1)) by (bit_vector)
            requires
                p < 64,
        ;
        assert(bit(c, y) == event(b, 0, x, y, false));
        assert(bit(s, y) == event(b, 0, x + 1, y, true));
        if live(b, x + 1, y) {
            let k = choose|k: int|
                0 <= k < b.len() && (#[trigger] b[k]).line() == y && b[k].start() <= x + 1
                    <= b[k].end();
            if b[k].start() <= x && bit(c, y) {
                let j = choose|j: int|
                    0 <= j < b.len() && (#[trigger] b[j]).line() == y && b[j].end() == x;
                assert(false);
            }
        }
        if bit(m, y) {
            let k = choose|k: int|
                0 <= k < b.len() && (#[trigger] b[k]).line() == y && b[k].start() <= x
                    <= b[k].end();
            if b[k].end() == x {
                assert(bit(c, y));
            }
        }
        if bit(s, y) {
            let k = choose|k: int|
                0 <= k < b.len() && (#[trigger] b[k]).line() == y && b[k].start() == x + 1;
            assert(b[k].well_formed(v));
        }
    }
}

proof fn forward(
    b: Seq<ValuedChord>,
    v: bool,
    x: int,
    owner: Seq<u16>,
    new: Seq<u16>,
    m: u64,
    op: Seq<u64>,
    cl: Seq<u64>,
)
    requires
        chords_valid(b, v),
        0 <= x < 63,
        cursor(b, 0, x, owner),
        active(b, x, m),
        events(b, 0, op, cl),
        new.len() == 64,
        forall|y: int|
            0 <= y < 64 && owner[y] < 1953 ==> #[trigger] new[y] == owner[y] + if bit(cl[x], y) {
                1int
            } else {
                0int
            },
    ensures
        cursor(b, 0, x + 1, new),
        active(b, x + 1, (m & !cl[x]) | op[x + 1]),
{
    let c = cl[x];
    let s = op[x + 1];
    advance_mask(b, v, x, m, op, cl);
    assert forall|k: int| #[trigger] first_at(b, 0, x + 1, k) implies new[b[k].line()] == k by {
        let y = b[k].line();
        assert(bit(c, y) == event(b, 0, x, y, false));
        if bit(c, y) {
            let j = choose|j: int|
                0 <= j < b.len() && (#[trigger] b[j]).line() == y && b[j].end() == x;
            assert(j < k);
            if j < k - 1 {
                assert(b[j].line() <= b[k - 1].line() <= b[k].line());
                assert(b[j].end() < b[k - 1].start());
            }
            assert(j == k - 1);
            if j > 0 {
                assert(b[j - 1].line() < y || b[j - 1].end() < b[j].start());
            }
            assert(first_at(b, 0, x, j));
        } else {
            assert(first_at(b, 0, x, k));
        }
    }
}

} // verus!
verus! {

spec fn window(c: ValuedChord, b: Seq<ValuedChord>, owner: Seq<u16>, m: u64) -> bool {
    (forall|y: int|
        0 <= y < 64 && #[trigger] bit(m, y) ==> c.start() <= y <= c.end() && owner[y] < b.len()
            && b[owner[y] as int].line() == y && closed_conflict(c, b[owner[y] as int]))
}

proof fn hits_at(c: ValuedChord, b: Seq<ValuedChord>, v: bool, m: u64, owner: Seq<u16>, hits: u64)
    requires
        c.well_formed(!v),
        chords_valid(b, v),
        cursor(b, 0, c.line(), owner),
        active(b, c.line(), m),
        hits == m & (u64::MAX << (c.start() as u8)) & (u64::MAX >> ((63 - c.end()) as u8)),
    ensures
        window(c, b, owner, hits),
        forall|j: int|
            0 <= j < b.len() && #[trigger] closed_conflict(c, b[j]) ==> bit(hits, b[j].line()),
{
    let s = c.start() as u8;
    let e = c.end() as u8;
    assert forall|y: int| 0 <= y < 64 implies (#[trigger] bit(hits, y) <==> s <= y <= e && live(
        b,
        c.line(),
        y,
    )) by {
        let p = y as u64;
        assert(((hits >> p) & 1 == 1) == (s <= p <= e && (m >> p) & 1 == 1)) by (bit_vector)
            requires
                hits == m & (u64::MAX << s) & (u64::MAX >> ((63 - e) as u8)),
                1 <= s < e <= 63,
                p < 64,
        ;
        assert(bit(m, y) == live(b, c.line(), y));
    }
    assert forall|y: int| 0 <= y < 64 && #[trigger] bit(hits, y) implies c.start() <= y <= c.end()
        && owner[y] < b.len() && b[owner[y] as int].line() == y && closed_conflict(
        c,
        b[owner[y] as int],
    ) by {
        let j = choose|j: int|
            0 <= j < b.len() && (#[trigger] b[j]).line() == y && b[j].start() <= c.line()
                <= b[j].end();
        if j > 0 {
            assert(b[j - 1].line() < y || b[j - 1].end() < b[j].start());
        }
        assert(first_at(b, 0, c.line(), j));
    }
    assert forall|j: int| 0 <= j < b.len() && #[trigger] closed_conflict(c, b[j]) implies bit(
        hits,
        b[j].line(),
    ) by {
        assert(live(b, c.line(), b[j].line()));
    }
}

spec fn row(c: ValuedChord, b: Seq<ValuedChord>, m: u64, ids: Seq<u16>) -> bool {
    ids.no_duplicates() && (forall|k: int| 0 <= k < ids.len() ==> #[trigger] ids[k] < b.len()) && (
    forall|j: u16|
        j < b.len() ==> (#[trigger] ids.contains(j) <==> closed_conflict(c, b[j as int]) && !bit(
            m,
            b[j as int].line(),
        ))) && ids.len() <= c.end() - c.start() + 1 && (forall|y: int|
        0 <= y < 64 && #[trigger] bit(m, y) ==> ids.len() <= y - c.start())
}

proof fn next_hit(
    c: ValuedChord,
    b: Seq<ValuedChord>,
    v: bool,
    m: u64,
    owner: Seq<u16>,
    ids: Seq<u16>,
    k: u64,
    next: u64,
)
    requires
        c.well_formed(!v),
        chords_valid(b, v),
        owner.len() == 64,
        window(c, b, owner, m),
        row(c, b, m, ids),
        m != 0,
        k == vstd::std_specs::bits::u64_trailing_zeros(m),
        next == m & ((m - 1) as u64),
    ensures
        window(c, b, owner, next),
        row(c, b, next, ids.push(owner[k as int])),
        ids.len() <= c.end() - c.start(),
{
    broadcast use vstd::seq_lib::group_seq_properties;

    clear(m, k, next);
    let id = owner[k as int];
    assert(!ids.contains(id));
    assert forall|q: u16| q < b.len() implies (#[trigger] ids.push(id).contains(q)
        <==> closed_conflict(c, b[q as int]) && !bit(next, b[q as int].line())) by {
        let j = q as int;
        assert(b[j].well_formed(v));
        assert(ids.contains(j as u16) == (closed_conflict(c, b[j]) && !bit(m, b[j].line())));
        if closed_conflict(c, b[j]) && b[j].line() == k {
            assert(j == id);
        }
    }
}

#[inline]
fn emit<const V: bool>(
    c: ValuedChord,
    Ghost(b): Ghost<Seq<ValuedChord>>,
    owner: &[u16; 64],
    m: u64,
    edges: &mut FixedVec<u16, IMAGE64_MAX_CONFLICT_EDGES>,
)
    requires
        c.well_formed(!V),
        chords_valid(b, V),
        cursor(b, 0, c.line(), owner@),
        active(b, c.line(), m),
        old(edges).valid(),
        old(edges)@.len() <= (c.line() - 1) * 63 + c.start() - 1,
    ensures
        final(edges).valid(),
        final(edges)@.len() >= old(edges)@.len(),
        final(edges)@.take(old(edges)@.len() as int) == old(edges)@,
        row(c, b, 0, final(edges)@.skip(old(edges)@.len() as int)),
{
    let (x, e) = if V {
        (c.chord.x1, c.chord.x2)
    } else {
        (c.chord.y1, c.chord.y2)
    };
    let mut hits = m & (u64::MAX << x) & (u64::MAX >> (63 - e));
    let ghost start = edges@.len() as int;
    proof {
        hits_at(c, b, V, m, owner@, hits);
        assert(edges@.skip(start) == Seq::<u16>::empty());
    }
    while hits != 0
        invariant
            c.well_formed(!V),
            chords_valid(b, V),
            window(c, b, owner@, hits),
            edges.valid(),
            start == old(edges)@.len() <= (c.line() - 1) * 63 + c.start() - 1,
            edges@.len() >= start,
            edges@.take(start) == old(edges)@,
            row(c, b, hits, edges@.skip(start)),
        decreases hits,
    {
        let k = hits.trailing_zeros() as u64;
        let next = hits & (hits - 1);
        let ghost prior = edges@;
        proof {
            clear(hits, k, next);
            next_hit(c, b, V, hits, owner@, edges@.skip(start), k, next);
        }
        let id = owner[k as usize];
        edges.push(id);
        proof {
            assert(edges@.take(start) =~= prior.take(start));
            assert(edges@.skip(start) =~= prior.skip(start).push(id));
        }
        hits = next;
    }
}

} // verus!
#[cfg(verus_only)]
mod negative_checks {
    use super::*;
    verus! {

// 同一组闭弦同时覆盖起点、终点、间隙及同列第二条弦的编号递进。
fn sweep_example() {
    let a = [
        ValuedChord::on_axis::<true>(1, 1, 5, 7),
        ValuedChord::on_axis::<true>(3, 1, 5, 7),
        ValuedChord::on_axis::<true>(4, 1, 5, 7),
        ValuedChord::on_axis::<true>(5, 1, 5, 7),
    ];
    let b = [
        ValuedChord::on_axis::<false>(1, 1, 3, 7),
        ValuedChord::on_axis::<false>(1, 5, 6, 7),
        ValuedChord::on_axis::<false>(5, 1, 3, 7),
    ];
    let mut o = FixedVec::<u16, 1954>::new(0);
    let mut e = FixedVec::<u16, 3969>::new(0);
    build::<true>(&a, &b, &mut o, &mut e);
    assert(edge_in(o@, e@, 0, 0));
    assert(edge_in(o@, e@, 1, 2));
    assert(!edge_in(o@, e@, 2, 0));
    assert(edge_in(o@, e@, 3, 1));
    #[cfg(reject_sweep_closed_start)]
    assert(!edge_in(o@, e@, 0, 0));
    #[cfg(reject_sweep_closed_end)]
    assert(!edge_in(o@, e@, 1, 2));
    #[cfg(reject_events_expiry)]
    assert(edge_in(o@, e@, 2, 0));
    #[cfg(reject_sweep_lost_chain)]
    assert(!edge_in(o@, e@, 3, 1));
    #[cfg(reject_csr_pair_loss)]
    assert(!edge_in(o@, e@, 0, 2));
    #[cfg(reject_csr_source_frame)]
    assert(b[1].chord.y1 != 5);
    #[cfg(reject_csr_unused_start)]
    assert(o@[0] != 0);
    #[cfg(reject_csr_degree_loss)]
    assert(o@[1] == 0);
    #[cfg(reject_csr_wrong_degree)]
    assert(o@[2] < o@[1]);
    #[cfg(reject_chord_endpoint)]
    assert(!closed_conflict(a@[1], b@[0]));
}

#[cfg(reject_csr_order_duplicate)]
fn reject_duplicate_input() {
    let c = ValuedChord::on_axis::<true>(2, 1, 4, 7);
    let a = [c, c];
    let mut o = FixedVec::<u16, 1954>::new(0);
    let mut e = FixedVec::<u16, 3969>::new(0);
    build::<true>(&a, &[], &mut o, &mut e);
}

#[cfg(reject_sweep_duplicate_edge)]
proof fn reject_duplicate_edge(c: ValuedChord, b: Seq<ValuedChord>, ids: Seq<u16>)
    requires
        row(c, b, 0, ids),
        ids.len() >= 2,
{
    assert(ids[0] == ids[1]);
}

#[cfg(reject_scatter_capacity)]
proof fn reject_capacity(c: ValuedChord, b: Seq<ValuedChord>, ids: Seq<u16>)
    requires
        row(c, b, 0, ids),
        c.well_formed(false),
{
    assert(ids.len() > 63);
}

#[cfg(reject_scatter_prefix)]
proof fn reject_prefix(a: Seq<ValuedChord>, b: Seq<ValuedChord>, o: Seq<u16>, e: Seq<u16>)
    requires
        prefix(a, b, 1, o, e),
        e.len() > 0,
{
    assert(o[1] != e.len());
}

} // verus!
}

verus! {

// 同向闭弦互不相交，所以任意一组选中弦恰有两倍于弦数的不同端点。
spec fn tips(a: Seq<ValuedChord>, s: Set<int>, v: bool, end: bool) -> Set<(int, int)> {
    s.map(|i: int| point(a[i], v, end))
}

spec fn point(c: ValuedChord, v: bool, end: bool) -> (int, int) {
    let p = if end {
        c.end()
    } else {
        c.start()
    };
    if v {
        (p, c.line())
    } else {
        (c.line(), p)
    }
}

spec fn endpoints(a: Seq<ValuedChord>, s: Set<int>, v: bool) -> Set<(int, int)> {
    tips(a, s, v, false).union(tips(a, s, v, true))
}

proof fn distinct(a: Seq<ValuedChord>, s: Set<int>, v: bool)
    requires
        chords_valid(a, v),
        forall|i: int| #[trigger] s.contains(i) ==> 0 <= i < a.len(),
    ensures
        endpoints(a, s, v).len() == 2 * s.len(),
{
    broadcast use vstd::set_lib::group_set_properties;
    broadcast use Set::lemma_map_contains;

    let f = |i: int| point(a[i], v, false);
    let g = |i: int| point(a[i], v, true);

    assert forall|i: int, j: int| #[trigger] s.contains(i) && #[trigger] s.contains(j) implies f(i)
        != g(j) && (i == j || f(i) != f(j) && g(i) != g(j)) by {
        assert(a[i].well_formed(v));
        assert(a[j].well_formed(v));
    }
    assert(s.injective_on(f));
    assert(s.injective_on(g));
    let first = tips(a, s, v, false);
    let last = tips(a, s, v, true);
    vstd::set_lib::lemma_map_size(s, first, f);
    vstd::set_lib::lemma_map_size(s, last, g);
    assert(first.disjoint(last)) by {
        assert forall|p: (int, int)| #[trigger] first.contains(p) implies !last.contains(p) by {
            let i = choose|i: int| s.contains(i) && #[trigger] f(i) == p;
            if last.contains(p) {
                let j = choose|j: int| s.contains(j) && #[trigger] g(j) == p;
            }
        }
    }
    vstd::set_lib::lemma_set_disjoint_lens(first, last);
}

spec fn shared(c: ValuedChord, b: Seq<ValuedChord>, v: bool) -> bool {
    forall|end: bool| #[trigger] shared_at(c, b, v, end)
}

spec fn shared_at(c: ValuedChord, b: Seq<ValuedChord>, v: bool, end: bool) -> bool {
    exists|j: int|
        0 <= j < b.len() && #[trigger] closed_conflict(c, b[j]) && (point(c, v, end) == point(
            b[j],
            !v,
            false,
        ) || point(c, v, end) == point(b[j], !v, true))
}

proof fn shared_event(
    c: ValuedChord,
    b: Seq<ValuedChord>,
    v: bool,
    op: Seq<u64>,
    cl: Seq<u64>,
    x: u8,
    y: u8,
    k: u8,
    p: u64,
)
    requires
        c.well_formed(v),
        chords_valid(b, !v),
        events(b, 0, op, cl),
        x == c.start(),
        y == c.end(),
        k == c.line(),
        p == (1u64 << x) | (1u64 << y),
        (op[k as int] | cl[k as int]) & p == p,
    ensures
        shared(c, b, v),
{
    let o = op[k as int];
    let t = cl[k as int];
    assert forall|end: bool| #[trigger] shared_at(c, b, v, end) by {
        let z = if end {
            y
        } else {
            x
        };
        assert(bit(o, z as int) || bit(t, z as int)) by (bit_vector)
            requires
                (o | t) & p == p,
                p == (1u64 << x) | (1u64 << y),
                x < 64,
                y < 64,
                z == x || z == y,
        ;
        if bit(o, z as int) {
            assert(event(b, 0, k as int, z as int, true));
            let j = choose|j: int|
                0 <= j < b.len() && (#[trigger] b[j]).line() == z && b[j].start() == k;
            assert(b[j].well_formed(!v));
            assert(closed_conflict(c, b[j]));
        } else {
            assert(event(b, 0, k as int, z as int, false));
            let j = choose|j: int|
                0 <= j < b.len() && (#[trigger] b[j]).line() == z && b[j].end() == k;
            assert(b[j].well_formed(!v));
            assert(closed_conflict(c, b[j]));
        }
    }
}

proof fn tip_budget(
    a: Seq<ValuedChord>,
    b: Seq<ValuedChord>,
    v: bool,
    u: Set<int>,
    w: Set<int>,
    isolated: Set<int>,
)
    requires
        chords_valid(a, v),
        chords_valid(b, !v),
        crate::optimal::matching::proof::index_independent(a, b, u, w),
        forall|i: int| 0 <= i < a.len() && !#[trigger] isolated.contains(i) ==> shared(a[i], b, v),
    ensures
        u.len() + w.len() <= isolated.len() + b.len(),
        u.len() + w.len() == isolated.len() + b.len() ==> isolated.subset_of(u),
{
    broadcast use vstd::set_lib::group_set_properties;
    broadcast use Set::lemma_map_contains;

    let d = crate::optimal::matching::proof::index_domain(b.len());
    crate::optimal::hk::cover_proof::vertices_view(b.len());
    let omitted = d.difference(w);
    let taken = u.difference(isolated);
    distinct(a, taken, v);
    distinct(b, omitted, !v);
    let p = endpoints(a, taken, v);
    let q = endpoints(b, omitted, !v);
    assert forall|t: (int, int)| #[trigger] p.contains(t) implies q.contains(t) by {
        let end = tips(a, taken, v, true).contains(t);
        assert(tips(a, taken, v, end).contains(t));
        let i = choose|i: int| taken.contains(i) && #[trigger] point(a[i], v, end) == t;
        assert(shared(a[i], b, v));
        assert(shared_at(a[i], b, v, end));
        let j = choose|j: int|
            0 <= j < b.len() && #[trigger] closed_conflict(a[i], b[j]) && (point(a[i], v, end)
                == point(b[j], !v, false) || point(a[i], v, end) == point(b[j], !v, true));
        assert(omitted.contains(j));
        if point(b[j], !v, false) == t {
            assert(tips(b, omitted, !v, false).contains(t));
        } else {
            assert(tips(b, omitted, !v, true).contains(t));
        }
    }
    vstd::set_lib::lemma_len_subset(p, q);
    vstd::set_lib::lemma_set_difference_len(d, w);
    vstd::set_lib::lemma_set_difference_len(u, isolated);
    assert(d.intersect(w) =~= w);
    vstd::set_lib::lemma_len_subset(u.intersect(isolated), isolated);
    if u.len() + w.len() == isolated.len() + b.len() {
        vstd::set_lib::lemma_subset_equality(u.intersect(isolated), isolated);
    }
}

proof fn endpoint_choice(a: Seq<ValuedChord>, b: Seq<ValuedChord>, v: bool, x: Seq<u16>)
    requires
        chords_valid(a, v),
        chords_valid(b, !v),
        x.no_duplicates(),
        forall|p: int|
            0 <= p < x.len() ==> #[trigger] x[p] < a.len() && !adjacent(a[x[p] as int], b),
        forall|i: int| 0 <= i < a.len() && !#[trigger] x.contains(i as u16) ==> shared(a[i], b, v),
    ensures
        crate::optimal::matching::proof::preferred(a, b, x, Seq::new(b.len(), |i: int| i as u16)),
{
    use crate::optimal::matching::proof::*;
    let s = index_set(x);
    let d = index_domain(b.len());
    index_set_view(x);
    full_indices(b.len());
    crate::optimal::hk::cover_proof::vertices_view(b.len());
    assert forall|i: int| #[trigger] s.contains(i) implies 0 <= i < a.len() && !adjacent(
        a[i],
        b,
    ) by {
        let p = choose|p: int| 0 <= p < x.len() && x[p] == i;
    }
    assert(index_independent(a, b, s, d));
    assert forall|i: int| 0 <= i < a.len() && !#[trigger] s.contains(i) implies shared(
        a[i],
        b,
        v,
    ) by {
        if x.contains(i as u16) {
            let p = choose|p: int| 0 <= p < x.len() && x[p] == i as u16;
            assert(s.contains(x[p] as int));
        }
    }
    assert forall|u: Set<int>, w: Set<int>| #[trigger] index_independent(a, b, u, w) implies u.len()
        + w.len() <= s.len() + b.len() && (u.len() + w.len() == s.len() + b.len() ==> s.subset_of(
        u,
    )) by {
        tip_budget(a, b, v, u, w, s);
    }
    assert forall|u: Set<int>, w: Set<int>| #[trigger]
        index_maximum(a, b, u, w) implies s.subset_of(u) by {
        assert(s.len() + d.len() <= u.len() + w.len());
    }
}

impl Sweep {
    // 两个端点都接到对侧端点的根弦若被选中，必占用对侧两个端点。
    // 每条被排除的对侧弦至多提供两个端点，因此取全对侧和孤立根弦已最优。
    pub(super) fn covered<const H: bool>(
        &self,
        a: &[ValuedChord],
        _b: &[ValuedChord],
        out: &mut crate::optimal::matching::ChordBuffer<u16>,
    ) -> (ok: bool)
        requires
            self.ready(_b@),
            chords_valid(a@, !H),
            chords_valid(_b@, H),
            old(out).valid(),
            old(out)@.len() == 0,
        ensures
            final(out).valid(),
            final(out)@.len() <= a@.len(),
            ok ==> crate::optimal::matching::proof::preferred(
                a@,
                _b@,
                final(out)@,
                Seq::new(_b@.len(), |i: int| i as u16),
            ),
    {
        let mut m = 0u64;
        let mut pos = 0usize;
        let mut i = 0usize;
        proof {
            assert forall|y: int| 0 <= y < 64 implies !#[trigger] bit(0, y) by {
                let p = y as u64;
                assert((0u64 >> p) & 1 == 0) by (bit_vector);
            }
            if a@.len() > 0 {
                assert(a@[0].well_formed(!H));
            }
        }
        while i < a.len()
            invariant
                self.ready(_b@),
                chords_valid(a@, !H),
                chords_valid(_b@, H),
                i <= a@.len(),
                i < a@.len() ==> pos <= a@[i as int].line(),
                active(_b@, pos as int, m),
                out.valid(),
                out@.len() <= i,
                out@.no_duplicates(),
                forall|p: int|
                    0 <= p < out@.len() ==> #[trigger] out@[p] < i && !adjacent(
                        a@[out@[p] as int],
                        _b@,
                    ),
                forall|q: int|
                    0 <= q < i && !#[trigger] out@.contains(q as u16) ==> shared(a@[q], _b@, !H),
            decreases a@.len() - i,
        {
            let c = a[i].chord;
            let (l, r, k) = if H {
                (c.x1, c.x2, c.y1)
            } else {
                (c.y1, c.y2, c.x1)
            };
            let points = (1u64 << l) | (1u64 << r);
            if (self.open[k as usize] | self.close[k as usize]) & points == points {
                proof {
                    shared_event(a@[i as int], _b@, !H, self.open@, self.close@, l, r, k, points);
                }
            } else {
                while pos < k as usize
                    invariant
                        pos <= k < 64,
                        self.ready(_b@),
                        chords_valid(_b@, H),
                        active(_b@, pos as int, m),
                    decreases k - pos,
                {
                    proof {
                        advance_mask(_b@, H, pos as int, m, self.open@, self.close@);
                    }
                    m = (m & !self.close[pos]) | self.open[pos + 1];
                    pos += 1;
                }
                let hits = m & (u64::MAX << l) & (u64::MAX >> (63 - r));
                if hits != 0 {
                    return false;
                }
                let ghost prior = out@;
                proof {
                    has_neighbor(a@[i as int], _b@, H, m, hits);
                }
                out.push(i as u16);
                proof {
                    assert(out@[prior.len() as int] == i);
                    assert(out@.contains(i as u16));
                    assert forall|q: int|
                        0 <= q < i && !#[trigger] out@.contains(q as u16) implies shared(
                        a@[q],
                        _b@,
                        !H,
                    ) by {
                        if prior.contains(q as u16) {
                            let p = choose|p: int| 0 <= p < prior.len() && prior[p] == q as u16;
                            assert(out@[p] == q);
                        }
                    }
                }
            }
            proof {
                if i + 1 < a@.len() {
                    assert(a@[i as int + 1].well_formed(!H));
                }
            }
            i += 1;
        }
        proof {
            endpoint_choice(a@, _b@, !H, out@);
        }
        true
    }
}

} // verus!
