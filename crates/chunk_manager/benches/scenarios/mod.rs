use super::{BUDGET, World};
use chunk_manager::{Bounds, Budget, Chunk, Config, Target, plan, plan_until};
use criterion::Criterion;
use std::time::{Duration, Instant};

pub(super) fn moving_sparse(c: &mut Criterion) {
    let mut group = c.benchmark_group("chunk_manager/moving_sparse");
    // 薄层横跨 32 个 64³ 页。两个相机的球均包含整个窗口，移动只改变候选优先级。
    let bounds = Bounds::new([-1024, 0, 0], [1024, 8, 1]).unwrap();
    let config = Config::new(1, 1028).unwrap().with_bounds(Some(bounds));
    let cameras = [0, 1].map(|x| Target::new([x, 0, 0]).unwrap());
    let mut world = World::new(config);
    world.settle(cameras[0]);
    for (layout, spread) in [("1_page_x512", false), ("32_pages_x16", true)] {
        let chunks: Vec<_> = (0..512)
            .map(|i| {
                let coord = if spread {
                    [-1024 + (i / 16) * 64 + 4 * (i % 16), i % 8, 0]
                } else {
                    [i / 8, i % 8, 0]
                };
                Chunk::new(coord, 0)
            })
            .collect();
        let handles: Vec<_> = chunks
            .iter()
            .map(|&chunk| world.state.find(chunk).unwrap())
            .collect();
        let sorted = cameras.map(|target| {
            let mut expected = chunks.clone();
            expected.sort_unstable_by_key(|&chunk| (config.distance2(chunk, target), chunk.coord));
            expected
        });
        for (stage, first) in [("first", true), ("next_8", false)] {
            world.settle(cameras[0]);
            let mut side = 0;
            group.bench_function(format!("{layout}/{stage}"), |b| {
                b.iter_custom(|iters| {
                    let mut elapsed = Duration::ZERO;
                    for _ in 0..iters {
                        for &h in &handles {
                            world.state.invalidate(h).unwrap();
                        }
                        side ^= 1;
                        let target = cameras[side];
                        let start = Instant::now();
                        plan(
                            &mut world.state,
                            target,
                            Budget { requests: 1 },
                            &mut world.batch,
                        )
                        .unwrap();
                        let first_time = start.elapsed();
                        let &[build] = world.batch.builds.requests() else {
                            panic!("expected one request")
                        };
                        assert_eq!(build.chunk, sorted[side][0]);
                        // 首项保持在途，使下一次查询只消费同一积压集合。
                        world.batch.clear();
                        let start = Instant::now();
                        plan(
                            &mut world.state,
                            target,
                            Budget { requests: 8 },
                            &mut world.batch,
                        )
                        .unwrap();
                        let next_time = start.elapsed();
                        elapsed += if first { first_time } else { next_time };
                        assert!(
                            world
                                .batch
                                .builds
                                .requests()
                                .iter()
                                .map(|b| b.chunk)
                                .eq(sorted[side][1..9].iter().copied())
                        );
                        world.state.complete(build.ticket, ()).unwrap();
                        world.consume();
                        world.settle(target);
                    }
                    elapsed
                })
            });
        }
    }
}

fn coverage(world: &World) -> Vec<Chunk> {
    let mut leaves: Vec<_> = world.state.visible().map(|(_, c, _)| c).collect();
    leaves.sort_unstable_by_key(|c| (c.lod, c.coord));
    leaves
}

pub(super) fn sliced_teleport(c: &mut Criterion) {
    let config = Config::new(6, 4).unwrap();
    let cameras = [1, 1280].map(|x| Target::new([x, 0, 0]).unwrap());
    let mut world = World::new(config);
    let expected = cameras.map(|target| {
        world.settle(target);
        coverage(&world)
    });
    let mut side = 1;
    let mut samples = Vec::with_capacity(8192);
    let mut first_calls = Vec::new();
    let mut all_times = Vec::new();
    c.bench_function("chunk_manager/disjoint_teleport_1ms", |b| {
        b.iter_custom(|iters| {
            let mut elapsed = Duration::ZERO;
            for _ in 0..iters {
                side ^= 1;
                samples.clear();
                let mut first_output = None;
                let start = Instant::now();
                loop {
                    world.state.presented();
                    let call = Instant::now();
                    let stats = plan_until(
                        &mut world.state,
                        cameras[side],
                        BUDGET,
                        call + Duration::from_millis(1),
                        &mut world.batch,
                    )
                    .unwrap();
                    samples.push(call.elapsed());
                    if !world.batch.is_empty() {
                        first_output.get_or_insert(samples.len());
                    }
                    world.consume();
                    if !stats.pending {
                        break;
                    }
                    assert!(samples.len() < 20000, "teleport failed to converge");
                }
                elapsed += start.elapsed();
                assert_eq!(coverage(&world), expected[side]);
                first_calls.push(first_output.unwrap());
                all_times.extend_from_slice(&samples);
            }
            elapsed
        })
    });
    if !first_calls.is_empty() {
        all_times.sort_unstable();
        let p99 = (99 * all_times.len()).div_ceil(100) - 1;
        eprintln!(
            "teleport: runs={} calls={} first_output_calls={}..{} plan_p99={:?} plan_max={:?}",
            first_calls.len(),
            all_times.len(),
            first_calls.iter().min().unwrap(),
            first_calls.iter().max().unwrap(),
            all_times[p99],
            all_times.last().unwrap()
        );
    }
}
