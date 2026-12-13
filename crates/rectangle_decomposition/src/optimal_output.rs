//! 借用同一扫描器，直接交付调用方持有的固定容量输出。
use super::{MAX_RECTANGLES, SparseQuadError, scan::RectScan};
use crate::optimal::fixed::FixedVec;
use crate::optimal::types::Rectangle;
use vstd::prelude::verus;
#[cfg(verus_only)]
use vstd::prelude::*;

verus! {

/// 将完整扫描直接追加到已清空的 AoS；清空和预留仍由原调用位置负责。
#[inline(always)]
pub(super) fn write_aos(
    scanner: &mut RectScan<'_>,
    output: &mut FixedVec<Rectangle, MAX_RECTANGLES>,
) -> (result: Result<usize, SparseQuadError>)
    requires
        old(scanner).valid(),
        old(scanner).emitted() == Seq::empty(),
        old(output).valid(),
        old(output)@ == Seq::empty(),
    ensures
        result is Ok,
        result->Ok_0 == final(output)@.len(),
        final(output).valid(),
        final(output)@ == old(scanner).expected(),
        final(scanner).valid(),
        final(scanner).emitted() == old(scanner).expected(),
        final(scanner).rows == old(scanner).rows,
        final(scanner).vertical@ == old(scanner).vertical@,
{
    let count = scanner.write_all(output)?;
    proof {
        FixedVec::establish(&*output);
    }
    Ok(count)
}

pub(super) open spec fn writing(
    scanner: &RectScan<'_>,
    target: &FixedVec<Rectangle, MAX_RECTANGLES>,
) -> bool {
    scanner.valid() && target.valid() && target@ == scanner.emitted()
}

pub(super) proof fn capacity(scanner: &RectScan<'_>, stored: nat)
    requires
        scanner.valid(),
        scanner.emitted().len() == stored + 1,
    ensures
        stored < 4096,
        scanner.emitted().len() <= scanner.expected().len() <= 4096,
{
    super::scan::proof::valid_prefix(scanner);
}

} // verus!
#[cfg(verus_only)]
mod negative_checks {
    use super::*;

    verus! {

#[cfg(reject_output_aos_count)]
fn reject_output_aos_count(
    scanner: &mut RectScan<'_>,
    output: &mut FixedVec<Rectangle, MAX_RECTANGLES>,
)
    requires
        old(scanner).valid(),
        old(scanner).emitted() == Seq::empty(),
        old(output).valid(),
        old(output)@ == Seq::empty(),
{
    let result = super::write_aos(scanner, output);
    assert(result is Ok);
    assert(result->Ok_0 != output@.len());
}

} // verus!
}
