//! 全部元素已初始化的固定容量缓冲；清空仅重置长度，不调用分配器。
use core::ops::{Deref, DerefMut};

use crate::optimal::{copy, get_mut, invariant_failed, slice_mut};
use vstd::prelude::verus;
#[cfg(verus_only)]
use vstd::prelude::*;

verus! {

/// 验证目标：始终 `len <= N`，数学视图只包含 `items[..len]`。
/// push、resize、extend_from_slice 的调用者分别证明 `len < N`、`新长度 <= N`、
/// `len + 追加长度 <= N`，计算无溢出；pop 空时不变，否则返回旧末项。
/// clear 得到空视图，truncate 只保留指定长度的前缀，超出当前长度时不变。
/// 此类型不负责把容量不足转换为错误，不能把 get_mut 的 abort 当作正常失败。
/// 同源证明覆盖固有方法、Clone、Deref／DerefMut 与借用迭代转换。
#[derive(Debug)]
pub struct FixedVec<T: Copy, const N: usize> {
    items: [T; N],
    len: usize,
}

// Verus 尚无非 Copy 结构的派生 Clone 规范；直接复制两个字段以保持类型不变量。
impl<T: Copy, const N: usize> Clone for FixedVec<T, N> {
    fn clone(&self) -> (result: Self)
        ensures
            result == *self,
    {
        proof {
            use_type_invariant(self);
        }
        Self { items: self.items, len: self.len }
    }
}

impl<T: Copy, const N: usize> FixedVec<T, N> {
    pub(crate) const fn new(fill: T) -> (result: Self)
        ensures
            result.valid(),
            result@ == Seq::<T>::empty(),
            result.storage() == Seq::new(N as nat, |_: int| fill),
    {
        Self { items: [fill;N], len: 0 }
    }

    pub(crate) const fn len(&self) -> (result: usize)
        requires
            self.valid(),
        ensures
            result == self@.len(),
            result <= N,
    {
        self.len
    }

    pub(crate) const fn capacity(&self) -> (result: usize)
        ensures
            result == N,
    {
        self.items.len()
    }

    pub(crate) const fn clear(&mut self)
        requires
            old(self).valid(),
        ensures
            final(self).valid(),
            final(self)@ == Seq::<T>::empty(),
            final(self).storage() == old(self).storage(),
        no_unwind
    {
        self.len = 0;
    }

    pub(crate) const fn truncate(&mut self, len: usize)
        requires
            old(self).valid(),
        ensures
            final(self).valid(),
            final(self)@ == old(self)@.take(vstd::math::min(len as int, old(self)@.len() as int)),
            final(self).storage() == old(self).storage(),
    {
        if len < self.len {
            self.len = len;
        }
    }

    pub(crate) const fn as_slice(&self) -> (result: &[T])
        requires
            self.valid(),
        ensures
            result@ == self@,
    {
        self.items.split_at(self.len).0
    }

    pub(crate) const fn as_mut_slice(&mut self) -> (result: &mut [T])
        requires
            old(self).valid(),
        ensures
            result@ == old(self)@,
            final(self).valid(),
            final(self)@.len() == old(self)@.len(),
            final(self)@ == final(result)@,
            final(self).storage().skip(old(self)@.len() as int) == old(self).storage().skip(
                old(self)@.len() as int,
            ),
        no_unwind
    {
        self.items.split_at_mut(self.len).0
    }

    /// 原位替换一个有效槽，不改变长度或其它槽。
    pub(crate) const fn set(&mut self, index: usize, value: T)
        requires
            old(self).valid(),
            index < old(self)@.len(),
        ensures
            final(self).valid(),
            final(self)@ == old(self)@.update(index as int, value),
            final(self).storage() == old(self).storage().update(index as int, value),
        no_unwind
    {
        assert!(index < self.len);
        self.items[index] = value;
    }

    /// 只借出一个有效槽；未来写入只影响该槽，长度与尾部均保持。
    pub(crate) fn slot_mut(&mut self, index: usize) -> (result: &mut T)
        requires
            old(self).valid(),
            index < old(self)@.len(),
        ensures
            *result == old(self)@[index as int],
            final(self).valid(),
            final(self)@ == old(self)@.update(index as int, *final(result)),
            final(self).storage() == old(self).storage().update(index as int, *final(result)),
        no_unwind
    {
        debug_assert!(index < self.len);
        if index >= self.len {
            invariant_failed();
        }
        get_mut(&mut self.items, index)
    }

    pub(crate) fn push(&mut self, value: T)
        requires
            old(self).valid(),
            old(self)@.len() < N,
        ensures
            final(self).valid(),
            final(self)@ == old(self)@.push(value),
        no_unwind
    {
        *get_mut(&mut self.items, self.len) = value;
        self.len += 1;
    }

    pub(crate) fn pop(&mut self) -> (result: Option<T>)
        requires
            old(self).valid(),
        ensures
            final(self).valid(),
            proof::popped(old(self)@, final(self)@, result),
            final(self).storage() == old(self).storage(),
    {
        self.len = self.len.checked_sub(1)?;
        proof {
            proof::pop_prefix(self.items@, old(self).len as int);
        }
        Some(copy(&self.items, self.len))
    }

    pub(crate) fn resize(&mut self, len: usize, value: T)
        requires
            old(self).valid(),
            len <= N,
        ensures
            final(self).valid(),
            final(self)@ == proof::resized(old(self)@, len as int, value),
        no_unwind
    {
        if len > self.len {
            debug_assert!(self.len <= len && len <= N);
            if len > N {
                invariant_failed();
            }
            let (_, tail) = self.items.split_at_mut(self.len);
            let (slots, _) = tail.split_at_mut(len - self.len);
            let ghost before = slots@;
            let mut index = 0;
            while index < slots.len()
                invariant
                    index <= slots@.len(),
                    slots@.len() == before.len(),
                    slots@ == Seq::new(
                        before.len(),
                        |i: int|
                            if i < index {
                                value
                            } else {
                                before[i]
                            },
                    ),
                decreases slots@.len() - index,
            {
                slots[index] = value;
                index += 1;
            }
        }
        self.len = len;
    }

    pub(crate) fn extend_from_slice(&mut self, values: &[T])
        requires
            old(self).valid(),
            old(self)@.len() + values@.len() <= N,
        ensures
            final(self).valid(),
            final(self)@ == old(self)@ + values@,
    {
        let end = self.len + values.len();
        slice_mut(&mut self.items, self.len..end).copy_from_slice(values);
        self.len = end;
    }
}

impl<T: Copy, const N: usize> Deref for FixedVec<T, N> {
    type Target = [T];

    fn deref(&self) -> (result: &[T])
        ensures
            result@ == self@,
    {
        proof {
            use_type_invariant(self);
        }
        self.as_slice()
    }
}

impl<T: Copy, const N: usize> DerefMut for FixedVec<T, N> {
    fn deref_mut(&mut self) -> (result: &mut [T])
        ensures
            result@ == old(self)@,
            final(self)@ == final(result)@,
            final(self)@.len() == old(self)@.len(),
    {
        proof {
            use_type_invariant(&*self);
        }
        self.as_mut_slice()
    }
}

impl<'a, T: Copy, const N: usize> IntoIterator for &'a FixedVec<T, N> {
    type Item = &'a T;

    type IntoIter = core::slice::Iter<'a, T>;

    fn into_iter(self) -> (result: Self::IntoIter)
        ensures
            vstd::std_specs::iter::IteratorSpec::obeys_prophetic_iter_laws(&result),
            vstd::std_specs::iter::IteratorSpec::remaining(&result) == self@.as_ref(),
            vstd::std_specs::iter::IteratorSpec::decrease(&result) is Some,
    {
        self.iter()
    }
}

} // verus!
#[cfg(verus_only)]
mod proof {
    //! 固定缓冲的视图与前缀变换证明。
    use super::*;

    verus! {

broadcast use vstd::seq_lib::group_seq_properties;

impl<T: Copy, const N: usize> View for FixedVec<T, N> {
    type V = Seq<T>;

    open(super) spec fn view(&self) -> Seq<T> {
        self.items@.take(self.len as int)
    }
}

impl<T: Copy, const N: usize> FixedVec<T, N> {
    pub(crate) open(super) spec fn valid(&self) -> bool {
        self.len <= N
    }

    pub(crate) open(super) spec fn storage(&self) -> Seq<T> {
        self.items@
    }

    #[verifier::type_invariant]
    pub(super) open spec fn type_invariant(&self) -> bool {
        self.valid()
    }

    pub(crate) proof fn establish(tracked value: &Self)
        ensures
            value.valid(),
    {
        use_type_invariant(value);
    }
}

pub(crate) open spec fn popped<T>(before: Seq<T>, after: Seq<T>, result: Option<T>) -> bool {
    if before.len() == 0 {
        after == before && result is None
    } else {
        after == before.drop_last() && result == Some(before.last())
    }
}

pub(crate) open spec fn resized<T>(before: Seq<T>, len: int, value: T) -> Seq<T> {
    if len <= before.len() {
        before.take(len)
    } else {
        before + Seq::new((len - before.len()) as nat, |_: int| value)
    }
}

pub(super) proof fn pop_prefix<T>(items: Seq<T>, len: int)
    requires
        0 < len <= items.len(),
    ensures
        items.take(len - 1) == items.take(len).drop_last(),
        items[len - 1] == items.take(len).last(),
{
    assert(items.take(len - 1) =~= items.take(len).drop_last());
}

} // verus!
}
