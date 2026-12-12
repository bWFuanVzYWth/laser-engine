//! canonical 扫描序列的出生、续接及关闭计数。
use super::counting::{self, bit, sum};
use super::split_geometry::continuation_end;
use super::upper_bound::{continuation_line, continuations};
use super::{corners, scan_model, split_count, split_geometry};
use vstd::prelude::*;

verus! {

pub(crate) open spec fn continuation_start(
    labels: Seq<u16>,
    verticals: Set<int>,
    y: int,
    a: int,
) -> bool {
    0 < y <= 64 && 0 <= a < 64 && corners::at(labels, a, y - 1) != 0 && scan_model::start_at(
        labels,
        verticals,
        y - 1,
        a,
    ) == a && scan_model::continues(
        labels,
        verticals,
        y,
        a,
        scan_model::end_at(labels, verticals, y - 1, a),
        corners::at(labels, a, y - 1),
    )
}

proof fn start_properties(labels: Seq<u16>, verticals: Set<int>, y: int, a: int)
    requires
        continuation_start(labels, verticals, y, a),
    ensures
        scan_model::continues(
            labels,
            verticals,
            y,
            a,
            scan_model::end_at(labels, verticals, y - 1, a),
            corners::at(labels, a, y - 1),
        ),
        0 <= a < scan_model::end_at(labels, verticals, y - 1, a) <= 64,
{
    scan_model::pixel_run(labels, verticals, y - 1, a);
}

proof fn from_end(labels: Seq<u16>, verticals: Set<int>, y: int, a: int, e: int, value: u16)
    requires
        scan_model::continues(labels, verticals, y, a, e, value),
    ensures
        continuation_start(labels, verticals, y, a),
        scan_model::end_at(labels, verticals, y - 1, a) == e,
{
    scan_model::run_at(labels, verticals, y - 1, a, e, value, a);
}

pub(crate) proof fn continuation_bijection(labels: Seq<u16>, verticals: Set<int>, y: int)
    ensures
        sum(64, |a: int| bit(continuation_start(labels, verticals, y, a))) == continuation_line(
            labels,
            verticals,
            y,
        ),
{
    broadcast use vstd::set_lib::group_set_properties;
    broadcast use Set::lemma_map_contains;

    let p = |a: int| continuation_start(labels, verticals, y, a);
    let q = |e: int| continuation_end(labels, verticals, y, e);
    let input = Set::<int>::range(0, 64).filter(p);
    let target = Set::<int>::range(0, 65).filter(q);
    let f = |a: int| scan_model::end_at(labels, verticals, y - 1, a);
    let image = input.map(f);
    assert(input.injective_on(f)) by {
        assert forall|a: int, b: int|
            input.contains(a) && input.contains(b) && #[trigger] f(a) == #[trigger] f(b) implies a
            == b by {
            start_properties(labels, verticals, y, a);
            start_properties(labels, verticals, y, b);
            split_geometry::row_end_unique(
                labels,
                verticals,
                y - 1,
                a,
                b,
                f(a),
                corners::at(labels, a, y - 1),
                corners::at(labels, b, y - 1),
            );
        }
    }
    vstd::set_lib::lemma_map_size(input, image, f);
    assert(image =~= target) by {
        assert forall|e: int| #[trigger] image.contains(e) implies target.contains(e) by {
            let a = choose|a: int| input.contains(a) && f(a) == e;
            start_properties(labels, verticals, y, a);
            assert(exists|a: int, value: u16| #[trigger]
                split_geometry::run(labels, verticals, y - 1, a, e, value)
                    && #[trigger] split_geometry::run(labels, verticals, y, a, e, value));
        }
        assert forall|e: int| #[trigger] target.contains(e) implies image.contains(e) by {
            let (a, value) = choose|a: int, value: u16| #[trigger]
                split_geometry::run(labels, verticals, y - 1, a, e, value)
                    && #[trigger] split_geometry::run(labels, verticals, y, a, e, value);
            from_end(labels, verticals, y, a, e, value);
            assert(input.contains(a));
            assert(image.contains(f(a)));
        }
    }
    counting::range_count(64, p);
    counting::range_count(65, q);
    counting::sum_equal(
        64,
        |a: int| bit(p(a)),
        |a: int| bit(continuation_start(labels, verticals, y, a)),
    );
    counting::sum_equal(
        65,
        |e: int| bit(q(e)),
        |e: int| bit(continuation_end(labels, verticals, y, e)),
    );
}

pub(crate) proof fn start_equivalent(labels: Seq<u16>, verticals: Set<int>, y: int, a: int)
    requires
        0 <= y < 64,
        0 <= a < 64,
    ensures
        split_count::start(labels, verticals, y, a) <==> corners::at(labels, a, y) != 0
            && scan_model::start_at(labels, verticals, y, a) == a,
{
    if corners::at(labels, a, y) != 0 {
        scan_model::row_prefix(labels, verticals, y, a);
    }
}

pub(crate) proof fn ending_balance(labels: Seq<u16>, verticals: Set<int>, y: int, a: int)
    requires
        0 <= y < 64,
        0 <= a < 64,
    ensures
        bit(scan_model::ending(labels, verticals, y * 64 + a)) == bit(
            split_count::start(labels, verticals, y, a),
        ) - bit(continuation_start(labels, verticals, y + 1, a)),
{
    start_equivalent(labels, verticals, y, a);
    assert((y * 64 + a) / 64 == y && (y * 64 + a) % 64 == a) by (nonlinear_arith)
        requires
            0 <= a < 64,
    ;
}

pub(crate) proof fn ending_row_count(labels: Seq<u16>, verticals: Set<int>, y: int)
    requires
        0 <= y < 64,
    ensures
        sum(64, |a: int| bit(scan_model::ending(labels, verticals, y * 64 + a)))
            == split_count::row_runs(labels, verticals, y) - continuation_line(
            labels,
            verticals,
            y + 1,
        ),
{
    let w = |a: int| bit(scan_model::ending(labels, verticals, y * 64 + a));
    let a = |a: int| bit(split_count::start(labels, verticals, y, a));
    let b = |a: int| bit(continuation_start(labels, verticals, y + 1, a));
    assert forall|x: int| 0 <= x < 64 implies #[trigger] w(x) == #[trigger] a(x) - #[trigger] b(
        x,
    ) by {
        ending_balance(labels, verticals, y, x);
    }
    counting::sum_difference(64, w, a, b);
    continuation_bijection(labels, verticals, y + 1);
}

/// 每个开始的 run 恰关闭一次；同 key 续接只减少一次出生，不按高度重复发出。
pub(crate) proof fn canonical_count(labels: Seq<u16>, verticals: Set<int>)
    ensures
        scan_model::canonical(labels, verticals).len() as int == split_count::total_runs(
            labels,
            verticals,
        ) - continuations(labels, verticals),
{
    scan_model::anchor_prefix(labels, verticals, 4096);
    let f = |a: int, y: int| bit(scan_model::ending(labels, verticals, y * 64 + a));
    counting::grid_sum(64, 64, f);
    let source = |p: int| bit(scan_model::ending(labels, verticals, p));
    counting::sum_equal(4096, source, |p: int| f(p % 64, p / 64));
    let w = |y: int| sum(64, |a: int| f(a, y));
    let a = |y: int| split_count::row_runs(labels, verticals, y);
    let b = |y: int| continuation_line(labels, verticals, y + 1);
    assert forall|y: int| 0 <= y < 64 implies #[trigger] w(y) == #[trigger] a(y) - #[trigger] b(
        y,
    ) by {
        ending_row_count(labels, verticals, y);
        counting::sum_equal(
            64,
            |a: int| f(a, y),
            |a: int| bit(scan_model::ending(labels, verticals, y * 64 + a)),
        );
    }
    counting::sum_difference(64, w, a, b);
    let c = |y: int| continuation_line(labels, verticals, y);
    counting::sum_concat(1, 64, c);
    assert(!continuation_end(labels, verticals, 0, 0));
    counting::sum_equal(65, |e: int| bit(continuation_end(labels, verticals, 0, e)), |_: int| 0);
    counting::sum_constant(65, 0);
    assert(c(0) == 0);
    assert(sum(0, c) == 0);
    assert(sum(1, c) == 0);
    counting::sum_equal(64, b, |y: int| c(1 + y));
}

/// 扫描只取竖弦。横弦由极大性确定，只在独立集计数中出现。
pub(crate) proof fn minimum_partition(labels: Seq<u16>, selected: Set<int>)
    requires
        labels.len() == 4096,
        super::good::maximum_independent(labels, selected),
    ensures
        super::optimal(
            labels,
            scan_model::canonical(labels, super::optimality::vertical_part(selected)),
        ),
{
    let vs = super::optimality::vertical_part(selected);
    scan_model::canonical_partition(labels, vs);
    canonical_count(labels, vs);
    super::upper_bound::optimal_from_scan(labels, scan_model::canonical(labels, vs), selected);
}

} // verus!
