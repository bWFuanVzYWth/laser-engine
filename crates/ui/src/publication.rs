//! 只在真实排定的视觉与候选完全匹配时交换快照。缓存资格还要求交互依赖未失效。
use vstd::prelude::*;

verus! {

#[derive(Clone,Copy)]
pub(crate) struct Key {
    pub owner: u64,
    pub sequence: u64,
    pub view: u64,
    pub space: u64,
}

impl Key {
    #[inline(always)]
    pub(crate) fn accepts(self, other: Self) -> (ok: bool)
        ensures
            ok == (self == other),
    {
        self.owner == other.owner && self.sequence == other.sequence && self.view == other.view
            && self.space == other.space
    }
}

#[inline(always)]
pub(crate) fn publish<T>(live: &mut T, candidate: &mut T, valid: &mut bool, initialized: &mut bool)
    ensures
        *final(live) == *old(candidate),
        *final(candidate) == *old(live),
        *final(valid),
        *final(initialized),
{
    std::mem::swap(live, candidate);
    *valid = true;
    *initialized = true;
}

#[inline(always)]
pub(crate) fn remember<I>(
    slot: &mut Option<I>,
    next: Option<I>,
    same_space: bool,
    before: usize,
    after: usize,
)
    ensures
        *final(slot) == if same_space && before == after {
            next
        } else {
            *old(slot)
        },
{
    if same_space && before == after {
        *slot = next;
    }
}

} // verus!
