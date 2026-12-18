//! 生产距离与域外决策、逐层覆盖和异步发布协议。
#![allow(dead_code)]
mod coverage;
mod cut;
mod exit;
mod family;
#[path = "../src/planner_policy.rs"]
mod planner_policy;
#[path = "../src/priority.rs"]
mod priority;
#[path = "../src/resource.rs"]
mod resource;
#[path = "../src/retirement.rs"]
mod retirement;
use vstd::prelude::*;

verus! {

// 根按生成它的观察点和半径约束，查询可以使用任意新观察点。
// 非空前缀包含一个来自该根的世界位置。即使前缀边长很大，距离仍有相同上界。
proof fn reachable_axis(
    old_eye: int,
    eye: int,
    scale: int,
    center: int,
    root: int,
    radius: int,
    witness: int,
    lo: int,
    hi: int,
)
    requires
        -0x4000000000000 <= old_eye <= 0x4000000000000,
        -0x4000000000000 <= eye <= 0x4000000000000,
        1 <= scale <= 0x40000000,
        0 <= radius <= u32::MAX,
        -scale <= center * scale - old_eye <= scale,
        priority::gap(center, root, root + 1) <= radius + 2,
        root * scale <= witness <= (root + 1) * scale,
        lo <= witness <= hi,
    ensures
        0 <= priority::gap(eye, lo, hi) <= 0x8000000000000000,
{
    assert(-0x100000002 <= root - center <= 0x100000002);
    assert(-0x40000000c0000000 <= (root - center) * scale <= (root + 1 - center) * scale
        <= 0x40000000c0000000) by (nonlinear_arith)
        requires
            -0x100000002 <= root - center <= 0x100000002,
            1 <= scale <= 0x40000000,
    ;
    assert(root * scale == center * scale + (root - center) * scale) by (nonlinear_arith);
    assert((root + 1) * scale == center * scale + (root + 1 - center) * scale) by (nonlinear_arith);
}

proof fn reachable_distance(x: int, y: int, z: int)
    requires
        0 <= x <= 0x8000000000000000,
        0 <= y <= 0x8000000000000000,
        0 <= z <= 0x8000000000000000,
    ensures
        x * x + y * y + z * z <= u128::MAX,
{
    priority::lower_bound(x, y, z, 0x8000000000000000, 0x8000000000000000, 0x8000000000000000);
}

#[cfg(reject_distance)]
fn reject_distance() {
    let distance = priority::axis_gap(5, 0, 2);
    assert(distance == 0);
}

#[cfg(reject_policy)]
fn reject_discard_on_reentry() {
    use planner_policy::*;
    let demand = child_demand(Topology::Detached, false, true);
    assert(demand is Release);
}

fn main() {
}

} // verus!
