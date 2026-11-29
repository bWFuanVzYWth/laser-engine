//! hashbrown 的可信容器边界，标准库原语由 verus_std_ext 提供。
use hashbrown::HashTable;
use vstd::prelude::*;
#[path = "table.rs"]
pub mod table_model;
#[path = "../src/table_ops.rs"]
pub mod table_ops;
verus! {

#[verifier::external_trait_specification]
pub unsafe trait ExAllocator {
    type ExternalTraitSpecificationFor: allocator_api2::alloc::Allocator;
}

#[verifier::external_type_specification]
pub struct ExGlobal(allocator_api2::alloc::Global);

#[verifier::external_type_specification]
#[verifier::external_body]
#[verifier::reject_recursive_types(T)]
#[verifier::reject_recursive_types(A)]
pub struct ExTable<T, A: allocator_api2::alloc::Allocator>(HashTable<T, A>);

#[verifier::external_type_specification]
#[verifier::external_body]
pub struct ExHashAllocation(hashbrown::TryReserveError);

} // verus!
