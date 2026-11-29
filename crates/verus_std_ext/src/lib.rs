//! 固定 vstd 尚未提供的标准库绑定；这是显式可信边界，不是执行算法证明。
//!
//! `count_ones` 返回整数二进制表示中的 1 位数量，依据 Rust 标准库接口：
//! <https://doc.rust-lang.org/std/primitive.u64.html#method.count_ones>。
//! 有限位和及其界限在 `bit_count` 中验证；实际 intrinsic、编译器和硬件属于标准库信任。
//! `fill_u16` 仅补充 `[u16]` 的全片段赋值；`flatten64` 仅补充 64×64 `u16` 的
//! 行主序借用及借用结束后的逐像素对应，不假设叶子合法性、重叠检测或分解性质。
//! `invoke` 只委托一次 Rust `FnMut` 调用，不假设闭包的返回值或状态；实际调用
//! 序列、首次失败停止及计数在生产消费循环中验证。panic／退出不在正常返回域。
//! `compare32` 只绑定 32-lane `u16` 的标准库 SIMD 不等位掩码；切片及跨块拼接另证。
//! 来源：<https://doc.rust-lang.org/std/primitive.slice.html#method.fill>、
//! <https://doc.rust-lang.org/std/primitive.slice.html#method.as_flattened_mut>。
//! 仅此入口允许补充规格，生产核及其证明仍使用 `--no-cheating`。
// Verus 为 assume_specification 生成内部 unsafe 包装。
#![cfg_attr(not(verus_only), forbid(unsafe_code))]
#![feature(portable_simd)]

mod bindings;
pub use bindings::{compare32, fill_u16, flatten64, invoke};

use vstd::prelude::*;

verus! {

pub open spec fn u64_ones(mask: u64) -> u32 {
    bit_count::u64_ones(mask)
}

pub open spec fn u128_ones(mask: u128) -> u32 {
    bit_count::u128_ones(mask)
}

#[verifier::when_used_as_spec(u64_ones)]
pub assume_specification[ u64::count_ones ](mask: u64) -> (result: u32)
    ensures
        result == bit_count::u64_ones(mask),
        result <= 64,
;

#[verifier::when_used_as_spec(u128_ones)]
pub assume_specification[ u128::count_ones ](mask: u128) -> (result: u32)
    ensures
        result == bit_count::u128_ones(mask),
        result <= 128,
;

} // verus!
pub mod bit_count {
    //! 标准库 popcount 补充规格所用的有限位和；不信任算法容量或循环。

    use vstd::prelude::*;

    verus! {

pub open spec fn prefix(mask: u128, len: nat) -> nat
    decreases len,
{
    if len == 0 {
        0
    } else {
        prefix(mask, (len - 1) as nat) + if (mask >> ((len - 1) as u32)) & 1 == 1 {
            1nat
        } else {
            0nat
        }
    }
}

pub proof fn prefix_bound(mask: u128, len: nat)
    ensures
        prefix(mask, len) <= len,
    decreases len,
{
    if len > 0 {
        prefix_bound(mask, (len - 1) as nat);
    }
}

pub proof fn zero_prefix(len: nat)
    ensures
        prefix(0, len) == 0,
    decreases len,
{
    if len > 0 {
        zero_prefix((len - 1) as nat);
        let shift = (len - 1) as u32;
        assert((0u128 >> shift) & 1 == 0) by (bit_vector);
    }
}

pub open spec fn u64_ones(mask: u64) -> u32 {
    prefix(mask as u128, 64) as u32
}

pub open spec fn u128_ones(mask: u128) -> u32 {
    prefix(mask, 128) as u32
}

pub proof fn bounds(mask64: u64, mask128: u128)
    ensures
        u64_ones(mask64) <= 64,
        u128_ones(mask128) <= 128,
        u64_ones(0) == 0,
        u128_ones(0) == 0,
{
    prefix_bound(mask64 as u128, 64);
    prefix_bound(mask128, 128);
    zero_prefix(64);
    zero_prefix(128);
}

} // verus!
}

pub mod diff_ops;
#[cfg(verus_only)]
mod simd_model;
pub mod simd_ops;
pub mod vec_ops;
#[cfg(verus_only)]
pub use simd_model::view32;
pub mod sort_model;
pub mod vec_model;
verus! {

pub assume_specification[ usize::div_ceil ](value: usize, divisor: usize) -> (result: usize)
    requires
        divisor > 0,
    ensures
        result == value / divisor + if value % divisor == 0 {
            0usize
        } else {
            1usize
        },
    no_unwind
;

pub assume_specification[ usize::checked_shl ](value: usize, shift: u32) -> (result: Option<usize>)
    ensures
        result == if shift < usize::BITS {
            Some(value << shift)
        } else {
            None
        },
    no_unwind
;

} // verus!
