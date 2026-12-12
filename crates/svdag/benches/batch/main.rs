//! 固定 Morton 输入与输出缓冲。计时前验证布局和内容，批写在两个非零版本间交替。
mod regions;
mod snapshots;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use std::hint::black_box;
use svdag::{DagOwners, SetCell, ZOrder20x3};

fn path(code: u64) -> ZOrder20x3 {
    ZOrder20x3::from_value(code).unwrap()
}

fn points(scattered: bool) -> Vec<SetCell> {
    let mut cells: Vec<_> = (0..4096u64)
        .map(|i| {
            // 奇数乘数在指定二次幂范围内生成不重复的位置。分散组与局部页互不相交。
            let code = if scattered {
                (1 << 59) | (i.wrapping_mul(0x3779_b97f_4a7c_15d3) & ((1 << 59) - 1))
            } else {
                (i * 40503) & ((1 << 18) - 1)
            };
            SetCell {
                path: path(code),
                data: 1 + (i % 23) as u32,
            }
        })
        .collect();
    cells.sort_unstable_by_key(|c| c.path.value());
    cells
}

fn point_batches(c: &mut Criterion) {
    let layouts = [("page", points(false)), ("spread", points(true))];
    let mut writes = c.benchmark_group("svdag/set_cells");
    writes.throughput(Throughput::Elements(4096));
    for (layout, first) in &layouts {
        let second: Vec<_> = first
            .iter()
            .map(|c| SetCell {
                path: c.path,
                data: c.data + 32,
            })
            .collect();
        for batch in [1, 64, 4096] {
            writes.bench_function(format!("{layout}/{batch}"), |b| {
                DagOwners::scope(|mut owner| {
                    let mut dag = owner.create().unwrap();
                    let root = dag.root();
                    for edits in [first, &second] {
                        for chunk in edits.chunks(batch) {
                            dag.set_cells(root, chunk).unwrap();
                        }
                        for cell in edits {
                            assert_eq!(dag.value_at(root, cell.path).unwrap(), cell.data);
                        }
                    }
                    let mut versions = [first, &second].into_iter().cycle();
                    b.iter(|| {
                        for chunk in versions.next().unwrap().chunks(batch) {
                            dag.set_cells(root, black_box(chunk)).unwrap();
                        }
                    });
                })
            });
        }
    }
    writes.finish();

    DagOwners::scope(|mut owner| {
        let mut dag = owner.create().unwrap();
        let root = dag.root();
        for (_, cells) in &layouts {
            dag.set_cells(root, cells).unwrap();
        }
        let mut reads = c.benchmark_group("svdag/read");
        reads.throughput(Throughput::Elements(4096));
        for (name, cells) in &layouts {
            let paths: Vec<_> = cells.iter().map(|c| c.path).collect();
            let mut out = vec![0; paths.len()];
            dag.values_at(root, &paths, &mut out).unwrap();
            for (v, cell) in out.iter().zip(cells) {
                assert_eq!(*v, cell.data);
                assert_eq!(dag.value_at(root, cell.path).unwrap(), *v);
            }
            reads.bench_function(format!("{name}/values_at"), |b| {
                b.iter(|| {
                    dag.values_at(root, black_box(&paths), &mut out).unwrap();
                    black_box(&out);
                })
            });
            reads.bench_function(format!("{name}/value_at"), |b| {
                b.iter(|| {
                    for (&p, slot) in black_box(&paths).iter().zip(&mut out) {
                        *slot = dag.value_at(root, p).unwrap();
                    }
                    black_box(&out);
                })
            });
        }
    });
}

criterion_group!(
    benches,
    point_batches,
    regions::bench,
    regions::decode,
    snapshots::bench
);
criterion_main!(benches);
