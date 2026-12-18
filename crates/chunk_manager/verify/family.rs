//! 一个固定家族交换从资源请求到发布。细化需要八个直接子资源，合并只需要父资源。
//! 集合描述本次将上线的资源。旧的可见资源在 Publish 前仍属原覆盖。
use vstd::prelude::*;

verus! {

enum Phase {
    Open,
    Prepared,
    Published,
}

struct Family {
    required: Set<int>,
    tickets: Set<int>,
    ready: Set<int>,
    phase: Phase,
}

enum Event {
    Build(int),
    Complete(int),
    Fail(int),
    Prepare,
    Publish,
    Reject,
    Wait,
}

spec fn valid(f: Family) -> bool {
    f.tickets.subset_of(f.required) && f.ready.subset_of(f.required) && f.ready.disjoint(f.tickets)
        && (!(f.phase is Open) ==> f.ready == f.required)
}

spec fn missing(f: Family) -> Set<int> {
    f.required.difference(f.ready.union(f.tickets))
}

// 分别核算主目标的构建数和发布预算，同一个 Split 的八子只在请求时计入构建数。
enum Metric {
    Builds,
    Preparations,
}

spec fn debt(f: Family, metric: Metric) -> nat {
    match metric {
        Metric::Builds => missing(f).len(),
        Metric::Preparations => if f.phase is Open {
            1
        } else {
            0
        },
    }
}

spec fn permit(f: Family, e: Event, build_slot: bool, switch_slot: bool, presented: bool) -> bool {
    match e {
        Event::Build(p) => f.phase is Open && build_slot && missing(f).contains(p),
        Event::Complete(p) | Event::Fail(p) => f.tickets.contains(p),
        Event::Prepare => f.phase is Open && f.ready == f.required && switch_slot && presented,
        Event::Publish | Event::Reject => f.phase is Prepared,
        Event::Wait => true,
    }
}

spec fn advance(f: Family, e: Event) -> Family {
    match e {
        Event::Build(p) => Family { tickets: f.tickets.insert(p), ..f },
        Event::Complete(p) => Family {
            tickets: f.tickets.remove(p),
            ready: f.ready.insert(p),
            ..f
        },
        Event::Fail(p) => Family { tickets: f.tickets.remove(p), ..f },
        Event::Prepare => Family { phase: Phase::Prepared, ..f },
        Event::Publish => Family { phase: Phase::Published, ..f },
        Event::Reject => Family { phase: Phase::Open, ..f },
        Event::Wait => f,
    }
}

spec fn cost(e: Event, metric: Metric) -> nat {
    match metric {
        Metric::Builds => if e is Build {
            1
        } else {
            0
        },
        Metric::Preparations => if e is Prepare {
            1
        } else {
            0
        },
    }
}

spec fn retry(e: Event, metric: Metric) -> nat {
    match metric {
        Metric::Builds => if e is Fail {
            1
        } else {
            0
        },
        Metric::Preparations => if e is Reject {
            1
        } else {
            0
        },
    }
}

proof fn transition(f: Family, e: Event, b: bool, s: bool, p: bool, metric: Metric)
    requires
        valid(f),
        permit(f, e, b, s, p),
    ensures
        valid(advance(f, e)),
        debt(f, metric) + retry(e, metric) == debt(advance(f, e), metric) + cost(e, metric),
{
    let next = advance(f, e);
    match e {
        Event::Build(k) => {
            assert(missing(next) =~= missing(f).remove(k));
        },
        Event::Complete(k) => {
            assert(missing(next) =~= missing(f));
        },
        Event::Fail(k) => {
            assert(missing(next) =~= missing(f).insert(k));
        },
        _ => {},
    }
}

struct Tick {
    event: Event,
    build: bool,
    switch: bool,
    presented: bool,
}

spec fn run(f: Family, path: Seq<Tick>, metric: Metric) -> Option<(Family, nat, nat)>
    decreases path.len(),
{
    if path.len() == 0 {
        Some((f, 0nat, 0nat))
    } else {
        let t = path.first();
        if !permit(f, t.event, t.build, t.switch, t.presented) {
            None
        } else {
            match run(advance(f, t.event), path.drop_first(), metric) {
                Some((end, n, r)) => Some(
                    (end, n + cost(t.event, metric), r + retry(t.event, metric)),
                ),
                None => None,
            }
        }
    }
}

proof fn exact_cost(f: Family, path: Seq<Tick>, metric: Metric)
    requires
        valid(f),
    ensures
        match run(f, path, metric) {
            Some((end, n, r)) => valid(end) && debt(end, metric) + n == debt(f, metric) + r && (
            end.phase is Published ==> n == debt(f, metric) + r),
            None => true,
        },
    decreases path.len(),
{
    if path.len() > 0 {
        let t = path.first();
        if permit(f, t.event, t.build, t.switch, t.presented) {
            transition(f, t.event, t.build, t.switch, t.presented, metric);
            exact_cost(advance(f, t.event), path.drop_first(), metric);
        }
    }
    if let Some((end, _, _)) = run(f, path, metric) {
        if end.phase is Published {
            assert(missing(end) =~= Set::empty());
        }
    }
}

// 可用额度、呈现和宿主完成具备时，从任意合法在途组合构造达到下界的轨迹。
proof fn attain(f: Family, metric: Metric) -> (path: Seq<Tick>)
    requires
        valid(f),
    ensures
        exists|end: Family|
            #![auto]
            run(f, path, metric) == Some((end, debt(f, metric), 0nat)) && end.phase is Published,
    decreases
            missing(f).len(),
            f.tickets.len(),
            if f.phase is Open {
                1int
            } else {
                0int
            },
            if f.phase is Prepared {
                1int
            } else {
                0int
            },
{
    if f.phase is Published {
        let empty = Seq::<Tick>::empty();
        assert(missing(f) =~= Set::empty());
        assert(run(f, empty, metric) == Some((f, debt(f, metric), 0nat)));
        empty
    } else {
        let e = if f.phase is Prepared {
            Event::Publish
        } else if missing(f).len() > 0 {
            Event::Build(missing(f).choose())
        } else if f.tickets.len() > 0 {
            Event::Complete(f.tickets.choose())
        } else {
            missing(f).lemma_len0_is_empty();
            f.tickets.lemma_len0_is_empty();
            assert forall|x: int| #[trigger] f.required.contains(x) == f.ready.contains(x) by {
                assert(!missing(f).contains(x));
                assert(!f.tickets.contains(x));
                assert(f.ready.union(f.tickets).contains(x) == (f.ready.contains(x)
                    || f.tickets.contains(x)));
            }
            assert(f.ready =~= f.required);
            Event::Prepare
        };
        transition(f, e, true, true, true, metric);
        transition(f, e, true, true, true, Metric::Builds);
        let next = advance(f, e);
        let tail = attain(next, metric);
        let end = choose|end: Family|
            #![auto]
            run(next, tail, metric) == Some((end, debt(next, metric), 0nat))
                && end.phase is Published;
        let ticks = seq![Tick { event: e, build: true, switch: true, presented: true }] + tail;
        assert(ticks.drop_first() =~= tail);
        assert(run(f, ticks, metric) == Some((end, debt(f, metric), 0nat)));
        ticks
    }
}

// 当前活跃票据使抽象家族中对应的一个成员处于待构建状态。
// 完成、取消在此成员上的投影必须等于 advance，其余成员由独占借用隔离。
use crate::resource::{ResourcePhase, Ticket, Slot};

fn resolve<R>(
    phase: &mut ResourcePhase<R>,
    ticket: Ticket,
    value: R,
    success: bool,
    Ghost(f): Ghost<Family>,
)
    requires
        valid(f),
        f.tickets.contains(ticket.handle.index as int),
        old(phase).active() == Some(ticket.key()),
    ensures
        ({
            let k = ticket.handle.index as int;
            let next = advance(
                f,
                if success {
                    Event::Complete(k)
                } else {
                    Event::Fail(k)
                },
            );
            &&& !next.tickets.contains(k)
            &&& next.ready.contains(k) == (*final(phase) is Ready || *final(phase) is Replacement)
            &&& final(phase).active().is_none()
            &&& final(phase).shown() == old(phase).shown()
            &&& forall|j: int|
                j != k ==> (next.ready.contains(j) == #[trigger] f.ready.contains(j)
                    && next.tickets.contains(j) == #[trigger] f.tickets.contains(j))
        }),
{
    if success {
        let result = phase.complete(ticket, value);
        assert(result.is_ok());
    } else {
        let accepted = phase.stop(ticket, false);
        assert(accepted);
    }
}

fn late<R>(phase: &mut ResourcePhase<R>, ticket: Ticket, value: R)
    requires
        old(phase).active() != Some(ticket.key()),
    ensures
        *final(phase) == *old(phase),
{
    let out = phase.complete(ticket, value);
    assert(out == Result::<(), R>::Err(value));
    let accepted = phase.stop(ticket, false);
    assert(!accepted);
}

fn reused_slot<N>(slot: &mut Slot<N>, ticket: Ticket)
    requires
        old(slot).generation > ticket.handle.generation.get(),
    ensures
        *final(slot) == *old(slot),
{
    let found = slot.lookup_mut(ticket.handle);
    assert(found.is_none());
}

fn publish_order(base: u64, count: u64, i: u64, j: u64)
    requires
        base + count <= u64::MAX,
        i < j < count,
{
    let a = crate::resource::version(base, i);
    let b = crate::resource::version(base, j);
    assert(base < a < b <= base + count);
}

#[cfg(reject_ticket)]
fn duplicate<R>(phase: &mut ResourcePhase<R>, ticket: Ticket, value: R)
    requires
        old(phase).active() == Some(ticket.key()),
{
    let accepted = phase.stop(ticket, false);
    let second = phase.complete(ticket, value);
    assert(second.is_ok());
}

} // verus!
