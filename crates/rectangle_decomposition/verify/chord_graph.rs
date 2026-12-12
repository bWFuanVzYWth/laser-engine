//! 装配生产标记转换及覆盖对偶性；不导入未验证的图构造和 HK 调度。
#![allow(dead_code)]

#[path = "../src/chord_graph.rs"]
mod chord_graph;
#[path = "../src/index.rs"]
mod index;

use vstd::prelude::*;

verus! {

#[cfg(reject_mark_matched_index)]
fn reject_mark_matched_index() {
    let pairs = [1u16];
    let distances = [0u16];
    let mut left = [false];
    let mut right = [false];
    chord_graph::mark_independent_set(&pairs, &distances, false, &mut left, &mut right);
}

#[cfg(reject_uncovered_matching)]
proof fn reject_uncovered_matching() {
    let pairs = Set::empty().insert((0int, 0int));
    chord_graph::proof::matching_cover_bound(pairs, Set::empty(), Set::empty());
}

} // verus!
fn main() {}
