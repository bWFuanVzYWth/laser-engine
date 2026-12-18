//! 物理槽回收。归并阶段已经独占保留槽，空洞数量与未标记槽数量相同。
use vstd::prelude::*;

verus! {

pub(crate) open spec fn holes(s: Seq<u32>, i: int) -> int
    decreases s.len() - i,
{
    if i < 0 || i >= s.len() {
        0
    } else {
        holes(s, i + 1) + if s[i] == u32::MAX {
            1int
        } else {
            0int
        }
    }
}

pub(crate) open spec fn available(s: Seq<u8>, i: int) -> int
    decreases s.len() - i,
{
    if i < 0 || i >= s.len() {
        0
    } else {
        available(s, i + 1) + if s[i] == 0 {
            1int
        } else {
            0int
        }
    }
}

proof fn nonnegative(s: Seq<u32>, i: int)
    requires
        0 <= i <= s.len(),
    ensures
        holes(s, i) >= 0,
    decreases s.len() - i,
{
    if i < s.len() {
        nonnegative(s, i + 1);
    }
}

pub(crate) open spec fn reserved(s: Seq<u32>, u: Seq<u8>) -> bool {
    (forall|i: int|
        0 <= i < s.len() && #[trigger] s[i] != u32::MAX ==> s[i] < u.len() && u[s[i] as int] != 0)
        && (forall|i: int, j: int|
        0 <= i < j < s.len() && #[trigger] s[i] != u32::MAX ==> s[i] != #[trigger] s[j])
}

// 每个新槽按单调游标取得，写入 dirty 的恰好是这些槽。used 始终只读。
#[inline(always)]
pub(crate) fn fill(slots: &mut [u32], used: &[u8], dirty: &mut Vec<u32>)
    requires
        old(slots).len() == used.len() <= u32::MAX,
        old(dirty).len() == 0,
        available(used@, 0) == holes(old(slots)@, 0),
        reserved(old(slots)@, used@),
    ensures
        final(slots).len() == used.len(),
        forall|i: int| 0 <= i < used.len() ==> #[trigger] final(slots)@[i] < used.len(),
        forall|i: int, j: int| 0 <= i < j < used.len() ==> final(slots)@[i] != final(slots)@[j],
        forall|i: int|
            0 <= i < used.len() && #[trigger] old(slots)@[i] != u32::MAX ==> final(slots)@[i]
                == old(slots)@[i],
        final(dirty).len() == holes(old(slots)@, 0),
        forall|i: int|
            0 <= i < used.len() ==> (final(dirty)@.contains(#[trigger] final(slots)@[i]) == (old(
                slots,
            )@[i] == u32::MAX)),
{
    let ghost init = slots@;
    let mut free = 0usize;
    let mut i = 0usize;
    while i < slots.len()
        invariant
            i <= slots.len() == used.len() == init.len() <= u32::MAX,
            free <= used.len(),
            reserved(init, used@),
            available(used@, free as int) == holes(init, i as int),
            dirty.len() + holes(init, i as int) == holes(init, 0),
            forall|k: int| i <= k < init.len() ==> #[trigger] slots@[k] == init[k],
            forall|k: int|
                0 <= k < i ==> #[trigger] slots@[k] < used.len() && (if init[k] == u32::MAX {
                    slots@[k] < free && used@[slots@[k] as int] == 0 && dirty@.contains(slots@[k])
                } else {
                    slots@[k] == init[k]
                }),
            forall|j: int, k: int| 0 <= j < k < i ==> slots@[j] != slots@[k],
            forall|k: int|
                0 <= k < dirty.len() ==> #[trigger] dirty@[k] < free && used@[dirty@[k] as int]
                    == 0,
        decreases slots.len() - i,
    {
        if slots[i] == u32::MAX {
            proof {
                nonnegative(init, i + 1);
            }
            while used[free] != 0
                invariant
                    i < slots.len(),
                    free <= used.len(),
                    available(used@, free as int) == holes(init, i as int) > 0,
                    forall|k: int|
                        0 <= k < i && init[k] == u32::MAX ==> #[trigger] slots@[k] < free,
                    forall|k: int| 0 <= k < dirty.len() ==> #[trigger] dirty@[k] < free,
                decreases used.len() - free,
            {
                free += 1;
            }
            assert forall|j: int| 0 <= j < i implies #[trigger] slots@[j] != free by {
                if init[j] != u32::MAX {
                    assert(used@[slots@[j] as int] != 0);
                }
            }
            slots[i] = free as u32;
            let ghost prev = dirty@;
            dirty.push(free as u32);
            assert(dirty@[prev.len() as int] == free);
            assert forall|k: int| 0 <= k < i && init[k] == u32::MAX implies dirty@.contains(
                #[trigger] slots@[k],
            ) by {
                let j = choose|j: int| 0 <= j < prev.len() && prev[j] == slots@[k];
                assert(dirty@[j] == slots@[k]);
            }
            free += 1;
        } else {
            assert forall|j: int| 0 <= j < i implies #[trigger] slots@[j] != slots@[i as int] by {
                if init[j] == u32::MAX {
                    assert(used@[slots@[j] as int] == 0);
                }
            }
        }
        i += 1;
    }
    assert forall|k: int| 0 <= k < used.len() && init[k] != u32::MAX implies !dirty@.contains(
        #[trigger] slots@[k],
    ) by {
        if dirty@.contains(slots@[k]) {
            let j = choose|j: int| 0 <= j < dirty.len() && dirty@[j] == slots@[k];
            assert(used@[dirty@[j] as int] == 0);
        }
    }
}

// 独立块不依赖整帧重建配置。进入或退出整帧模式时不能直接使用上一结果。
#[inline(always)]
pub(crate) fn compatible(layout: bool, previous: bool, whole: bool, config: bool) -> (hit: bool)
    ensures
        hit == (layout && previous == whole && (!whole || config)),
{
    layout && previous == whole && (!whole || config)
}

#[inline(always)]
pub(crate) fn rebuild(force: bool, previous: bool, whole: bool, recolor: bool) -> (all: bool)
    ensures
        all == (force || ((previous || whole) && !recolor)),
{
    force || ((previous || whole) && !recolor)
}

} // verus!
