//! 完整覆盖的八叉 cut，用堆编号 0、8p+1 … 8p+8 表示一个根内的世界位置。
use vstd::prelude::*;

verus! {

pub(super) open spec fn parent(p: int) -> int {
    (p - 1) / 8
}

pub(super) open spec fn cut(branches: Set<int>) -> bool {
    forall|p: int| #[trigger]
        branches.contains(p) ==> p >= 0 && (p == 0 || branches.contains(parent(p)))
}

pub(super) open spec fn toggle(s: Set<int>, p: int) -> Set<int> {
    if s.contains(p) {
        s.remove(p)
    } else {
        s.insert(p)
    }
}

// 两端均为 cut 才是合法的相邻层交换。先拆父、后拆子；先合子、后合父。
spec fn step(s: Set<int>, t: Set<int>) -> bool {
    cut(s) && cut(t) && exists|p: int| t == #[trigger] toggle(s, p)
}

pub(super) open spec fn debt(s: Set<int>, goal: Set<int>) -> Set<int> {
    s.difference(goal).union(goal.difference(s))
}

// 一条世界位置的祖先链。端点取得足够深时，首个非分支节点就是可见叶。
spec fn ray(path: Seq<int>) -> bool {
    path.len() > 0 && path[0] == 0 && forall|i: int|
        1 <= i < path.len() ==> path[i] > path[i - 1] && parent(#[trigger] path[i]) == path[i - 1]
}

spec fn visible_at(s: Set<int>, path: Seq<int>, i: int) -> bool {
    0 <= i < path.len() && !s.contains(path[i]) && forall|j: int|
        0 <= j < i ==> s.contains(#[trigger] path[j])
}

proof fn unique_cover(s: Set<int>, path: Seq<int>) -> (i: int)
    requires
        ray(path),
        !s.contains(path.last()),
    ensures
        visible_at(s, path, i),
        forall|j: int| visible_at(s, path, j) ==> j == i,
    decreases path.len(),
{
    if !s.contains(path[0]) {
        0
    } else {
        assert(path.len() > 1);
        let k = path.len() - 1;
        if forall|j: int| 0 <= j < k ==> s.contains(#[trigger] path[j]) {
            k
        } else {
            let j = choose|j: int| 0 <= j < k && !s.contains(#[trigger] path[j]);
            let prefix = path.take(j + 1);
            assert(prefix.last() == path[j]);
            let i = unique_cover(s, prefix);
            assert(prefix[i] == path[i]);
            assert forall|a: int| 0 <= a < i implies s.contains(#[trigger] path[a]) by {
                assert(prefix[a] == path[a]);
            }
            assert(visible_at(s, path, i));
            i
        }
    }
}

// 若同一条射线在一次发布中细化两层，必有两个不同的分支位发生变化。
proof fn adjacent(s: Set<int>, t: Set<int>, path: Seq<int>, i: int, j: int)
    requires
        step(s, t),
        ray(path),
        visible_at(s, path, i),
        visible_at(t, path, j),
    ensures
        -1 <= i - j <= 1,
{
    let p = choose|p: int| t == #[trigger] toggle(s, p);
    if i + 1 < j {
        assert(t.contains(path[i]) && t.contains(path[i + 1]));
        assert(parent(path[i + 1]) == path[i]);
        assert(!s.contains(path[i + 1]));
        assert(p == path[i] && p == path[i + 1]);
    }
    if j + 1 < i {
        assert(s.contains(path[j]) && s.contains(path[j + 1]));
        assert(parent(path[j + 1]) == path[j]);
        assert(!t.contains(path[j + 1]));
        assert(p == path[j] && p == path[j + 1]);
    }
}

pub(super) proof fn flip_debt(s: Set<int>, goal: Set<int>, p: int)
    ensures
        debt(toggle(s, p), goal) == toggle(debt(s, goal), p),
{
    assert(debt(toggle(s, p), goal) =~= toggle(debt(s, goal), p));
}

// 任意合法轨迹，包括反向或重复的操作，每次最多消除一个必需分支变化。
spec fn legal(trace: Seq<Set<int>>) -> bool {
    trace.len() > 0 && cut(trace.first()) && forall|i: int|
        0 <= i < trace.len() - 1 ==> step(#[trigger] trace[i], trace[i + 1])
}

// 冷缓存下，进入一个分支要构建八个子块，退出一个分支要构建父块。
spec fn cold_debt(s: Set<int>, goal: Set<int>) -> nat {
    8 * goal.difference(s).len() + s.difference(goal).len()
}

spec fn cold_cost(trace: Seq<Set<int>>) -> nat
    decreases trace.len(),
{
    if trace.len() <= 1 {
        0
    } else {
        (if trace[0].len() < trace[1].len() {
            8nat
        } else {
            1nat
        }) + cold_cost(trace.drop_first())
    }
}

proof fn exchange_cost(s: Set<int>, goal: Set<int>, p: int)
    ensures
        ({
            let t = toggle(s, p);
            let builds = if s.len() < t.len() {
                8nat
            } else {
                1nat
            };
            &&& cold_debt(s, goal) <= cold_debt(t, goal) + builds
            &&& debt(s, goal).contains(p) ==> cold_debt(s, goal) == cold_debt(t, goal) + builds
        }),
{
    let t = toggle(s, p);
    if goal.contains(p) {
        assert(goal.difference(t) =~= toggle(goal.difference(s), p));
        assert(t.difference(goal) =~= s.difference(goal));
    } else {
        assert(t.difference(goal) =~= toggle(s.difference(goal), p));
        assert(goal.difference(t) =~= goal.difference(s));
    }
}

proof fn lower_bound(trace: Seq<Set<int>>, goal: Set<int>)
    requires
        legal(trace),
        trace.last() == goal,
    ensures
        trace.len() - 1 >= debt(trace.first(), goal).len(),
        cold_cost(trace) >= cold_debt(trace.first(), goal),
    decreases trace.len(),
{
    if trace.len() == 1 {
        assert(trace.first() == goal);
        assert(goal.difference(goal) =~= Set::empty());
        assert(debt(trace.first(), goal) =~= Set::empty());
    } else {
        let tail = trace.drop_first();
        assert forall|i: int| 0 <= i < tail.len() - 1 implies step(
            #[trigger] tail[i],
            tail[i + 1],
        ) by {
            assert(step(trace[i + 1], trace[i + 2]));
        }
        assert(step(trace[0], trace[1]));
        assert(tail.first() == trace[1]);
        assert(tail.last() == trace.last());
        let p = choose|p: int| trace[1] == #[trigger] toggle(trace[0], p);
        flip_debt(trace[0], goal, p);
        exchange_cost(trace[0], goal, p);
        lower_bound(tail, goal);
    }
}

proof fn extreme(s: Set<int>, smallest: bool) -> (p: int)
    requires
        s.len() > 0,
    ensures
        s.contains(p),
        forall|q: int| #[trigger]
            s.contains(q) ==> if smallest {
                p <= q
            } else {
                p >= q
            },
    decreases s.len(),
{
    let x = s.choose();
    let rest = s.remove(x);
    if rest.len() == 0 {
        rest.lemma_len0_is_empty();
        x
    } else {
        let y = extreme(rest, smallest);
        if (smallest && x < y) || (!smallest && x > y) {
            x
        } else {
            y
        }
    }
}

pub(super) proof fn progress(s: Set<int>, goal: Set<int>) -> (p: int)
    requires
        cut(s),
        cut(goal),
        s != goal,
    ensures
        debt(s, goal).contains(p),
        cut(toggle(s, p)),
{
    let missing = goal.difference(s);
    if missing.len() > 0 {
        let p = extreme(missing, true);
        if p > 0 {
            assert(parent(p) < p);
            assert(!missing.contains(parent(p)));
        }
        assert(cut(s.insert(p)));
        p
    } else {
        missing.lemma_len0_is_empty();
        let extra = s.difference(goal);
        if extra.len() == 0 {
            extra.lemma_len0_is_empty();
            assert forall|x: int| #[trigger] s.contains(x) == goal.contains(x) by {
                assert(!extra.contains(x));
                assert(!missing.contains(x));
            }
            assert(s =~= goal);
        }
        let p = extreme(extra, false);
        assert forall|q: int| #[trigger] s.remove(p).contains(q) implies q >= 0 && (q == 0
            || s.remove(p).contains(parent(q))) by {
            if q > 0 && parent(q) == p {
                assert(q > p);
                assert(!extra.contains(q));
                assert(goal.contains(q));
            }
        }
        p
    }
}

// 从任意两个有限的完整 cut 构造达到下界的轨迹，逐步保持父闭包。
proof fn attain(s: Set<int>, goal: Set<int>) -> (trace: Seq<Set<int>>)
    requires
        cut(s),
        cut(goal),
    ensures
        legal(trace),
        trace.first() == s,
        trace.last() == goal,
        trace.len() == 1 + debt(s, goal).len(),
        cold_cost(trace) == cold_debt(s, goal),
    decreases debt(s, goal).len(),
{
    if s == goal {
        assert(goal.difference(goal) =~= Set::empty());
        assert(debt(s, goal) =~= Set::empty());
        seq![s]
    } else {
        let p = progress(s, goal);
        let next = toggle(s, p);
        flip_debt(s, goal, p);
        exchange_cost(s, goal, p);
        let tail = attain(next, goal);
        let path = seq![s] + tail;
        assert forall|i: int| 0 <= i < path.len() - 1 implies step(
            #[trigger] path[i],
            path[i + 1],
        ) by {
            if i == 0 {
                assert(path[1] == next);
                assert(path[1] == toggle(s, p));
            } else {
                assert(step(tail[i - 1], tail[i]));
            }
        }
        assert(path[1] == next);
        assert(path.drop_first() =~= tail);
        path
    }
}

} // verus!
