#![allow(dead_code)]
#[path = "../src/slots.rs"]
mod slots;

#[path = "../src/layout.rs"]
mod layout;
use vstd::prelude::*;
verus! {

// 长短引用都表示同一实例及同一裁剪框。头、裁剪、引用的容量在分配时一并约束。
fn references(id: u32, clip: u32, tiles: u32, instances: u32, clips: u32)
    requires
        id < instances,
        clip < clips,
        4 * (tiles + clips) <= 536870911,
{
    let base = 4 * tiles;
    let wide = layout::clip_address(base, clip);
    assert(base <= wide && wide + 4 <= 4 * (tiles + clips));
    if layout::stride(instances as usize, clips as usize) == 1 {
        let r = layout::unpack(layout::packed(id, clip), tiles);
        assert(r[0] == id && r[1] == wide);
    }
}

// 每个 id 只有一个组及组内下标。二维降维多发的空组在第一次屏障前整组退出。
fn dispatch(n: u32, id: u32)
    requires
        id < n,
        n <= 536870911,
{
    let (x, y) = layout::grid(n);
    assert(x <= 65535 && y <= 65535);
    let col = id % 65535;
    let row = id / 65535;
    assert(col < x && row < y && col + 65535 * row == id);
}

fn header(n: u32) {
    let dense = layout::dense_start(n);
    let size = layout::bin_bytes(n);
    assert(layout::JUMP == 0 && layout::JUMP + 12 == layout::VISIBLE_COUNT);
    assert(layout::VISIBLE_COUNT + 4 == layout::DRAW && layout::DRAW + 16 == layout::ROWS);
    assert(layout::ROWS + 12 == layout::DENSE_COUNT && layout::DENSE_COUNT + 4 == layout::HEADER);
    assert(layout::HEADER + 8 * n == dense && dense + 8 * n <= size);
}

fn regions(n: u32, id: u32)
    requires
        id < n,
        n <= 536870911,
{
    let size = layout::bin_bytes(n);
    let blocks = layout::bin_groups(n);
    let slot = id / 256;
    assert(slot < blocks);
    assert(6 <= 6 + id < 6 + n <= 6 + n + id < 6 + 2 * n <= 6 + 2 * n + id < 6 + 3 * n <= 6 + 3 * n
        + slot);
    assert(8 * (6 + 3 * n + slot + 1) <= size);
    assert(6 + 3 * n + slot <= u32::MAX);
}

// 任一列的独占前缀。每个带标志的输入占一个连续、唯一、保持原序的输出槽。
spec fn rank(flags: Seq<bool>, n: int) -> int
    decreases n,
{
    if n <= 0 {
        0
    } else {
        rank(flags, n - 1) + if flags[n - 1] {
            1int
        } else {
            0int
        }
    }
}

proof fn bounds(f: Seq<bool>, a: int, b: int)
    requires
        0 <= a <= b <= f.len(),
    ensures
        rank(f, a) <= rank(f, b) <= rank(f, a) + b - a,
    decreases b - a,
{
    if a < b {
        bounds(f, a, b - 1);
    }
}

proof fn scatter(f: Seq<bool>, i: int, j: int)
    requires
        0 <= i < j <= f.len(),
        f[i],
    ensures
        0 <= rank(f, i) < rank(f, j) <= rank(f, f.len() as int) <= f.len(),
{
    bounds(f, 0, i);
    bounds(f, i + 1, j);
    bounds(f, j, f.len() as int);
    bounds(f, 0, f.len() as int);
}

// 反向覆盖：每一个将被消费的槽都有来源，严格单调再保证唯一性。
proof fn written(f: Seq<bool>, n: int, k: int)
    requires
        0 <= n <= f.len(),
        0 <= k < rank(f, n),
    ensures
        exists|i: int| 0 <= i < n && f[i] && rank(f, i) == k,
    decreases n,
{
    if n > 0 {
        if k < rank(f, n - 1) {
            written(f, n - 1, k);
        } else {
            assert(f[n - 1] && rank(f, n - 1) == k);
        }
    }
}

// 分块 Scan 的 carry 加块内独占秩等于全局秩，不要求块长恰为 256。
proof fn compose(f: Seq<bool>, start: int, n: int)
    requires
        0 <= start <= n <= f.len(),
    ensures
        rank(f, start) + rank(f.subrange(start, n), n - start) == rank(f, n),
    decreases n - start,
{
    if n > start {
        compose(f, start, n - 1);
        let sub = f.subrange(start, n);
        assert(sub[n - start - 1] == f[n - 1]);
        assert(sub.drop_last() =~= f.subrange(start, n - 1));
        bounds_prefix(sub, n - start - 1);
    }
}

proof fn bounds_prefix(f: Seq<bool>, n: int)
    requires
        0 <= n < f.len(),
    ensures
        rank(f.drop_last(), n) == rank(f, n),
    decreases n,
{
    if n > 0 {
        bounds_prefix(f, n - 1);
        assert(f.drop_last()[n - 1] == f[n - 1]);
    }
}

proof fn visible_prefix(f: Seq<bool>, r: int)
    requires
        0 <= r <= f.len(),
        forall|i: int| 0 <= i < r ==> f[i],
    ensures
        rank(f, r) == r,
        0 <= rank(f, f.len() as int) - r <= f.len() - r,
    decreases r,
{
    if r > 0 {
        visible_prefix(f, r - 1);
    }
    bounds(f, r, f.len() as int);
}

#[cfg(reject_prefix)]
proof fn missing() {
    let f = seq![false];
    assert(rank(f, 1) >= 1);
}

// 跳过完全相同的帧之后，扫描表、模式变更或整帧配置变更均禁止走局部槽回收。
fn invalidation(
    layout: bool,
    previous: bool,
    whole: bool,
    config: bool,
    direct: bool,
    can_recolor: bool,
    force: bool,
)
    requires
        !direct ==> whole,
{
    let candidate = slots::compatible(layout, previous, whole, config);
    let recolor = direct && candidate && whole && can_recolor;
    let full = slots::rebuild(force, previous, whole, recolor);
    assert(!direct || previous != whole || (whole && !config) ==> full);
    assert(!full && (previous || whole) ==> layout && direct && can_recolor && config);
}

#[cfg(reject_stamp)]
fn reject_stamp() {
    let hit = slots::compatible(true, true, true, false);
    assert(hit);
}

// 归并从全零位图开始，每个旧槽至多被取一次。证明每追加一个选择都守恒，
// 从而在逻辑块数达到物理容量时得到 fill 的两个前提。
proof fn append_hole(s: Seq<u32>, x: u32, k: int)
    requires
        0 <= k <= s.len(),
    ensures
        slots::holes(s.push(x), k) == slots::holes(s, k) + if x == u32::MAX {
            1int
        } else {
            0int
        },
    decreases s.len() - k,
{
    if k < s.len() {
        append_hole(s, x, k + 1);
        assert(s.push(x)[k] == s[k]);
    } else {
        reveal_with_fuel(slots::holes, 2);
        assert(s.push(x)[k] == x);
    }
}

proof fn mark(u: Seq<u8>, i: int, k: int)
    requires
        0 <= k <= u.len(),
        0 <= i < u.len(),
        u[i] == 0,
    ensures
        slots::available(u.update(i, 1), k) == slots::available(u, k) - if k <= i {
            1int
        } else {
            0int
        },
    decreases u.len() - k,
{
    if k < u.len() {
        mark(u, i, k + 1);
        assert(u.update(i, 1)[k] == if k == i {
            1u8
        } else {
            u[k]
        });
    }
}

proof fn empty(u: Seq<u8>, k: int)
    requires
        0 <= k <= u.len(),
        forall|j: int| 0 <= j < u.len() ==> u[j] == 0,
    ensures
        slots::available(u, k) == u.len() - k,
    decreases u.len() - k,
{
    if k < u.len() {
        empty(u, k + 1);
    }
}

proof fn retain(s: Seq<u32>, u: Seq<u8>, x: u32)
    requires
        slots::reserved(s, u),
        s.len() < u.len(),
        slots::available(u, 0) == slots::holes(s, 0) + u.len() - s.len(),
        x == u32::MAX || (x < u.len() && u[x as int] == 0),
    ensures
        ({
            let next = if x == u32::MAX {
                u
            } else {
                u.update(x as int, 1)
            };
            slots::reserved(s.push(x), next) && slots::available(next, 0) == slots::holes(
                s.push(x),
                0,
            ) + u.len() - s.push(x).len()
        }),
{
    append_hole(s, x, 0);
    if x != u32::MAX {
        mark(u, x as int, 0);
    }
    let t = s.push(x);
    let next = if x == u32::MAX {
        u
    } else {
        u.update(x as int, 1)
    };
    assert(t[s.len() as int] == x);
    assert forall|j: int| 0 <= j < t.len() && #[trigger] t[j] != u32::MAX implies t[j] < next.len()
        && next[t[j] as int] != 0 by {
        if j < s.len() {
            assert(t[j] == s[j]);
        }
    }
    assert forall|i: int, j: int| 0 <= i < j < t.len() && #[trigger] t[i] != u32::MAX implies t[i]
        != #[trigger] t[j] by {
        assert(t[i] == s[i]);
        assert(u[s[i] as int] != 0);
        if j < s.len() {
            assert(t[j] == s[j]);
        }
    }
}

} // verus!
