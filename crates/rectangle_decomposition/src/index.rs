//! 带有界前提的索引、切片和整数收窄。
use vstd::prelude::*;

verus! {

/// Verus 将标准库 abort 映射为 panic，仅检查该分支不可达；生产仍直接 abort。
/// 此适配只信任标准库的终止行为，不假设任意调用方满足索引前提。
#[cold]
#[inline(never)]
pub(crate) fn invariant_failed() -> !
    requires
        false,
{
    #[cfg(not(verus_only))]
    std::process::abort();
    #[cfg(verus_only)]
    panic!("内部不变量失败");
}

#[cfg(any(test, verus_only))]
pub(crate) fn get<T>(values: &[T], index: usize) -> (result: &T)
    requires
        index < values@.len(),
    ensures
        *result == values@[index as int],
{
    debug_assert!(index < values.len());
    match values.get(index) {
        Some(value) => value,
        None => invariant_failed(),
    }
}

pub(crate) fn get_mut<T>(values: &mut [T], index: usize) -> (result: &mut T)
    requires
        index < old(values)@.len(),
    ensures
        *result == old(values)@[index as int],
        final(values)@ == old(values)@.update(index as int, *final(result)),
    no_unwind
{
    debug_assert!(index < values.len());
    if index >= values.len() {
        invariant_failed();
    }
    &mut values[index]
}

#[cfg(any(test, verus_only))]
pub(crate) fn copy<T: Copy>(values: &[T], index: usize) -> (result: T)
    requires
        index < values@.len(),
    ensures
        result == values@[index as int],
{
    *get(values, index)
}

#[cfg(any(test, verus_only))]
#[inline]
pub(crate) fn slice<T>(values: &[T], range: std::ops::Range<usize>) -> (result: &[T])
    requires
        range.start <= range.end <= values@.len(),
    ensures
        result@ == values@.subrange(range.start as int, range.end as int),
{
    debug_assert!(range.start <= range.end && range.end <= values.len());
    match values.get(range) {
        Some(value) => value,
        None => invariant_failed(),
    }
}

#[cfg(any(test, verus_only))]
#[inline]
pub(crate) fn slice_mut<T>(values: &mut [T], range: std::ops::Range<usize>) -> (result: &mut [T])
    requires
        range.start <= range.end <= old(values)@.len(),
    ensures
        result@ == old(values)@.subrange(range.start as int, range.end as int),
        final(result)@.len() == range.end - range.start,
        final(values)@ == old(values)@.subrange(0, range.start as int) + final(result)@ + old(
            values,
        )@.subrange(range.end as int, old(values)@.len() as int),
{
    debug_assert!(range.start <= range.end && range.end <= values.len());
    match values.get_mut(range) {
        Some(value) => value,
        None => invariant_failed(),
    }
}

#[cfg(any(test, verus_only))]
pub(crate) fn u16_index(index: usize) -> (result: u16)
    requires
        index <= u16::MAX,
    ensures
        result as int == index as int,
{
    match u16::try_from(index) {
        Ok(value) => value,
        Err(_) => invariant_failed(),
    }
}

#[cfg(any(test, verus_only))]
pub(crate) fn u32_index(index: usize) -> (result: u32)
    requires
        index <= u32::MAX,
    ensures
        result as int == index as int,
{
    match u32::try_from(index) {
        Ok(value) => value,
        Err(_) => invariant_failed(),
    }
}

} // verus!
