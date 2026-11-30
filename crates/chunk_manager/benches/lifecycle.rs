//! 构建请求立即交回单位资源；计时覆盖管理器的规划、完成、发布与退役。
use std::hint::black_box;
mod scenarios;

use chunk_manager::{Bounds, Budget, Chunk, Config, Plan, State, Target, plan};
use criterion::{BatchSize, Criterion, criterion_group, criterion_main};

const BUDGET: Budget = Budget { requests: 8 };

struct World {
    state: State<()>,
    batch: Plan,
}

impl World {
    fn new(config: Config) -> Self {
        Self {
            state: State::new(config),
            batch: Plan::with_capacity(BUDGET.requests, 0),
        }
    }

    fn consume(&mut self) {
        for build in self.batch.builds.requests() {
            self.state.complete(build.ticket, ()).unwrap();
        }
        for patch in self.batch.coverage.patches() {
            self.state.publish(patch.token, 0).unwrap();
        }
        self.batch.clear();
        while self.state.take_retired(0).is_some() {}
    }

    fn settle(&mut self, target: Target) -> usize {
        let mut requests = 0;
        for _ in 0..10_000 {
            self.state.presented();
            let stats = plan(&mut self.state, target, BUDGET, &mut self.batch).unwrap();
            requests += stats.requests;
            self.consume();
            if !stats.pending {
                return requests;
            }
        }
        panic!("benchmark target did not converge");
    }
}

fn lifecycle(c: &mut Criterion) {
    let origin = Target::new([0; 3]).unwrap();
    let adjacent = Target::new([1, 0, 0]).unwrap();
    let lod = Config::new(2, 4).unwrap();
    let mut group = c.benchmark_group("chunk_manager");

    group.bench_function("cold_lod_convergence", |b| {
        b.iter_batched_ref(
            || World::new(lod),
            |world| world.settle(black_box(origin)),
            BatchSize::PerIteration,
        );
    });

    let mut world = World::new(lod);
    assert!(world.settle(origin) > 0);
    let idle = plan(&mut world.state, origin, BUDGET, &mut world.batch).unwrap();
    assert!(!idle.pending && idle.visits == 0 && world.batch.is_empty());
    group.bench_function("stationary_plan", |b| {
        b.iter(|| {
            plan(
                &mut world.state,
                black_box(origin),
                BUDGET,
                &mut world.batch,
            )
            .unwrap()
        });
    });

    assert!(world.settle(adjacent) > 0);
    assert!(world.settle(origin) > 0);
    let mut targets = [adjacent, origin].into_iter().cycle();
    group.bench_function("lod_boundary_step", |b| {
        b.iter(|| world.settle(black_box(targets.next().unwrap())));
    });

    let mut deep = World::new(Config::new(6, 4).unwrap());
    for (case, x) in [
        ("overlapping_two_cell_step", -1),
        ("disjoint_teleport", 1280),
    ] {
        let other = Target::new([x, 0, 0]).unwrap();
        deep.settle(adjacent);
        let mut targets = [other, adjacent].into_iter().cycle();
        group.bench_function(case, |b| {
            b.iter(|| deep.settle(black_box(targets.next().unwrap())));
        });
    }

    // 先按坐标固定样本，槽分配顺序变化时仍编辑同样的 256 个叶。
    world.settle(origin);
    let mut leaves: Vec<_> = world
        .state
        .visible()
        .filter(|(_, chunk, _)| chunk.lod == 0)
        .map(|(handle, chunk, _)| (chunk.coord, handle))
        .collect();
    leaves.sort_unstable_by_key(|&(coord, _)| coord);
    let edits: Vec<_> = (0..256).map(|i| leaves[i * leaves.len() / 256].1).collect();
    group.bench_function("scattered_leaf_edits", |b| {
        b.iter(|| {
            for &handle in &edits {
                world.state.invalidate(handle).unwrap();
            }
            world.settle(origin)
        })
    });

    group.bench_function("reedit_in_flight", |b| {
        b.iter(|| {
            let handle = edits[0];
            world.state.invalidate(handle).unwrap();
            plan(&mut world.state, origin, BUDGET, &mut world.batch).unwrap();
            let old = world.batch.builds.requests()[0];
            world.batch.clear();
            world.state.invalidate(handle).unwrap();
            plan(&mut world.state, origin, BUDGET, &mut world.batch).unwrap();
            assert_eq!(world.batch.coverage.cancellations(), &[old]);
            for build in world.batch.builds.requests() {
                world.state.complete(build.ticket, ()).unwrap();
            }
            world.batch.clear();
            world.settle(origin)
        })
    });

    let mut family =
        World::new(lod.with_bounds(Some(Bounds::new([10, 0, 0], [12, 2, 2]).unwrap())));
    family.settle(adjacent);
    let children: [_; 8] = std::array::from_fn(|octant| {
        Chunk::new(
            [
                10 + (octant & 1) as i64,
                ((octant >> 1) & 1) as i64,
                (octant >> 2) as i64,
            ],
            0,
        )
    });
    group.bench_function("dirty_family_merge_and_split", |b| {
        b.iter(|| {
            for child in children {
                let handle = family.state.find(child).unwrap();
                family.state.invalidate(handle).unwrap();
            }
            family.settle(origin);
            let parent = family.state.find(Chunk::new([5, 0, 0], 1)).unwrap();
            family.state.invalidate(parent).unwrap();
            family.settle(adjacent)
        })
    });

    // 两个 8³ 窗口只相差一层；每次应恰好引入 64 个新块。
    let base = Config::new(1, 16).unwrap();
    let windows = [
        Bounds::new([0, 0, 0], [8, 8, 8]).unwrap(),
        Bounds::new([1, 0, 0], [9, 8, 8]).unwrap(),
    ]
    .map(|bounds| base.with_bounds(Some(bounds)));
    let mut window = World::new(windows[0]);
    assert_eq!(window.settle(origin), 512);
    for config in [windows[1], windows[0]] {
        window.state.reconfigure(config).unwrap();
        assert_eq!(window.settle(origin), 64);
    }
    let mut configs = [windows[1], windows[0]].into_iter().cycle();
    group.bench_function("lod0_window_slide", |b| {
        b.iter(|| {
            window
                .state
                .reconfigure(black_box(configs.next().unwrap()))
                .unwrap();
            window.settle(origin)
        });
    });
    // 固定目标域，使这批测量只包含相机移动时的积压重排和一次预算内的选择。
    let fixed = Config::new(1, 16)
        .unwrap()
        .with_bounds(Some(Bounds::new([-8; 3], [8; 3]).unwrap()));
    let mut moving = World::new(fixed);
    moving.settle(origin);
    let mut leaves: Vec<_> = moving.state.visible().map(|(h, c, _)| (c, h)).collect();
    leaves.sort_unstable_by_key(|&(c, _)| c);
    for backlog in [32, 512] {
        for limit in [1, 8] {
            let budget = Budget { requests: limit };
            group.bench_function(format!("moving_sparse_{backlog}_take_{limit}"), |b| {
                let mut flip = false;
                b.iter_custom(|iterations| {
                    let mut elapsed = std::time::Duration::ZERO;
                    for _ in 0..iterations {
                        for i in 0..backlog {
                            moving
                                .state
                                .invalidate(leaves[i * leaves.len() / backlog].1)
                                .unwrap();
                        }
                        let target = if flip { origin } else { adjacent };
                        flip = !flip;
                        let start = std::time::Instant::now();
                        let stats =
                            plan(&mut moving.state, target, budget, &mut moving.batch).unwrap();
                        elapsed += start.elapsed();
                        assert_eq!(stats.requests, limit);
                        moving.consume();
                        moving.settle(target);
                    }
                    elapsed
                });
            });
        }
    }
    group.finish();
}

criterion_group!(
    benches,
    lifecycle,
    scenarios::moving_sparse,
    scenarios::sliced_teleport
);
criterion_main!(benches);
