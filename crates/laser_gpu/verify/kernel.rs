#![allow(dead_code)]
#[path = "../src/publication.rs"]
mod publication;
#[path = "../src/ranges.rs"]
mod ranges;
use publication::{Publication, State};
use vstd::prelude::*;

verus! {

// 两个独立的生产者义务：设备计数不超过上界，资源在读取前未换代。
proof fn consumer(capacity: usize, bound: u32, count: u32, index: u32)
    requires
        bound <= capacity,
        count <= bound,
        index < count,
    ensures
        index < capacity,
{
}

// step_by 提供相邻批首项差值。末组补齐的线程以局部下标检查，不能先回绕相加。
proof fn partition(first: u32, end: u32, width: u32, g: u32)
    requires
        first < end,
        1 <= width <= 1024,
        1 <= g <= 65535,
        (g - 1) * width < end - first,
        g == 65535 || g * width >= end - first,
    ensures
        first + 65535 * width < end ==> first + g * width == first + 65535 * width,
        first + 65535 * width >= end ==> end <= first + g * width < end + width,
{
    assert(g * width == (g - 1) * width + width) by (nonlinear_arith);
    assert(g * width <= 65535 * width) by (nonlinear_arith)
        requires
            g <= 65535,
    ;
    if g == 65535 {
        assert(g * width == 65535 * width);
    }
}

// 在途是物理队列的属性。放弃候选只能影响内容；已提交访问仍须以对应栅栏结束。
// 每步保持此关系，因此可按任意长度的合法队列历史归纳。
enum Action {
    Prepare,
    Record,
    Skip,
    Submit,
    Discard,
    Signal,
    Consume,
}

spec fn consistent(state: State, busy: bool) -> bool {
    (state is Submitted ==> busy) && (busy ==> state is Submitted || state is Empty)
}

fn step(p: &mut Publication, action: Action, Ghost(busy): Ghost<bool>) -> (reuse: bool)
    requires
        consistent(old(p).phase(), busy),
        action is Signal ==> busy,
        (action is Prepare || action is Submit) ==> !busy,
    ensures
        consistent(
            final(p).phase(),
            if action is Submit && old(p).phase() is Recorded {
                true
            } else if action is Signal {
                false
            } else {
                busy
            },
        ),
        reuse == (action is Consume && old(p).phase() is Complete),
        reuse ==> !busy && final(p).phase() is Empty,
        final(p).phase() is Complete ==> old(p).phase() is Complete || (action is Signal && old(
            p,
        ).phase() is Submitted),
        action is Discard ==> final(p).phase() is Empty,
        busy && !(action is Signal) ==> !(final(p).phase() is Complete),
{
    match action {
        Action::Prepare => p.prepared(),
        Action::Record => p.recorded(),
        Action::Skip => p.skip_recording(),
        Action::Submit => p.submitted(),
        Action::Discard => p.discard(),
        Action::Signal => p.completed(),
        Action::Consume => return p.take_completed(),
    }
    false
}

// 实际调用生产函数。丢弃不等同于队列完成，即使完成信号随后到达也不能复活。
fn submitted_cycle(p: &mut Publication, abandon: bool) -> (ok: bool)
    requires
        !(old(p).phase() is Submitted),
    ensures
        ok == !abandon,
        final(p).phase() is Empty,
{
    p.prepared();
    p.recorded();
    p.submitted();
    if abandon {
        p.discard();
    }
    let early = p.take_completed();
    assert(!early);
    p.completed();
    let ok = p.take_completed();
    let twice = p.take_completed();
    assert(!twice);
    ok
}

#[cfg(reject_publish)]
fn premature(p: &mut Publication)
    requires
        !(old(p).phase() is Submitted),
{
    p.prepared();
    p.recorded();
    p.submitted();
    let early = p.take_completed();
    assert(early);
}

#[cfg(reject_capacity)]
fn wrap() {
    let accepted = ranges::fits_bytes(u64::MAX, 1, 1, u64::MAX);
    assert(accepted);
}

} // verus!
