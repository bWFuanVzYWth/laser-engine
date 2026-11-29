#[path = "../test_support/corpus.rs"]
mod corpus;

use rectangle_decomposition::optimal::{QuadLeaf64, Rectangle};

pub fn verify(leaves: &[QuadLeaf64], rectangles: &[Rectangle]) -> Result<(), String> {
    let mut expected = [0_u16; 4096];
    for leaf in leaves {
        let edge = 1_u8 << leaf.lod;
        paint(
            &mut expected,
            leaf.u..leaf.u + edge,
            leaf.v..leaf.v + edge,
            leaf.value.get(),
        )?;
    }
    let mut actual = [0_u16; 4096];
    for rect in rectangles {
        paint(&mut actual, rect.x.into(), rect.y.into(), rect.value)?;
    }
    if actual != expected {
        return Err("coverage or labels changed".into());
    }
    Ok(())
}

fn paint(
    cells: &mut [u16; 4096],
    x: std::ops::Range<u8>,
    y: std::ops::Range<u8>,
    value: u16,
) -> Result<(), String> {
    if x.is_empty() || y.is_empty() || x.end > 64 || y.end > 64 || value == 0 {
        return Err("invalid rectangle".into());
    }
    for v in y {
        for u in x.clone() {
            let cell = cells
                .get_mut(usize::from(v) * 64 + usize::from(u))
                .ok_or("pixel outside grid")?;
            if *cell != 0 {
                return Err("overlapping rectangles".into());
            }
            *cell = value;
        }
    }
    Ok(())
}

#[cfg(test)]
mod corpus_tests {
    use test_case::test_case;

    use super::corpus::{CASES, Case};
    use super::verify;
    use rectangle_decomposition::optimal::SparseOptimalScratch64;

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
    fn preserves_labeled_coverage(case: Case) -> Result<(), String> {
        let leaves = case.leaves()?;
        let mut scratch = Box::new(SparseOptimalScratch64::new());
        let rectangles = scratch
            .decompose_borrowed(&leaves)
            .map_err(|error| format!("{error:?}"))?;
        verify(&leaves, rectangles)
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
    fn reused_scratch_preserves_corpus_counts() -> Result<(), String> {
        let mut scratch = Box::new(SparseOptimalScratch64::new());
        // 检查跨输入复用与回归数量，不检测分配次数。
        for case in CASES.into_iter().chain(CASES.into_iter().rev()) {
            let leaves = case.leaves()?;
            let rectangles = scratch
                .decompose_borrowed(&leaves)
                .map_err(|error| format!("{error:?}"))?;
            if rectangles.len() != case.count() {
                return Err(format!("{} count changed", case.name()));
            }
        }
        Ok(())
    }
}
