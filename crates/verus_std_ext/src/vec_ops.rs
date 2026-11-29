//! 预留容量后的标准 Vec 操作；仅复制类型可用于无 unwind 的清理路径。
use vstd::prelude::*;

verus! {

#[inline]
#[verifier::external_body]
pub const fn new<T>() -> (result: Vec<T>)
    ensures
        result@.len() == 0,
    no_unwind
{
    Vec::new()
}

#[inline]
#[verifier::external_body]
pub fn capacity<T>(values: &Vec<T>) -> (result: usize)
    ensures
        result == crate::vec_model::capacity(*values),
        result >= values@.len(),
    no_unwind
{
    values.capacity()
}

#[inline]
#[verifier::external_body]
pub fn reserve<T>(values: &mut Vec<T>, additional: usize) -> (result: Result<
    (),
    std::collections::TryReserveError,
>)
    ensures
        final(values)@ == old(values)@,
        crate::vec_model::capacity(*final(values)) >= crate::vec_model::capacity(*old(values)),
        result is Ok ==> crate::vec_model::capacity(*final(values)) >= old(values)@.len()
            + additional,
    no_unwind
{
    values.try_reserve(additional)
}

#[inline]
#[verifier::external_body]
pub fn reserve_exact<T>(values: &mut Vec<T>, additional: usize) -> (result: Result<
    (),
    std::collections::TryReserveError,
>)
    ensures
        final(values)@ == old(values)@,
        crate::vec_model::capacity(*final(values)) >= crate::vec_model::capacity(*old(values)),
        result is Ok ==> crate::vec_model::capacity(*final(values)) >= old(values)@.len()
            + additional,
    no_unwind
{
    values.try_reserve_exact(additional)
}

#[inline]
#[verifier::external_body]
pub fn resize_with<T, F: Fn() -> T>(values: &mut Vec<T>, len: usize, factory: F)
    requires
        old(values)@.len() <= len <= crate::vec_model::capacity(*old(values)),
        factory.requires(()),
    ensures
        final(values)@.len() == len,
        final(values)@.take(old(values)@.len() as int) == old(values)@,
        forall|i: int|
            old(values)@.len() <= i < len ==> factory.ensures((), #[trigger] final(values)@[i]),
        crate::vec_model::capacity(*final(values)) == crate::vec_model::capacity(*old(values)),
{
    values.resize_with(len, factory);
}

#[inline]
#[verifier::external_body]
pub fn push<T: Copy>(values: &mut Vec<T>, value: T)
    requires
        old(values)@.len() < crate::vec_model::capacity(*old(values)),
    ensures
        final(values)@ == old(values)@.push(value),
        crate::vec_model::capacity(*final(values)) == crate::vec_model::capacity(*old(values)),
    no_unwind
{
    values.push(value);
}

#[inline]
#[verifier::external_body]
pub fn pop<T: Copy>(values: &mut Vec<T>) -> (result: Option<T>)
    ensures
        result == if old(values)@.len() == 0 {
            None
        } else {
            Some(old(values)@.last())
        },
        final(values)@ == if old(values)@.len() == 0 {
            old(values)@
        } else {
            old(values)@.drop_last()
        },
        crate::vec_model::capacity(*final(values)) == crate::vec_model::capacity(*old(values)),
    no_unwind
{
    values.pop()
}

#[inline]
#[verifier::external_body]
pub fn clear<T: Copy>(values: &mut Vec<T>)
    ensures
        final(values)@.len() == 0,
        crate::vec_model::capacity(*final(values)) == crate::vec_model::capacity(*old(values)),
    no_unwind
{
    values.clear();
}

} // verus!
