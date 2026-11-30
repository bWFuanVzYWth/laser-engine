//! 固定域外快照的发布协议。位置是世界叶身份，pending 为已准备且仍可提交的 Remove。
use vstd::prelude::*;

verus! {

struct Exit {
    visible: Set<int>,
    pending: Set<int>,
}

enum Event {
    Prepare(int),
    Publish(int),
    Reject(int),
    // 等待、取消旧 ticket、清理不可见资源均不改变待发布的覆盖。
    Unchanged,
}

spec fn remaining(s: Exit) -> nat {
    s.visible.difference(s.pending).len()
}

spec fn valid(s: Exit) -> bool {
    s.pending.subset_of(s.visible)
}

spec fn allowed(s: Exit, e: Event, can_prepare: bool) -> bool {
    match e {
        Event::Prepare(p) => can_prepare && s.visible.contains(p) && !s.pending.contains(p),
        Event::Publish(p) | Event::Reject(p) => s.pending.contains(p),
        Event::Unchanged => true,
    }
}

spec fn apply(s: Exit, e: Event) -> Exit {
    match e {
        Event::Prepare(p) => Exit { pending: s.pending.insert(p), ..s },
        Event::Publish(p) => Exit { visible: s.visible.remove(p), pending: s.pending.remove(p) },
        Event::Reject(p) => Exit { pending: s.pending.remove(p), ..s },
        Event::Unchanged => s,
    }
}

spec fn issues(e: Event) -> int {
    if e is Prepare {
        1
    } else {
        0
    }
}

spec fn rejects(e: Event) -> int {
    if e is Reject {
        1
    } else {
        0
    }
}

proof fn account(s: Exit, e: Event, can_prepare: bool)
    requires
        valid(s),
        allowed(s, e, can_prepare),
    ensures
        valid(apply(s, e)),
        remaining(s) + rejects(e) == remaining(apply(s, e)) + issues(e),
{
    let owed = s.visible.difference(s.pending);
    let next = apply(s, e);
    let after = next.visible.difference(next.pending);
    match e {
        Event::Prepare(p) => {
            assert(after =~= owed.remove(p));
        },
        Event::Publish(p) => {
            assert(after =~= owed);
        },
        Event::Reject(p) => {
            assert(after =~= owed.insert(p));
        },
        Event::Unchanged => {},
    }
}

// 对任意有限交错同时计算剩余工作和真实发行数。容量可逐步改变，提交使用先前预留的空间。
spec fn run(s: Exit, events: Seq<(Event, bool)>) -> Option<(Exit, int, int)>
    decreases events.len(),
{
    if events.len() == 0 {
        Some((s, 0, 0))
    } else {
        let (e, available) = events.first();
        if !allowed(s, e, available) {
            None
        } else {
            match run(apply(s, e), events.drop_first()) {
                Some((end, n, r)) => Some((end, n + issues(e), r + rejects(e))),
                None => None,
            }
        }
    }
}

proof fn trace_cost(s: Exit, events: Seq<(Event, bool)>)
    requires
        valid(s),
    ensures
        match run(s, events) {
            Some((end, n, r)) => valid(end) && remaining(end) + n == remaining(s) + r && (
            end.visible == Set::<int>::empty() ==> n == remaining(s) + r),
            None => true,
        },
    decreases events.len(),
{
    if events.len() > 0 {
        let (e, b) = events.first();
        if allowed(s, e, b) {
            account(s, e, b);
            trace_cost(apply(s, e), events.drop_first());
        }
    }
    if let Some((end, _, _)) = run(s, events) {
        if end.visible == Set::<int>::empty() {
            assert(end.visible.difference(end.pending) =~= Set::empty());
        }
    }
}

// 只要额度最终开放且宿主接收有效提交，就存在一次都不重发的清空次序。
proof fn finish(s: Exit) -> (events: Seq<(Event, bool)>)
    requires
        valid(s),
    ensures
        exists|end: Exit|
            #![auto]
            run(s, events) == Some((end, remaining(s) as int, 0int)) && end.visible == Set::<
                int,
            >::empty(),
    decreases s.visible.len(), remaining(s),
{
    if s.visible.len() == 0 {
        s.visible.lemma_len0_is_empty();
        assert(s.visible.difference(s.pending) =~= Set::empty());
        let empty = Seq::<(Event, bool)>::empty();
        assert(run(s, empty) == Some((s, 0int, 0int)));
        empty
    } else {
        let e = if s.pending.len() > 0 {
            Event::Publish(s.pending.choose())
        } else {
            s.pending.lemma_len0_is_empty();
            Event::Prepare(s.visible.choose())
        };
        account(s, e, true);
        let next = apply(s, e);
        let tail = finish(next);
        let end = choose|end: Exit|
            #![auto]
            run(next, tail) == Some((end, remaining(next) as int, 0int)) && end.visible == Set::<
                int,
            >::empty();
        let path = seq![(e, true)] + tail;
        assert(path.drop_first() =~= tail);
        assert(run(s, path) == Some((end, remaining(s) as int, 0int)));
        path
    }
}

#[cfg(reject_exit)]
proof fn reject_free_prepare() {
    let s = Exit { visible: set![0int], pending: Set::empty() };
    let e = Event::Prepare(0);
    account(s, e, true);
    assert(remaining(apply(s, e)) == remaining(s));
}

} // verus!
