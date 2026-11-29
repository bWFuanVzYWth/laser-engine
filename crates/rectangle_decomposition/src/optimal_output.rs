//! 借用同一扫描器，直接交付调用方持有的固定容量输出。
use super::{MAX_RECTANGLES, SparseQuadError, scan::RectScan};
use crate::optimal::fixed::FixedVec;
use crate::optimal::types::{PackedRectangles64, Rectangle};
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
        final(scanner).horizontal@ == old(scanner).horizontal@,
        final(scanner).vertical@ == old(scanner).vertical@,
{
    let count = scanner.write_all(output)?;
    proof {
        FixedVec::establish(&*output);
    }
    Ok(count)
}

/// 直接交付同一序列到 packed bounds／labels，不经过 AoS 数组。
#[inline(always)]
pub(super) fn write_packed(scanner: &mut RectScan<'_>, output: &mut PackedRectangles64) -> (result:
    Result<usize, SparseQuadError>)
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
        final(scanner).horizontal@ == old(scanner).horizontal@,
        final(scanner).vertical@ == old(scanner).vertical@,
{
    let count = scanner.write_all(output)?;
    proof {
        PackedRectangles64::establish(&*output);
    }
    Ok(count)
}

/// 连续扫描直接提交到原输出所有者；只在这两种表示间静态分派。
pub(super) trait Rectangles {
    spec fn rectangles(&self) -> Seq<Rectangle>;

    fn len(&self) -> (result: usize)
        ensures
            result == self.rectangles().len(),
            result <= 4096,
    ;

    fn append(&mut self, rectangle: Rectangle) -> (result: Result<(), SparseQuadError>)
        requires
            old(self).rectangles().len() < 4096,
        ensures
            result is Ok,
            final(self).rectangles() == old(self).rectangles().push(rectangle),
    ;
}

impl Rectangles for FixedVec<Rectangle, MAX_RECTANGLES> {
    open spec fn rectangles(&self) -> Seq<Rectangle> {
        self@
    }

    #[inline(always)]
    fn len(&self) -> usize {
        proof {
            FixedVec::establish(self);
        }
        FixedVec::len(self)
    }

    #[inline(always)]
    fn append(&mut self, rectangle: Rectangle) -> Result<(), SparseQuadError> {
        proof {
            FixedVec::establish(&*self);
        }
        FixedVec::push(self, rectangle);
        Ok(())
    }
}

impl Rectangles for PackedRectangles64 {
    open spec fn rectangles(&self) -> Seq<Rectangle> {
        self@
    }

    #[inline(always)]
    fn len(&self) -> usize {
        PackedRectangles64::len(self)
    }

    #[inline(always)]
    fn append(&mut self, rectangle: Rectangle) -> Result<(), SparseQuadError> {
        proof {
            PackedRectangles64::establish(&*self);
        }
        PackedRectangles64::push(self, rectangle)
    }
}

pub(super) open spec fn writing<T: Rectangles>(scanner: &RectScan<'_>, target: &T) -> bool {
    scanner.valid() && target.rectangles() == scanner.emitted()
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

#[cfg(reject_output_packed_value)]
fn reject_output_packed_value(scanner: &mut RectScan<'_>, output: &mut PackedRectangles64)
    requires
        old(scanner).valid(),
        old(scanner).emitted() == Seq::empty(),
        old(scanner).expected().len() > 0,
        old(output).valid(),
        old(output)@ == Seq::empty(),
{
    let ghost first = scanner.expected()[0];
    let result = super::write_packed(scanner, output);
    assert(result is Ok);
    assert(output@[0] != first);
}

} // verus!
}
