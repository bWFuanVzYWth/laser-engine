use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use rectangle_decomposition::SparseOptimalScratch64;

#[path = "../test_support/corpus.rs"]
mod corpus;

fn decomposition(c: &mut Criterion) {
    let mut group = c.benchmark_group("decomposition");
    let mut scratch = SparseOptimalScratch64::new();
    for case in corpus::CASES {
        let mut leaves = case.leaves().expect("valid corpus");
        let labels = corpus::dense_labels(&leaves);
        group.bench_function(BenchmarkId::new("dense_labels", case.name()), |b| {
            assert_eq!(
                scratch.decompose_labels_borrowed(&labels).unwrap().len(),
                case.count()
            );
            b.iter(|| {
                black_box(
                    scratch
                        .decompose_labels_borrowed(black_box(&labels))
                        .unwrap(),
                );
            });
        });
        leaves.sort_unstable_by_key(|leaf| (leaf.u, leaf.v));
        group.bench_function(BenchmarkId::new("sparse_leaves", case.name()), |b| {
            assert_eq!(
                scratch.decompose_borrowed(&leaves).unwrap().len(),
                case.count()
            );
            b.iter(|| {
                black_box(scratch.decompose_borrowed(black_box(&leaves)).unwrap());
            });
        });
    }
    group.finish();
}

criterion_group!(benches, decomposition);
criterion_main!(benches);
