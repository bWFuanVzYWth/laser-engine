use std::{error::Error, num::NonZeroU16};

use rectangle_decomposition::{
    DenseLabels64, PackedRectangles64, QuadLeaf64, Rectangle, SparseOptimalScratch64,
    SparseQuadError,
};

// 独立像素分区 DP：首个像素必为覆盖它的矩形左上角，所有后继状态严格变小。
fn minimum_counts(side: usize) -> Vec<u8> {
    let mut counts = vec![0; 1 << (side * side)];
    for mask in 1usize..counts.len() {
        let first = mask.trailing_zeros() as usize;
        let x = first % side;
        let y = first / side;
        let mut best = u8::MAX;
        for height in 1..=side - y {
            for width in 1..=side - x {
                let mut rectangle = 0;
                for row in y..y + height {
                    rectangle |= ((1 << width) - 1) << (row * side + x);
                }
                if rectangle & mask == rectangle {
                    best = best.min(1 + counts[mask ^ rectangle]);
                }
            }
        }
        counts[mask] = best;
    }
    counts
}

fn assert_coverage(
    rectangles: impl IntoIterator<Item = Rectangle>,
    side: usize,
    labels: &[u16],
    actual: &mut [u16],
) {
    actual.fill(0);
    for rectangle in rectangles {
        assert!(rectangle.x.start < rectangle.x.end && usize::from(rectangle.x.end) <= side);
        assert!(rectangle.y.start < rectangle.y.end && usize::from(rectangle.y.end) <= side);
        assert_ne!(rectangle.value, 0);
        for y in rectangle.y.start..rectangle.y.end {
            for x in rectangle.x.start..rectangle.x.end {
                let value = &mut actual[usize::from(y) * side + usize::from(x)];
                assert_eq!(*value, 0, "矩形面积不能重叠");
                *value = rectangle.value;
            }
        }
    }
    assert_eq!(actual, labels);
}

fn leaves(labels: &DenseLabels64) -> Vec<QuadLeaf64> {
    let mut result = Vec::new();
    for (v, row) in labels.rows().iter().enumerate() {
        for (u, &label) in row.iter().enumerate() {
            if let Some(value) = NonZeroU16::new(label) {
                result.push(leaf(u as u8, v as u8, 0, value));
            }
        }
    }
    result
}

fn check_partition_minima(side: usize, colors: usize) -> Result<(), SparseQuadError> {
    let area = side * side;
    let radix = colors + 1;
    let oracle = minimum_counts(side);
    let mut labels = DenseLabels64::new();
    let mut scratch = SparseOptimalScratch64::new();
    let mut pixels = vec![0; area];
    let mut coverage = vec![0; area];
    let mut masks = vec![0; colors];
    let mut units = Vec::with_capacity(area);
    let mut expected = Vec::with_capacity(area);
    for code in 0..radix.pow(area as u32) {
        units.clear();
        let mut remaining = code;
        masks.fill(0);
        for (index, pixel) in pixels.iter_mut().enumerate() {
            *pixel = (remaining % radix) as u16;
            remaining /= radix;
            labels.rows_mut()[index / side][index % side] = *pixel;
            if let Some(value) = NonZeroU16::new(*pixel) {
                units.push(leaf((index % side) as u8, (index / side) as u8, 0, value));
                masks[usize::from(*pixel - 1)] |= 1 << index;
            }
        }
        let rectangles = scratch.decompose_labels_borrowed(&labels)?;
        let minimum = masks
            .iter()
            .map(|&mask| usize::from(oracle[mask]))
            .sum::<usize>();
        assert_eq!(rectangles.len(), minimum, "{side}×{side} 标签图 {code}");
        assert_coverage(rectangles.iter().copied(), side, &pixels, &mut coverage);
        expected.clear();
        expected.extend_from_slice(rectangles);
        assert_eq!(scratch.decompose_borrowed(&units)?, expected, "code={code}");
    }
    Ok(())
}

#[test]
fn every_binary_four_by_four_partition_has_minimum_count() -> Result<(), SparseQuadError> {
    check_partition_minima(4, 1)
}

#[test]
fn every_two_label_three_by_three_partition_matches_independent_oracle()
-> Result<(), SparseQuadError> {
    check_partition_minima(3, 2)
}

const fn leaf(u: u8, v: u8, lod: u8, value: NonZeroU16) -> QuadLeaf64 {
    QuadLeaf64 { u, v, lod, value }
}

fn labels_from_tiles(tiles: &[QuadLeaf64]) -> DenseLabels64 {
    let mut labels = DenseLabels64::new();
    for leaf in tiles {
        let side = 1 << leaf.lod;
        for row in &mut labels.rows_mut()[usize::from(leaf.v)..usize::from(leaf.v + side)] {
            row[usize::from(leaf.u)..usize::from(leaf.u + side)].fill(leaf.value.get());
        }
    }
    labels
}

#[test]
fn sparse_dyadic_leaves_keep_coverage_across_holes_and_labels() -> Result<(), SparseQuadError> {
    let input = [
        leaf(0, 0, 2, NonZeroU16::MIN),
        leaf(4, 0, 1, NonZeroU16::MIN),
        leaf(4, 4, 1, NonZeroU16::MAX),
        leaf(6, 6, 1, NonZeroU16::MAX),
    ];
    let labels = labels_from_tiles(&input);
    let expected: Vec<_> = labels.rows()[..8]
        .iter()
        .flat_map(|row| row[..8].iter().copied())
        .collect();
    let mut scratch = SparseOptimalScratch64::new();
    let mut coverage = [0; 8 * 8];
    let result = scratch.decompose_borrowed(&input)?;
    assert_coverage(result.iter().copied(), 8, &expected, &mut coverage);
    let count = result.len();
    assert_eq!(scratch.decompose_labels_borrowed(&labels)?.len(), count);
    let mut packed = PackedRectangles64::new();
    scratch.decompose_packed(&input, &mut packed)?;
    assert_coverage(packed.iter(), 8, &expected, &mut coverage);
    assert_eq!(packed.len(), count);
    Ok(())
}

#[test]
fn full_plane_capacity_and_empty_output_survive_scratch_reuse() -> Result<(), SparseQuadError> {
    let mut scratch = SparseOptimalScratch64::new();
    let mut packed = PackedRectangles64::new();
    let mut labels = DenseLabels64::new();
    let mut coverage = [0; 64 * 64];
    for pattern in [0, 1, 2, 3, 0] {
        for (y, row) in labels.rows_mut().iter_mut().enumerate() {
            for (x, label) in row.iter_mut().enumerate() {
                *label = match pattern {
                    0 if (x + y) % 2 == 0 => 1,
                    0 | 2 => u16::MAX,
                    1 if x % 2 == 1 || y % 2 == 1 => 1,
                    _ => 0,
                };
            }
        }
        let count = [4096, 1025, 1, 0][pattern];
        let input = leaves(&labels);
        let expected = labels.rows().as_flattened();
        assert_eq!(scratch.decompose_packed(&input, &mut packed)?, count);
        assert_coverage(packed.iter(), 64, expected, &mut coverage);
        assert_eq!(
            scratch.decompose_labels_packed(&labels, &mut packed)?,
            count
        );
        assert_coverage(packed.iter(), 64, expected, &mut coverage);
    }
    Ok(())
}

#[test]
fn invalid_sparse_input_never_reaches_sink() {
    let base = leaf(0, 0, 1, NonZeroU16::MIN);
    let unit = leaf(63, 63, 0, NonZeroU16::MIN);
    let mut scratch = SparseOptimalScratch64::new();
    for (input, expected) in [
        (vec![QuadLeaf64 { lod: 7, ..base }], "lod"),
        (vec![QuadLeaf64 { u: 1, ..base }], "alignment"),
        (vec![QuadLeaf64 { u: 64, ..base }], "bounds"),
        (vec![base, base], "overlap"),
        (vec![unit, unit], "overlap"),
        (vec![unit, QuadLeaf64 { u: 64, ..unit }], "bounds"),
        (vec![unit, QuadLeaf64 { v: 64, ..unit }], "bounds"),
    ] {
        let result = scratch.decompose_into(&input, |_| panic!("非法输入不得交付输出"));
        assert!(matches!(
            (expected, result),
            ("lod", Err(SparseQuadError::LodOutOfRange))
                | ("alignment", Err(SparseQuadError::Misaligned))
                | ("bounds", Err(SparseQuadError::OutOfBounds))
                | ("overlap", Err(SparseQuadError::Overlap))
        ));
    }
    assert_eq!(
        scratch
            .decompose_borrowed(&[base])
            .expect("失败后复用")
            .len(),
        1
    );
}

#[test]
fn sink_failure_preserves_prefix_and_allocation_source() -> Result<(), SparseQuadError> {
    let input = [
        leaf(0, 0, 0, NonZeroU16::MIN),
        leaf(2, 0, 0, NonZeroU16::MAX),
    ];
    let mut scratch = SparseOptimalScratch64::new();
    let expected = scratch.decompose_borrowed(&input)?.to_vec();
    let mut output = Vec::new();
    let result = scratch.decompose_into(&input, |rectangle| {
        if !output.is_empty() {
            Vec::<u8>::new().try_reserve(usize::MAX)?;
        }
        output.push(rectangle);
        Ok(())
    });
    let error = result.expect_err("第二个矩形触发容量错误");
    assert!(matches!(error, SparseQuadError::Allocation(_)));
    assert!(error.source().is_some());
    assert_eq!(output, expected[..1]);
    assert_eq!(scratch.decompose_borrowed(&input)?.len(), 2);
    Ok(())
}

#[test]
fn independent_workers_reuse_fixed_scratch_on_two_mib_stacks() {
    let workers = [(); 2].map(|()| {
        std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                let mut scratch = SparseOptimalScratch64::new();
                let mut labels = DenseLabels64::new();
                let mut output = PackedRectangles64::new();
                for value in [1, u16::MAX, 0, 7] {
                    for row in labels.rows_mut() {
                        row.fill(value);
                    }
                    let count = scratch
                        .decompose_labels_packed(&labels, &mut output)
                        .expect("合法切面");
                    assert_eq!(count, usize::from(value != 0));
                }
                (scratch.retained_bytes(), output.retained_bytes())
            })
            .expect("创建 worker")
    });
    for worker in workers {
        let (scratch, packed) = worker.join().expect("worker 完成");
        eprintln!("optimal 固定存储：scratch={scratch} B，packed={packed} B；worker 栈为 2 MiB");
    }
}

#[test]
fn mixed_tiles_and_units_agree_across_boundaries_and_sink_errors() -> Result<(), SparseQuadError> {
    let value = NonZeroU16::MAX;
    let tiles = [
        leaf(0, 0, 5, value),
        leaf(32, 0, 4, value),
        leaf(48, 16, 4, value),
        leaf(16, 32, 4, value),
        leaf(32, 32, 5, value),
        leaf(31, 63, 0, value),
    ];
    let labels = labels_from_tiles(&tiles);
    let units = leaves(&labels);
    let mut scratch = SparseOptimalScratch64::new();
    let expected = scratch.decompose_labels_borrowed(&labels)?.to_vec();
    assert_eq!(scratch.decompose_borrowed(&units)?, expected);
    assert_eq!(scratch.decompose_borrowed(&tiles)?, expected);
    for fail_at in 0..expected.len() {
        let mut calls = 0;
        let result = scratch.decompose_labels_into(&labels, |r| {
            assert_eq!(r, expected[calls]);
            calls += 1;
            if calls == fail_at + 1 {
                Err(SparseQuadError::Misaligned)
            } else {
                Ok(())
            }
        });
        assert!(matches!(result, Err(SparseQuadError::Misaligned)));
        assert_eq!(calls, fail_at + 1);
        assert_eq!(scratch.decompose_borrowed(&units)?, expected);
    }
    Ok(())
}

#[test]
fn overlap_after_partial_unit_input_clears_packed_output() -> Result<(), SparseQuadError> {
    let mut scratch = SparseOptimalScratch64::new();
    let mut output = PackedRectangles64::new();
    let tile = leaf(32, 32, 5, NonZeroU16::MAX);
    let unit = leaf(63, 63, 0, NonZeroU16::MIN);
    for input in [[unit, tile], [tile, unit], [unit, unit]] {
        assert_eq!(scratch.decompose_packed(&[tile], &mut output)?, 1);
        assert!(matches!(
            scratch.decompose_packed(&input, &mut output),
            Err(SparseQuadError::Overlap)
        ));
        assert!(output.is_empty());
    }
    Ok(())
}
