use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use rectangle_decomposition::optimal::{DenseLabels64, QuadLeaf64, SparseOptimalScratch64};

#[path = "../test_support/corpus.rs"]
mod corpus;

use corpus::Case;

fn dense_labels(leaves: &[QuadLeaf64]) -> DenseLabels64 {
    let mut labels = DenseLabels64::new();
    for leaf in leaves {
        let x = usize::from(leaf.u);
        let y = usize::from(leaf.v);
        let side = 1 << leaf.lod;
        for row in &mut labels.rows_mut()[y..y + side] {
            row[x..x + side].fill(leaf.value.get());
        }
    }
    labels
}

fn decomposition(c: &mut Criterion) {
    let mut group = c.benchmark_group("decomposition");
    let mut scratch = SparseOptimalScratch64::new();
    for case in corpus::CASES {
        match case {
            // 稠密入口分别覆盖单矩形基线、最大输出量和带孔区域分解。
            Case::Solid | Case::Checkerboard | Case::HolesOneNinth => {
                let labels = dense_labels(&case.leaves().expect("valid corpus"));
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
            }
            // 混合尺寸的叶节点覆盖稀疏入口特有的 LOD 处理。
            Case::MixedLod => {
                let leaves = case.leaves().expect("valid corpus");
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
            _ => {}
        }
    }
    group.finish();
}

criterion_group!(benches, decomposition);
criterion_main!(benches);
