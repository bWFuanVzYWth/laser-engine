//! 需求根内的部分覆盖。holes 是 cut 中尚未 Activate 的位置，dirty 是仍显示旧版本的叶。
use super::cut::{cut, debt, flip_debt, parent, progress, toggle};
use vstd::prelude::*;

verus! {

struct Cover {
    branches: Set<int>,
    holes: Set<int>,
    dirty: Set<int>,
}

enum Patch {
    Activate(int),
    Replace(int),
    Exchange(int),
}

spec fn leaf(b: Set<int>, p: int) -> bool {
    p >= 0 && !b.contains(p) && (p == 0 || b.contains(parent(p)))
}

spec fn valid(s: Cover) -> bool {
    cut(s.branches) && s.holes.disjoint(s.dirty) && (forall|x: int| #[trigger]
        s.holes.contains(x) ==> leaf(s.branches, x)) && (forall|x: int| #[trigger]
        s.dirty.contains(x) ==> leaf(s.branches, x))
}

spec fn persistent(s: Cover, g: Set<int>) -> Set<int> {
    s.dirty.filter(|x: int| leaf(g, x))
}

spec fn remaining(s: Cover, g: Set<int>) -> nat {
    debt(s.branches, g).len() + s.holes.len() + persistent(s, g).len()
}

spec fn done(s: Cover, g: Set<int>) -> bool {
    s.branches == g && s.holes == Set::<int>::empty() && s.dirty == Set::<int>::empty()
}

// 家族交换需要整个旧覆盖在场。只沿目标方向交换，允许对即将下线的旧版本做多余 Replace。
spec fn enabled(s: Cover, g: Set<int>, e: Patch) -> bool {
    match e {
        Patch::Activate(x) => s.holes.contains(x),
        Patch::Replace(x) => s.dirty.contains(x),
        Patch::Exchange(x) => debt(s.branches, g).contains(x) && cut(toggle(s.branches, x)) && (
        forall|p: int| #[trigger] s.holes.contains(p) ==> leaf(toggle(s.branches, x), p)),
    }
}

spec fn apply(s: Cover, e: Patch) -> Cover {
    match e {
        Patch::Activate(x) => Cover { holes: s.holes.remove(x), ..s },
        Patch::Replace(x) => Cover { dirty: s.dirty.remove(x), ..s },
        Patch::Exchange(x) => {
            let b = toggle(s.branches, x);
            Cover { branches: b, dirty: s.dirty.filter(|p: int| leaf(b, p)), ..s }
        },
    }
}

proof fn account(s: Cover, g: Set<int>, e: Patch)
    requires
        valid(s),
        cut(g),
        enabled(s, g, e),
    ensures
        valid(apply(s, e)),
        remaining(s, g) == remaining(apply(s, e), g) + (if let Patch::Replace(x) = e {
            if leaf(g, x) {
                1int
            } else {
                0int
            }
        } else {
            1int
        }),
{
    let n = apply(s, e);
    match e {
        Patch::Exchange(x) => {
            flip_debt(s.branches, g, x);
            assert forall|p: int| #[trigger] persistent(s, g).contains(p) implies persistent(
                n,
                g,
            ).contains(p) by {
                assert(leaf(s.branches, p) && leaf(g, p));
                assert(leaf(n.branches, p));
            }
            assert(persistent(n, g) =~= persistent(s, g));
        },
        Patch::Replace(x) => {
            assert(persistent(n, g) =~= persistent(s, g).remove(x));
        },
        Patch::Activate(_) => {},
    }
}

spec fn run(s: Cover, g: Set<int>, path: Seq<Patch>) -> Option<Cover>
    decreases path.len(),
{
    if path.len() == 0 {
        Some(s)
    } else if enabled(s, g, path.first()) {
        run(apply(s, path.first()), g, path.drop_first())
    } else {
        None
    }
}

proof fn lower_bound(s: Cover, g: Set<int>, path: Seq<Patch>)
    requires
        valid(s),
        cut(g),
    ensures
        match run(s, g, path) {
            Some(end) => valid(end) && remaining(s, g) <= path.len() + remaining(end, g) && (done(
                end,
                g,
            ) ==> remaining(s, g) <= path.len()),
            None => true,
        },
    decreases path.len(),
{
    if path.len() > 0 && enabled(s, g, path.first()) {
        account(s, g, path.first());
        lower_bound(apply(s, path.first()), g, path.drop_first());
    }
    if let Some(end) = run(s, g, path) {
        if done(end, g) {
            assert(persistent(end, g) =~= Set::empty());
            assert(debt(end.branches, g) =~= Set::empty());
        }
    }
}

proof fn attain(s: Cover, g: Set<int>) -> (path: Seq<Patch>)
    requires
        valid(s),
        cut(g),
    ensures
        path.len() == remaining(s, g),
        exists|end: Cover| #![auto] run(s, g, path) == Some(end) && done(end, g),
    decreases remaining(s, g),
{
    if done(s, g) {
        assert(debt(s.branches, g) =~= Set::empty());
        assert(persistent(s, g) =~= Set::empty());
        let path = Seq::<Patch>::empty();
        assert(run(s, g, path) == Some(s));
        path
    } else {
        let e = if s.holes.len() > 0 {
            Patch::Activate(s.holes.choose())
        } else if persistent(s, g).len() > 0 {
            let x = persistent(s, g).choose();
            assert(persistent(s, g).contains(x));
            assert(s.dirty.contains(x) && leaf(g, x));
            Patch::Replace(x)
        } else {
            s.holes.lemma_len0_is_empty();
            persistent(s, g).lemma_len0_is_empty();
            if s.branches == g {
                assert(s.dirty =~= persistent(s, g));
            }
            let x = progress(s.branches, g);
            assert(enabled(s, g, Patch::Exchange(x)));
            Patch::Exchange(x)
        };
        account(s, g, e);
        let n = apply(s, e);
        let tail = attain(n, g);
        let end = choose|end: Cover| #![auto] run(n, g, tail) == Some(end) && done(end, g);
        let path = seq![e] + tail;
        assert(path.drop_first() =~= tail);
        assert(run(s, g, path) == Some(end));
        path
    }
}

} // verus!
