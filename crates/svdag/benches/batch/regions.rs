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

/// 以独立的坐标到材料函数校验输出，计时只包含复用缓冲区上的解码。
pub(super) fn decode(c: &mut Criterion) {
    let mut group = c.benchmark_group("svdag/decode");
    for (name, lod) in [("dense", 6), ("terrain", 6), ("odd", 5), ("uniform", 6)] {
        let side = 1usize << lod;
        let base = if lod == 5 { 32 } else { 0 };
        let origin = svdag::ZOrder20x3::encode(base, 0, base).unwrap();
        let material = |x: u32, y: u32, z: u32| match name {
            "uniform" => u32::MAX,
            "terrain" => u32::from(y < 16 + (x + z) % 21),
            _ => x + 64 * (y + 64 * z),
        };
        let values: Vec<_> = (0..side.pow(3))
            .map(|i| {
                let (x, y, z) = path(i as u64).decode();
                material(x, y, z)
            })
            .collect();
        DagOwners::scope(|mut owner| {
            let mut dag = owner.create().unwrap();
            let root = dag.root();
            dag.set_dense_regions(
                root,
                &[DenseRegion {
                    path: origin,
                    lod,
                    values: &values,
                }],
            )
            .unwrap();
            let mut volume = vec![0; side.pow(3)];
            dag.decode_region(root, origin, lod, &mut volume).unwrap();
            for (i, &v) in volume.iter().enumerate() {
                assert_eq!(
                    v,
                    material(
                        (i % side) as u32,
                        (i / side % side) as u32,
                        (i / side / side) as u32
                    )
                );
            }
            group.throughput(Throughput::Elements(volume.len() as u64));
            group.bench_function(format!("{name}/volume"), |b| {
                b.iter(|| {
                    dag.decode_region(root, origin, lod, black_box(&mut volume))
                        .unwrap()
                })
            });
            let mut plane = vec![0; side * side];
            let depth = side / 2 + 1;
            for axis in 0..3 {
                dag.decode_plane(root, origin, lod, axis, depth, &mut plane)
                    .unwrap();
                for (i, &v) in plane.iter().enumerate() {
                    let mut coords = [depth as u32, (i % side) as u32, (i / side) as u32];
                    coords.rotate_right(axis as usize);
                    assert_eq!(v, material(coords[0], coords[1], coords[2]));
                }
            }
            group.throughput(Throughput::Elements((3 * plane.len()) as u64));
            group.bench_function(format!("{name}/planes"), |b| {
                b.iter(|| {
                    for axis in 0..3 {
                        dag.decode_plane(root, origin, lod, axis, depth, black_box(&mut plane))
                            .unwrap()
                    }
                })
            });
        });
    }
}
