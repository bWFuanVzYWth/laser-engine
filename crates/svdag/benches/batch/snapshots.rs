use super::path;
use criterion::Criterion;
use std::{
    hint::black_box,
    time::{Duration, Instant},
};
use svdag::{DagOwners, NodeDiff, NodeMask, NodeValues, SetCell};

fn pattern(start: u64, value: u32) -> Vec<SetCell> {
    (0..64)
        .map(|i| SetCell {
            path: path(start + i),
            data: value + i as u32,
        })
        .collect()
}

pub(super) fn bench(c: &mut Criterion) {
    let mut group = c.benchmark_group("svdag/snapshot");
    let original = pattern(0, 100);
    let edited = pattern(0, 200);
    for (label, count, reuse) in [
        ("small", 1024, false),
        ("large", 16384, false),
        ("large_reuse", 16384, true),
    ] {
        DagOwners::scope(|mut owner| {
            let mut dag = owner.create().unwrap();
            let root = dag.root();
            let empty = dag.fork_root(root).unwrap();
            let background: Vec<_> = (0..count)
                .map(|i| SetCell {
                    path: path((1 << 50) + ((i as u64 / 16) << 12) + i as u64 % 16),
                    data: 1000 + i,
                })
                .collect();
            dag.set_cells(root, &background).unwrap();
            dag.set_cells(root, &pattern(64, if reuse { 200 } else { 300 }))
                .unwrap();
            dag.set_cells(root, &original).unwrap();
            let before = dag.fork_root(root).unwrap();
            dag.set_cells(root, &edited).unwrap();
            for (old, new) in original.iter().zip(&edited) {
                assert_eq!(dag.value_at(before, old.path).unwrap(), old.data);
                assert_eq!(dag.value_at(root, new.path).unwrap(), new.data);
            }
            let mut diff = NodeDiff::new();
            let old_nodes = diff.between(&dag, empty, before).unwrap().to_vec();
            let new_nodes: Vec<_> = diff
                .between(&dag, empty, root)
                .unwrap()
                .iter()
                .copied()
                .filter(|n| old_nodes.binary_search(n).is_err())
                .collect();
            assert_eq!(diff.between(&dag, before, root).unwrap(), new_nodes);
            eprintln!(
                "snapshot {label}: old_nodes={} upload_nodes={} payload_bytes={}",
                old_nodes.len(),
                new_nodes.len(),
                new_nodes.len() * (size_of::<NodeValues>() + size_of::<NodeMask>())
            );
            group.bench_function(format!("{label}/diff"), |b| {
                b.iter(|| {
                    black_box(diff.between(&dag, before, root).unwrap());
                })
            });
            dag.release_root(before).unwrap();
            dag.release_root(empty).unwrap();
            // 单独计写入和最后一个旧快照的释放，每次都恢复相同内容。
            for measure_edit in [true, false] {
                let phase = if measure_edit { "edit" } else { "release" };
                group.bench_function(format!("{label}/{phase}"), |b| {
                    b.iter_custom(|iters| {
                        let mut elapsed = Duration::ZERO;
                        for _ in 0..iters {
                            dag.set_cells(root, &original).unwrap();
                            let old = dag.fork_root(root).unwrap();
                            let start = Instant::now();
                            dag.set_cells(root, black_box(&edited)).unwrap();
                            let split = Instant::now();
                            dag.release_root(old).unwrap();
                            elapsed += if measure_edit {
                                split - start
                            } else {
                                split.elapsed()
                            };
                        }
                        elapsed
                    })
                });
            }
        });
    }
}
