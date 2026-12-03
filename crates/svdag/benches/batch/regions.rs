use super::path;
use criterion::{BatchSize, Criterion, Throughput};
use std::hint::black_box;
use svdag::{BuiltRegion, Dag, DagOwners, DenseRegion, LocalBuilder, LocalTree, UniformFill};

const COUNT: usize = 16;
const VOLUME: usize = 16 * 16 * 16;

fn check(dag: &Dag<'_>, expected: impl Fn(usize, usize) -> u32) {
    for block in 0..COUNT {
        for cell in 0..VOLUME {
            let p = path((block * VOLUME + cell) as u64);
            assert_eq!(dag.value_at(dag.root(), p).unwrap(), expected(block, cell));
        }
    }
}

fn build(builder: &mut LocalBuilder, trees: &mut [LocalTree; COUNT], inputs: &[Vec<u32>]) {
    for (tree, values) in trees.iter_mut().zip(inputs) {
        builder.build(tree, 4, values).unwrap();
    }
}

fn import(dag: &mut Dag<'_>, trees: &[LocalTree; COUNT]) {
    let regions: [_; COUNT] = std::array::from_fn(|i| BuiltRegion {
        path: path((i * VOLUME) as u64),
        tree: &trees[i],
    });
    dag.set_built_regions(dag.root(), &regions).unwrap();
}

pub(super) fn bench(c: &mut Criterion) {
    let mut group = c.benchmark_group("svdag/regions");
    group.throughput(Throughput::Elements((COUNT * VOLUME) as u64));
    let mut builder = LocalBuilder::new();
    let mut trees = std::array::from_fn(|_| LocalTree::new());
    let inputs: Vec<Vec<_>> = (0..COUNT)
        .map(|block| {
            // 前八块共享同一地形，后八块各有不同高度和地表材料。
            let variant = block.saturating_sub(7) as u32;
            (0..VOLUME)
                .map(|i| {
                    let (x, y, z) = path(i as u64).decode();
                    let height = 3 + (x * 3 + z * 5 + variant) % 11;
                    match y.cmp(&height) {
                        std::cmp::Ordering::Less => 1,
                        std::cmp::Ordering::Equal => 2 + variant,
                        std::cmp::Ordering::Greater => 0,
                    }
                })
                .collect()
        })
        .collect();
    let dense: [_; COUNT] = std::array::from_fn(|i| DenseRegion {
        path: path((i * VOLUME) as u64),
        lod: 4,
        values: &inputs[i],
    });
    let fills: [_; COUNT] = std::array::from_fn(|i| UniformFill {
        path: path((i * VOLUME) as u64),
        lod: 4,
        data: i as u32 + 1,
    });
    build(&mut builder, &mut trees, &inputs);
    DagOwners::scope(|mut owner| {
        let mut dag = owner.create().unwrap();
        dag.fill_uniform(dag.root(), &fills).unwrap();
        check(&dag, |i, _| fills[i].data);
        dag.set_dense_regions(dag.root(), &dense).unwrap();
        check(&dag, |i, j| inputs[i][j]);
        let mut imported = owner.create().unwrap();
        import(&mut imported, &trees);
        check(&imported, |i, j| inputs[i][j]);

        group.bench_function("uniform", |b| {
            b.iter_batched_ref(
                || owner.create().unwrap(),
                |dag| dag.fill_uniform(dag.root(), black_box(&fills)).unwrap(),
                BatchSize::PerIteration,
            )
        });
        group.bench_function("terrain_dense", |b| {
            b.iter_batched_ref(
                || owner.create().unwrap(),
                |dag| {
                    dag.set_dense_regions(dag.root(), black_box(&dense))
                        .unwrap()
                },
                BatchSize::PerIteration,
            )
        });
        group.bench_function("terrain_import", |b| {
            b.iter_batched_ref(
                || owner.create().unwrap(),
                |dag| import(dag, black_box(&trees)),
                BatchSize::PerIteration,
            )
        });
        group.bench_function("terrain_build_and_import", |b| {
            b.iter_batched_ref(
                || owner.create().unwrap(),
                |dag| {
                    build(&mut builder, &mut trees, black_box(&inputs));
                    import(dag, &trees);
                },
                BatchSize::PerIteration,
            )
        });
    });
}
