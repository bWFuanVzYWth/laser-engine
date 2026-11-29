//! 借用同一扫描器，直接交付调用方持有的固定容量输出。

use super::{MAX_RECTANGLES, SparseQuadError, scan::RectScan};
use crate::optimal::fixed::FixedVec;
use crate::optimal::types::{PackedRectangles64, Rectangle};
use proof::Model;
#[cfg(verus_only)]
use vstd::prelude::*;
#[cfg(not(verus_only))]
use vstd::view::View;

/// 将完整扫描直接追加到已清空的 AoS；清空和预留仍由原调用位置负责。
#[cfg_attr(verus_only, verus_verify)]
#[cfg_attr(verus_only, verus_spec(result =>
    requires old(scanner).valid(), old(scanner).emitted() == Seq::empty(),
        old(output).valid(), old(output)@ == Seq::empty(),
    ensures result is Ok, result->Ok_0 == final(output)@.len(), final(output).valid(),
        final(output)@ == old(scanner).expected(), final(scanner).valid(),
        final(scanner).emitted() == old(scanner).expected(),
        final(scanner).rows == old(scanner).rows,
        final(scanner).horizontal@ == old(scanner).horizontal@, final(scanner).vertical@ == old(scanner).vertical@,
))]
#[inline(always)]
pub(super) fn write_aos(
    scanner: &mut RectScan<'_>,
    output: &mut FixedVec<Rectangle, MAX_RECTANGLES>,
) -> Result<usize, SparseQuadError> {
    let count = scanner.write_all(output)?;
    #[cfg(verus_only)]
    proof! { FixedVec::establish(&*output); }
    Ok(count)
}

/// 直接交付同一序列到 packed bounds／labels，不经过 AoS 数组。
#[cfg_attr(verus_only, verus_verify)]
#[cfg_attr(verus_only, verus_spec(result =>
    requires old(scanner).valid(), old(scanner).emitted() == Seq::empty(), old(output).valid(), old(output)@ == Seq::empty(),
    ensures result is Ok, result->Ok_0 == final(output)@.len(), final(output).valid(),
        final(output)@ == old(scanner).expected(), final(scanner).valid(),
        final(scanner).emitted() == old(scanner).expected(),
        final(scanner).rows == old(scanner).rows,
        final(scanner).horizontal@ == old(scanner).horizontal@, final(scanner).vertical@ == old(scanner).vertical@,
))]
#[inline(always)]
pub(super) fn write_packed(
    scanner: &mut RectScan<'_>,
    output: &mut PackedRectangles64,
) -> Result<usize, SparseQuadError> {
    let count = scanner.write_all(output)?;
    #[cfg(verus_only)]
    proof! { PackedRectangles64::establish(&*output); }
    Ok(count)
}

/// 连续扫描直接提交到原输出所有者；只在这两种表示间静态分派。
#[cfg_attr(verus_only, verus_verify)]
pub(super) trait Rectangles: View<V = Model> {
    #[cfg_attr(verus_only, verus_spec(result =>
        ensures result == self@.len(), result <= 4096,
    ))]
    fn len(&self) -> usize;
    #[cfg_attr(verus_only, verus_spec(result =>
        requires old(self)@.len() < 4096,
        ensures result is Ok, final(self)@ == old(self)@.push(rectangle),
    ))]
    fn append(&mut self, rectangle: Rectangle) -> Result<(), SparseQuadError>;
}

#[cfg_attr(verus_only, verus_verify)]
impl Rectangles for FixedVec<Rectangle, MAX_RECTANGLES> {
    #[inline(always)]
    fn len(&self) -> usize {
        #[cfg(verus_only)]
        proof! { FixedVec::establish(self); }
        FixedVec::len(self)
    }
    #[inline(always)]
    fn append(&mut self, rectangle: Rectangle) -> Result<(), SparseQuadError> {
        #[cfg(verus_only)]
        proof! { FixedVec::establish(&*self); }
        FixedVec::push(self, rectangle);
        Ok(())
    }
}

#[cfg_attr(verus_only, verus_verify)]
impl Rectangles for PackedRectangles64 {
    #[inline(always)]
    fn len(&self) -> usize {
        PackedRectangles64::len(self)
    }
    #[inline(always)]
    fn append(&mut self, rectangle: Rectangle) -> Result<(), SparseQuadError> {
        #[cfg(verus_only)]
        proof! { PackedRectangles64::establish(&*self); }
        PackedRectangles64::push(self, rectangle)
    }
}

pub(super) mod proof {
    //! 真实 scanner 的规范前缀与固定输出容量之间的短连接。

    #[cfg(verus_only)]
    use super::super::scan::proof as scan;
    use super::{FixedVec, MAX_RECTANGLES, PackedRectangles64, Rectangle};
    #[cfg(verus_only)]
    use super::{RectScan, Rectangles};
    use vstd::prelude::*;

    /// 普通构建只保留 View 的擦除关联类型。
    #[cfg(not(verus_only))]
    pub(in crate::optimal::sparse) type Model = ();
    #[cfg(verus_only)]
    pub(in crate::optimal::sparse) type Model = Seq<Rectangle>;

    #[cfg(not(verus_only))]
    impl View for FixedVec<Rectangle, MAX_RECTANGLES> {
        type V = Model;
    }
    #[cfg(not(verus_only))]
    impl View for PackedRectangles64 {
        type V = Model;
    }

    #[cfg(verus_only)]
    verus! {

    pub(in crate::optimal::sparse) open spec fn writing<T: Rectangles>(scanner: &RectScan<'_>, target: &T) -> bool {
        scanner.valid() && target@ == scanner.emitted()
    }

    pub(in crate::optimal::sparse) proof fn prefix(scanner: &RectScan<'_>)
        requires scanner.valid(),
        ensures scanner.emitted().len() <= scanner.expected().len() <= 4096,
            scanner.expected().take(scanner.emitted().len() as int) == scanner.emitted(),
    {
        scan::valid_prefix(scanner);
    }

    pub(in crate::optimal::sparse) proof fn capacity(scanner: &RectScan<'_>, stored: nat)
        requires scanner.valid(), scanner.emitted().len() == stored + 1,
        ensures stored < 4096, scanner.emitted().len() <= scanner.expected().len() <= 4096,
    {
        scan::valid_prefix(scanner);
    }

    #[cfg(reject_output_aos_count)]
    fn reject_output_aos_count(scanner: &mut RectScan<'_>, output: &mut FixedVec<Rectangle, MAX_RECTANGLES>)
        requires old(scanner).valid(), old(scanner).emitted() == Seq::empty(), old(output).valid(), old(output)@ == Seq::empty(),
    {
        let result = super::write_aos(scanner, output);
        assert(result is Ok);
        assert(result->Ok_0 != output@.len());
    }

    #[cfg(reject_output_packed_value)]
    fn reject_output_packed_value(scanner: &mut RectScan<'_>, output: &mut PackedRectangles64)
        requires old(scanner).valid(), old(scanner).emitted() == Seq::empty(), old(scanner).expected().len() > 0,
            old(output).valid(), old(output)@ == Seq::empty(),
    {
        let ghost first = scanner.expected()[0];
        let result = super::write_packed(scanner, output);
        assert(result is Ok);
        assert(output@[0] != first);
    }

    }
}
