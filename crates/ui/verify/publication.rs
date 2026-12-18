#![allow(dead_code)]
#[path = "../src/publication.rs"]
mod publication;
use publication::*;
use vstd::prelude::*;
verus! {

// 描述失败或丢弃时不会调用发布。新描述之前已使旧复用凭据失效。
fn candidate<T, I>(
    key: Key,
    scheduled: Key,
    live: &mut T,
    next: &mut T,
    cache: &mut Option<I>,
    input: Option<I>,
    same: bool,
    before: usize,
    after: usize,
)
    requires
        old(cache).is_none(),
    ensures
        *final(live) == if key == scheduled {
            *old(next)
        } else {
            *old(live)
        },
        *final(cache) == if key == scheduled && same && before == after {
            input
        } else {
            None
        },
{
    if !scheduled.accepts(key) {
        return;
    }
    let mut initialized = false;
    let mut valid = false;
    publish(live, next, &mut valid, &mut initialized);
    remember(cache, input, same, before, after);
}

#[cfg(reject_owner)]
fn foreign() {
    let a = Key { owner: 1, sequence: 0, view: 0, space: 0 };
    let accepted = a.accepts(Key { owner: 2, ..a });
    assert(accepted);
}

} // verus!
