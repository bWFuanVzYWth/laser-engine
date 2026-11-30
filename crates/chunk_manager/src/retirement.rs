//! 有界退役队列的环形位置。提交把此前预留的槽转换成已占用槽。
use vstd::prelude::*;

verus! {

/// 偏移至多绕回一次，且不会在取模前溢出。
#[inline(always)]
pub(crate) fn ring_index(head: usize, offset: usize, capacity: usize) -> (index: usize)
    requires
        head < capacity,
        offset <= capacity,
    ensures
        index < capacity,
        index == (head + offset) % (capacity as int),
{
    let until_end = capacity - head;
    if offset < until_end {
        proof {
            vstd::arithmetic::div_mod::lemma_small_mod((head + offset) as nat, capacity as nat);
        }
        head + offset
    } else {
        proof {
            vstd::arithmetic::div_mod::lemma_small_mod(
                (head + offset - capacity) as nat,
                capacity as nat,
            );
            vstd::arithmetic::div_mod::lemma_mod_add_multiples_vanish(
                (head + offset - capacity) as int,
                capacity as int,
            );
        }
        offset - until_end
    }
}

} // verus!
