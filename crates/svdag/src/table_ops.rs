//! hashbrown 单次容器操作的适配；不解释节点、引用或事务。
use hashbrown::{DefaultHashBuilder, HashTable, TryReserveError};
use std::hash::{BuildHasher, Hash, Hasher};

use vstd::prelude::*;

verus! {

#[inline]
#[verifier::external_body]
pub fn builder() -> DefaultHashBuilder {
    DefaultHashBuilder::default()
}

#[inline]
#[verifier::external_body]
pub fn retained<T>(table: &HashTable<T>) -> usize {
    table.allocation_size()
}

#[inline]
#[verifier::external_body]
pub fn new<T>() -> (result: HashTable<T>)
    ensures
        crate::table_model::entries(result) == Map::<T, u64>::empty(),
{
    HashTable::new()
}

#[inline]
#[verifier::external_body]
pub fn find<T: Copy, F: Fn(&T) -> bool>(table: &HashTable<T>, hash: u64, equal: F) -> (result:
    Option<T>)
    requires
        crate::table_model::predicate_ready(crate::table_model::entries(*table), equal),
    ensures
        crate::table_model::found(crate::table_model::entries(*table), hash, equal, result),
{
    table.find(hash, equal).copied()
}

#[inline]
#[verifier::external_body]
pub fn reserve<T, F: Fn(&T) -> u64>(
    table: &mut HashTable<T>,
    additional: usize,
    rehash: F,
) -> (result: Result<(), TryReserveError>)
    requires
        crate::table_model::rehash_ready(crate::table_model::entries(*old(table)), rehash),
    ensures
        crate::table_model::entries(*final(table)) == crate::table_model::entries(*old(table)),
{
    table.try_reserve(additional, rehash)
}

#[inline]
#[verifier::external_body]
pub fn insert<T, F: Fn(&T) -> u64>(table: &mut HashTable<T>, hash: u64, value: T, rehash: F)
    requires
        !crate::table_model::entries(*old(table)).contains_key(value),
        crate::table_model::rehash_ready(crate::table_model::entries(*old(table)), rehash),
    ensures
        crate::table_model::entries(*final(table)) == crate::table_model::entries(
            *old(table),
        ).insert(value, hash),
{
    table.insert_unique(hash, value, rehash);
}

#[inline]
#[verifier::external_body]
pub fn remove<T: Copy, F: Fn(&T) -> bool>(table: &mut HashTable<T>, hash: u64, equal: F) -> (result:
    Option<T>)
    requires
        crate::table_model::predicate_ready(crate::table_model::entries(*old(table)), equal),
    ensures
        crate::table_model::found(crate::table_model::entries(*old(table)), hash, equal, result),
        crate::table_model::entries(*final(table)) == if result is Some {
            crate::table_model::entries(*old(table)).remove(result->Some_0)
        } else {
            crate::table_model::entries(*old(table))
        },
{
    table.find_entry(hash, equal).ok().map(|entry| entry.remove().0)
}

#[inline]
#[verifier::external_body]
pub fn clear<T>(table: &mut HashTable<T>)
    ensures
        crate::table_model::entries(*final(table)) == Map::<T, u64>::empty(),
{
    table.clear();
}

/// 依次哈希完整 payload 与 mask，与两字段元组的输入顺序一致。
#[inline(always)]
#[verifier::external_body]
pub fn hash(builder: &DefaultHashBuilder, words: &[u32; 64], mask: &[u32; 2]) -> (result: u64)
    ensures
        result == crate::table_model::hash(*builder, words@, mask@),
{
    let mut state = builder.build_hasher();
    words.hash(&mut state);
    mask.hash(&mut state);
    state.finish()
}

} // verus!
