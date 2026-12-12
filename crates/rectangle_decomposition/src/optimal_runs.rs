//! 按相邻的标签变化或竖切位置切出非背景段。
use super::{FixedVec, Rows, Run};
#[cfg(verus_only)]
use super::{
    proof::{bit, cleared_lowest},
    scan::proof::{masks_match, row_runs, selection},
    scan_proof::{bit128, ordered},
    tips::{boundary, changes, constant},
};
#[cfg(verus_only)]
use crate::partition::{
    corners::at,
    split_geometry::{active, row_start_unique, run},
};
use vstd::prelude::*;

verus! {

spec fn edge(l: Seq<u16>, vs: Set<int>, y: int, x: int) -> bool {
    changes(l, false, y, x) || active(vs, x, y)
}

spec fn progress(l: Seq<u16>, vs: Set<int>, y: int, edges: u64, runs: Seq<Run>) -> bool {
    ordered(runs) && runs.len() <= 64 && (forall|i: int|
        0 <= i < runs.len() ==> #[trigger] run(
            l,
            vs,
            y,
            runs[i].x_start as int,
            runs[i].x_end as int,
            runs[i].value,
        )) && (forall|a: int, b: int, v: u16| #[trigger]
        run(l, vs, y, a, b, v) && !bit(edges, a as u64) ==> exists|i: int|
            0 <= i < runs.len() && #[trigger] runs[i] == Run {
                value: v,
                x_start: a as u8,
                x_end: b as u8,
            }) && (forall|x: u64|
        x < 64 && #[trigger] bit(edges, x) ==> edge(l, vs, y, x as int) && runs.len() <= x && (
        forall|i: int| 0 <= i < runs.len() ==> #[trigger] runs[i].x_end <= x) && (forall|p: u64|
            x < p < 64 ==> (#[trigger] bit(edges, p) <==> edge(l, vs, y, p as int))))
}

proof fn begin(l: Seq<u16>, vm: Seq<u128>, y: int, mask: u128, row: u64, edges: u64)
    requires
        0 <= y < 64,
        boundary(l, false, y, row),
        masks_match(l, vm),
        mask == vm[y],
        edges == row | (mask as u64),
    ensures
        progress(l, selection(l, vm), y, edges, Seq::empty()),
{
    let vs = selection(l, vm);
    assert forall|x: u64| x < 64 implies (#[trigger] bit(edges, x) <==> edge(
        l,
        vs,
        y,
        x as int,
    )) by {
        assert(bit(edges, x) == (bit(row, x) || bit128(mask, x as u32))) by (bit_vector)
            requires
                edges == row | (mask as u64),
                x < 64,
        ;
        assert(bit128(vm[y], x as u32) == active(vs, x as int, y));
    }
    assert forall|a: int, b: int, v: u16| #[trigger] run(l, vs, y, a, b, v) implies bit(
        edges,
        a as u64,
    ) by {
        assert(at(l, a, y) == v);
        assert(edge(l, vs, y, a));
    }
}

proof fn step(
    l: Seq<u16>,
    vs: Set<int>,
    y: int,
    edges: u64,
    runs: Seq<Run>,
    a: u64,
    next: u64,
    b: u64,
    v: u16,
    after: Seq<Run>,
)
    requires
        progress(l, vs, y, edges, runs),
        0 <= y < 64,
        edges != 0,
        a == vstd::std_specs::bits::u64_trailing_zeros(edges),
        next == edges & ((edges - 1) as u64),
        b == vstd::std_specs::bits::u64_trailing_zeros(next),
        v == at(l, a as int, y),
        after == if v == 0 {
            runs
        } else {
            runs.push(Run { value: v, x_start: a as u8, x_end: b as u8 })
        },
    ensures
        progress(l, vs, y, next, after),
{
    cleared_lowest(edges, a, next);
    vstd::std_specs::bits::axiom_u64_trailing_zeros(next);
    if b < 64 {
        assert(bit(next, b));
    }
    assert(a < b <= 64);
    assert forall|x: int| a < x < b implies !#[trigger] changes(l, false, y, x) && !active(
        vs,
        x,
        y,
    ) by {
        assert(!bit(next, x as u64));
        assert(!bit(edges, x as u64));
    }
    if v != 0 {
        assert forall|x: int| a <= x < b implies #[trigger] at(l, x, y) == v by {
            constant(l, false, y, a as int, x);
        }
        assert forall|x: int| a < x < b implies !#[trigger] active(vs, x, y) by {
            assert(!changes(l, false, y, x));
        }
        assert(at(l, b as int - 1, y) == v);
        assert(run(l, vs, y, a as int, b as int, v));
    }
    assert forall|i: int| 0 <= i < after.len() implies #[trigger] run(
        l,
        vs,
        y,
        after[i].x_start as int,
        after[i].x_end as int,
        after[i].value,
    ) by {
        if i < runs.len() {
            assert(after[i] == runs[i]);
        }
    }
    assert forall|i: int, j: int| 0 <= i < j < after.len() implies #[trigger] after[i].x_end
        <= #[trigger] after[j].x_start by {
        assert(after[i] == runs[i]);
        if j < runs.len() {
            assert(after[j] == runs[j]);
        }
    }
    assert forall|u: int, w: int, c: u16| #[trigger]
        run(l, vs, y, u, w, c) && !bit(next, u as u64) implies exists|i: int|
        0 <= i < after.len() && #[trigger] after[i] == Run {
            value: c,
            x_start: u as u8,
            x_end: w as u8,
        } by {
        if u == a {
            assert(at(l, u, y) == c);
            row_start_unique(l, vs, y, u, w, b as int, c, v);
            assert(after[runs.len() as int] == Run { value: c, x_start: u as u8, x_end: w as u8 });
        } else {
            assert(!bit(edges, u as u64));
            let i = choose|i: int|
                0 <= i < runs.len() && #[trigger] runs[i] == Run {
                    value: c,
                    x_start: u as u8,
                    x_end: w as u8,
                };
            assert(after[i] == runs[i]);
        }
    }
    assert forall|x: u64| x < 64 && #[trigger] bit(next, x) implies edge(l, vs, y, x as int)
        && after.len() <= x && (forall|i: int|
        0 <= i < after.len() ==> #[trigger] after[i].x_end <= x) && (forall|p: u64|
        x < p < 64 ==> (#[trigger] bit(next, p) <==> edge(l, vs, y, p as int))) by {
        assert(b <= x);
        assert forall|i: int| 0 <= i < after.len() implies #[trigger] after[i].x_end <= x by {
            if i < runs.len() {
                assert(after[i] == runs[i]);
            }
        }
    }
}

#[inline]
pub(super) fn build_runs_for_row(
    rows: &Rows,
    y: usize,
    mask: u128,
    runs: &mut FixedVec<Run, 64>,
    Ghost(vm): Ghost<Seq<u128>>,
)
    requires
        rows.valid(),
        y < 64,
        old(runs).valid(),
        masks_match(rows.labels(), vm),
        mask == vm[y as int],
    ensures
        final(runs).valid(),
        row_runs(rows.labels(), selection(rows.labels(), vm), y as int, final(runs)@),
{
    runs.clear();
    let pixels = &rows.grid.rows()[y];
    let mut edges = rows.breaks[y] | (mask as u64);
    let ghost l = rows.labels();
    let ghost vs = selection(l, vm);
    proof {
        begin(l, vm, y as int, mask, rows.breaks@[y as int], edges);
    }
    while edges != 0
        invariant
            y < 64,
            runs.valid(),
            progress(l, vs, y as int, edges, runs@),
            forall|p: int| 0 <= p < 64 ==> #[trigger] pixels@[p] == l[64 * y + p],
        decreases edges,
    {
        let a = edges.trailing_zeros() as u64;
        let next = edges & (edges - 1);
        let b = next.trailing_zeros() as u64;
        let ghost prior = runs@;
        proof {
            cleared_lowest(edges, a, next);
        }
        let value = pixels[a as usize];
        if value != 0 {
            runs.push(Run { value, x_start: a as u8, x_end: b as u8 });
        }
        proof {
            step(l, vs, y as int, edges, prior, a, next, b, value, runs@);
        }
        edges = next;
    }
    proof {
        assert forall|p: u64| p < 64 implies !#[trigger] bit(edges, p) by {
            assert(!bit(edges, p)) by (bit_vector)
                requires
                    edges == 0,
            ;
        }
    }
}

} // verus!
verus! {

#[cfg(reject_scan_lost_split)]
proof fn reject_lost_split(l: Seq<u16>, vs: Set<int>, y: int, start: int, end: int, v: u16, x: int)
    requires
        run(l, vs, y, start, end, v),
        start < x < end,
{
    assert(active(vs, x, y));
}

#[cfg(reject_scan_endpoint_split)]
proof fn reject_endpoint_split(l: Seq<u16>, vs: Set<int>, y: int, start: int, end: int, v: u16)
    requires
        run(l, vs, y, start, end, v),
        end == 64,
{
    assert(run(l, vs, y, end, 65, v));
}

} // verus!
