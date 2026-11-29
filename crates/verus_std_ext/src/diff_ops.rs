//! 差分使用的标准切片原语；地址键与集合完整性由调用者证明。
use vstd::prelude::*;

verus! {

#[inline]
#[verifier::external_body]
pub fn clear(words: &mut [u64])
    ensures
        final(words)@.len() == old(words)@.len(),
        forall|i: int| 0 <= i < final(words)@.len() ==> #[trigger] final(words)@[i] == 0,
    no_unwind
{
    words.fill(0);
}

#[inline]
#[verifier::external_body]
pub fn sort<T: Copy, F: Fn(&T) -> (u8, u32)>(items: &mut [T], key: F)
    requires
        crate::sort_model::ready(old(items)@, key),
    ensures
        final(items)@.to_multiset() == old(items)@.to_multiset(),
        crate::sort_model::ordered(final(items)@, key),
{
    items.sort_unstable_by_key(key);
}

} // verus!
