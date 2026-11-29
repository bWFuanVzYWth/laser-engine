//! 按匹配选择顺序投影切线，不分配额外缓冲。
#[cfg(verus_only)]
use super::selection_proof;
use super::{Cut, SparseQuadError, ValuedChord};
use crate::optimal::matching::ChordBuffer;
use vstd::prelude::verus;
#[cfg(verus_only)]
use vstd::prelude::*;

verus! {

pub(super) fn fill_cuts<const VERTICAL: bool>(
    chords: &[ValuedChord],
    indices: &[u16],
    output: &mut ChordBuffer<Cut<VERTICAL>>,
) -> (result: Result<(), SparseQuadError>)
    requires
        crate::optimal::matching::proof::valid_indices(indices@, chords@.len()),
        indices@.len() <= 1953,
        old(output).valid(),
        old(output)@.len() == 0,
    ensures
        result is Ok,
        final(output).valid(),
        final(output)@ == selection_proof::projected::<VERTICAL>(chords@, indices@),
{
    let mut next = 0;
    while next < indices.len()
        invariant
            next <= indices@.len(),
            indices@.len() <= 1953,
            crate::optimal::matching::proof::valid_indices(indices@, chords@.len()),
            output.valid(),
            output@ == selection_proof::projected::<VERTICAL>(chords@, indices@.take(next as int)),
        decreases indices@.len() - next,
    {
        let index = usize::from(crate::optimal::copy(indices, next));
        let Some(item) = chords.get(index) else {
            return Err(SparseQuadError::CapacityOverflow);
        };
        let chord = item.chord;
        let cut = if VERTICAL {
            Cut { line: chord.x1, start: chord.y1, end: chord.y2 }
        } else {
            Cut { line: chord.y1, start: chord.x1, end: chord.x2 }
        };
        proof {
            selection_proof::project_step(
                indices@,
                next as int,
                |i: u16| selection_proof::cut::<VERTICAL>(chords@[i as int]),
            );
        }
        output.push(cut);
        next += 1;
    }
    proof {
        assert(indices@.take(indices@.len() as int) =~= indices@);
    }
    Ok(())
}

} // verus!
