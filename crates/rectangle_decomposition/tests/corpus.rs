#[path = "../test_support/corpus.rs"]
mod corpus;

use corpus::{CASES, Case, dense_labels};
use rectangle_decomposition::{DenseLabels64, PackedRectangles64, SparseOptimalScratch64};
use test_case::test_case;

#[test_case(Case::Solid)]
#[test_case(Case::Stripes)]
#[test_case(Case::Checkerboard)]
#[test_case(Case::Sparse)]
#[test_case(Case::Dense)]
#[test_case(Case::Holes)]
#[test_case(Case::HolesOneNinth)]
#[test_case(Case::MaxChords)]
#[test_case(Case::ManyLabels)]
#[test_case(Case::MixedLod)]
fn preserves_labeled_coverage(case: Case) -> Result<(), Box<dyn std::error::Error>> {
    let leaves = case.leaves()?;
    let mut scratch = SparseOptimalScratch64::new();
    let mut actual = DenseLabels64::new();
    for rect in scratch.decompose_borrowed(&leaves)? {
        assert_ne!(rect.value, 0);
        assert!(rect.x.start < rect.x.end && rect.y.start < rect.y.end);
        for y in rect.y.start..rect.y.end {
            for x in rect.x.start..rect.x.end {
                let cell = &mut actual.rows_mut()[usize::from(y)][usize::from(x)];
                assert_eq!(*cell, 0, "overlapping rectangles");
                *cell = rect.value;
            }
        }
    }
    assert_eq!(actual, dense_labels(&leaves));
    Ok(())
}

#[test]
fn all_six_outputs_agree_after_input_reordering() -> Result<(), Box<dyn std::error::Error>> {
    let mut scratch = SparseOptimalScratch64::new();
    let mut packed = PackedRectangles64::new();
    for case in CASES {
        let mut leaves = case.leaves()?;
        let expected = scratch.decompose_borrowed(&leaves)?.to_vec();
        leaves.reverse();
        assert_eq!(scratch.decompose_borrowed(&leaves)?, expected);
        let labels = dense_labels(&leaves);
        assert_eq!(scratch.decompose_labels_borrowed(&labels)?, expected);
        scratch.decompose_packed(&leaves, &mut packed)?;
        assert!(packed.iter().eq(expected.iter().copied()));
        scratch.decompose_labels_packed(&labels, &mut packed)?;
        assert!(packed.iter().eq(expected.iter().copied()));
        let mut actual = Vec::new();
        scratch.decompose_into(&leaves, |r| {
            actual.push(r);
            Ok(())
        })?;
        assert_eq!(actual, expected);
        actual.clear();
        scratch.decompose_labels_into(&labels, |r| {
            actual.push(r);
            Ok(())
        })?;
        assert_eq!(actual, expected);
    }
    Ok(())
}

#[test]
fn one_ninth_holes_remove_455_cells() -> Result<(), String> {
    let leaves = Case::HolesOneNinth.leaves()?;
    assert_eq!(leaves.len(), 4096 - 455);
    assert!(
        leaves
            .iter()
            .all(|leaf| leaf.lod == 0 && leaf.value.get() == 1)
    );
    Ok(())
}

#[test]
fn reused_scratch_preserves_corpus_counts() -> Result<(), Box<dyn std::error::Error>> {
    let mut scratch = SparseOptimalScratch64::new();
    // 检查跨输入复用与回归数量，不检测分配次数。
    for case in CASES.into_iter().chain(CASES.into_iter().rev()) {
        let leaves = case.leaves()?;
        let rectangles = scratch.decompose_borrowed(&leaves)?;
        assert_eq!(rectangles.len(), case.count(), "{}", case.name());
    }
    Ok(())
}
