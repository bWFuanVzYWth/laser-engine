//! 通过公共接口验证预算规划、异步完成与覆盖发布。

use std::collections::{HashSet, VecDeque};

use chunk_manager::{
    Bounds, Budget, Build, Change, Chunk, Config, CursorStep, Plan, RootCursor, State, StateError,
    Stats, Target, plan,
};

#[derive(Debug)]
struct Resource(Chunk);

struct Host {
    state: State<Resource>,
    output: Plan,
    builds: VecDeque<Build>,
    retired: Vec<Chunk>,
    budget: Budget,
    completed_per_frame: usize,
    frame: u64,
}

impl Host {
    fn new(config: Config) -> Self {
        Self {
            state: State::new(config),
            output: Plan::with_capacity(8, 4),
            builds: VecDeque::new(),
            retired: Vec::new(),
            budget: Budget {
                requests: 8,
                switches: 4,
            },
            completed_per_frame: 8,
            frame: 0,
        }
    }

    fn plan(&mut self, target: Target) -> Stats {
        plan(&mut self.state, target, self.budget, &mut self.output).unwrap()
    }

    fn complete_requests(&mut self, target: Target) {
        self.plan(target);
        for build in self.output.requests() {
            self.state
                .complete(build.ticket, Resource(build.chunk))
                .unwrap();
        }
    }

    fn tick(&mut self, target: Target) -> Stats {
        self.frame += 1;
        let stats = self.plan(target);
        assert!(stats.requests <= self.budget.requests);
        assert!(stats.switches <= self.budget.switches);
        self.builds.extend(self.output.requests().iter().copied());
        for _ in 0..self.completed_per_frame {
            let Some(build) = self.builds.pop_front() else {
                break;
            };
            if let Err(rejected) = self.state.complete(build.ticket, Resource(build.chunk)) {
                assert_eq!(rejected.error, StateError::StaleTicket);
            }
        }
        for patch in self.output.switches() {
            self.state.publish(patch.token, self.frame).unwrap();
        }
        self.output.clear();
        for _ in 0..16 {
            let Some(resource) = self.state.take_retired(self.frame) else {
                break;
            };
            self.retired.push(resource.0);
        }
        stats
    }

    fn settle(&mut self, target: Target) {
        for _ in 0..30_000 {
            let stats = self.tick(target);
            if self.frame.is_multiple_of(64) {
                assert_no_overlap(&self.state);
            }
            if !stats.pending && self.builds.is_empty() {
                assert_eq!(visible(&self.state), desired(*self.state.config(), target));
                assert_no_overlap(&self.state);
                return;
            }
        }
        panic!(
            "目标未收敛: slots={}, requests={}, patches={}",
            self.state.len(),
            self.state.pending_requests(),
            self.state.pending_patches()
        );
    }
}

fn visible(state: &State<Resource>) -> HashSet<Chunk> {
    state
        .visible()
        .map(|(_, chunk, resource)| {
            assert_eq!(chunk, resource.0);
            chunk
        })
        .collect()
}

fn assert_no_overlap(state: &State<Resource>) {
    let chunks = visible(state);
    for chunk in &chunks {
        let mut parent = *chunk;
        while parent.lod < state.config().max_lod() {
            parent.lod += 1;
            parent.coord = parent.coord.map(|value| value.div_euclid(2));
            assert!(
                !chunks.contains(&parent),
                "父子覆盖重叠: {parent:?} / {chunk:?}"
            );
        }
    }
}

fn desired(config: Config, target: Target) -> HashSet<Chunk> {
    let mut roots = RootCursor::new(config, target);
    let mut stack = Vec::new();
    loop {
        match roots.advance() {
            CursorStep::Item(chunk) => stack.push(chunk),
            CursorStep::Progress => {}
            CursorStep::Done => break,
        }
    }
    let mut leaves = HashSet::new();
    while let Some(chunk) = stack.pop() {
        if config.should_split(chunk, target) {
            for octant in 0..8 {
                stack.push(Chunk::new(
                    std::array::from_fn(|axis| {
                        chunk.coord[axis] * 2 + ((octant >> axis) & 1) as i64
                    }),
                    chunk.lod - 1,
                ));
            }
        } else {
            leaves.insert(chunk);
        }
    }
    leaves
}

#[test]
fn dirty_parent_gives_planned_children_the_build_budget() {
    for (requests, complete_immediately) in [(8, true), (3, true), (8, false)] {
        let bounds = Bounds::new([10, 0, 0], [12, 2, 2]).unwrap();
        let mut host = Host::new(Config::new(2, 4).unwrap().with_bounds(Some(bounds)));
        let coarse = Target::new([0; 3]).unwrap();
        let fine = Target::new([1, 0, 0]).unwrap();
        host.settle(coarse);
        let parent = host.state.visible().next().unwrap().0;
        host.state.invalidate(parent).unwrap();
        host.budget.requests = 0;
        assert!(host.tick(fine).pending);
        assert_eq!(host.state.len(), 1);
        host.budget.requests = requests;

        let mut children = 0;
        for _ in 0..16 {
            host.plan(fine);
            for build in host.output.requests() {
                if build.chunk.lod != 0 {
                    assert!(!complete_immediately, "接替子节点已按时完成");
                    assert_eq!(host.state.find(build.chunk), Some(parent));
                    assert!(host.state.is_visible(parent));
                    break;
                }
                children += 1;
                if complete_immediately {
                    host.state
                        .complete(build.ticket, Resource(build.chunk))
                        .unwrap();
                }
            }
            if !complete_immediately
                && host
                    .output
                    .requests()
                    .iter()
                    .any(|build| build.chunk.lod == 1)
            {
                break;
            }
            if complete_immediately && children == 8 {
                host.output.clear();
                host.budget.requests = 0;
                assert_eq!(host.plan(fine).switches, 1);
                assert!(matches!(
                    host.output.switches()[0].change,
                    Change::Split { .. }
                ));
                break;
            }
            assert!(host.output.switches().is_empty());
            host.output.clear();
        }
        if complete_immediately {
            assert_eq!(children, 8);
        } else {
            assert!(
                host.output
                    .requests()
                    .iter()
                    .any(|build| build.chunk.lod == 1)
            );
        }
    }
}

#[test]
fn scattered_leaf_refreshes_stay_within_each_plan_budget() {
    let target = Target::new([0; 3]).unwrap();
    let mut host = Host::new(Config::new(2, 4).unwrap());
    host.settle(target);
    let mut leaves: Vec<_> = host
        .state
        .visible()
        .filter(|(_, chunk, _)| chunk.lod == 0)
        .map(|(handle, chunk, _)| (chunk.coord, handle))
        .collect();
    leaves.sort_unstable_by_key(|&(coord, _)| coord);
    for index in 0..256 {
        host.state
            .invalidate(leaves[index * leaves.len() / 256].1)
            .unwrap();
    }
    let requests = host.budget.requests;
    host.budget.requests = 0;
    let blocked = host.tick(target);
    assert!(blocked.pending);
    assert_eq!(blocked.visits, 0);
    host.budget.requests = requests;
    let mut builds = 0;
    let mut patches = 0;
    for _ in 0..100 {
        let stats = host.tick(target);
        assert!(stats.visits <= 32, "访问峰值 {}", stats.visits);
        builds += stats.requests;
        patches += stats.switches;
        if !stats.pending {
            assert_eq!((builds, patches), (256, 256));
            return;
        }
    }
    panic!("散点刷新未收敛");
}

#[test]
fn fixed_budget_reaches_a_complete_nonoverlapping_cut() {
    let mut host = Host::new(Config::new(2, 4).unwrap());
    host.completed_per_frame = 3;
    host.settle(Target::new([-3, 2, 5]).unwrap());
}

#[test]
fn interrupted_movement_eventually_matches_the_latest_target() {
    let mut host = Host::new(Config::new(3, 4).unwrap());
    host.completed_per_frame = 2;
    for step in 0..120_i64 {
        host.tick(Target::new([step, step / 3, -step / 5]).unwrap());
    }
    host.completed_per_frame = 8;
    host.settle(Target::new([120, 40, -24]).unwrap());
}

#[test]
fn teleport_reclaims_old_visible_resources_without_rebuilding_them() {
    let mut host = Host::new(Config::new(2, 4).unwrap());
    host.settle(Target::new([0; 3]).unwrap());
    let old = visible(&host.state);
    host.retired.clear();
    host.settle(Target::new([512, -512, 256]).unwrap());
    assert!(old.iter().all(|chunk| host.state.find(*chunk).is_none()));
    let retired: HashSet<_> = host.retired.into_iter().collect();
    assert!(old.is_subset(&retired));
}

#[test]
fn rejecting_a_patch_keeps_its_resources_for_retry() {
    let mut host = Host::new(Config::new(1, 4).unwrap());
    host.budget.switches = 1;
    let target = Target::new([0; 3]).unwrap();
    let patch = (0..1_000)
        .find_map(|_| {
            host.complete_requests(target);
            let patch = host.output.switches().first().copied();
            if patch.is_none() {
                host.output.clear();
            }
            patch
        })
        .expect("应发现根的启用");
    let Change::Activate(chunk) = patch.change else {
        panic!("初始化应先启用根")
    };
    let before = visible(&host.state);
    host.state.reject_patch(patch.token).unwrap();
    host.output.clear();
    assert_eq!(visible(&host.state), before);
    assert!(
        host.state
            .resource(host.state.find(chunk).unwrap())
            .is_some()
    );
    host.settle(target);
}

#[test]
fn returning_target_rejects_stale_removal() {
    let mut host = Host::new(Config::new(1, 4).unwrap());
    let original = Target::new([0; 3]).unwrap();
    host.settle(original);
    let previous = visible(&host.state);
    host.budget.switches = 1;
    let away = Target::new([1_000; 3]).unwrap();
    let patch = (0..2_000)
        .find_map(|_| {
            host.complete_requests(away);
            let removal = match host.output.switches().first().copied() {
                Some(patch) if matches!(patch.change, Change::Remove(_)) => Some(patch),
                Some(patch) => {
                    host.state.publish(patch.token, host.frame).unwrap();
                    None
                }
                None => None,
            };
            host.output.clear();
            removal
        })
        .expect("应发现旧根移除变化");
    plan(
        &mut host.state,
        original,
        Budget::default(),
        &mut host.output,
    )
    .unwrap();
    assert_eq!(
        host.state.publish(patch.token, host.frame),
        Err(StateError::Transition)
    );
    assert!(previous.is_subset(&visible(&host.state)));
    assert_eq!(host.state.pending_patches(), 1);
    host.state.reject_patch(patch.token).unwrap();
    host.settle(original);
}

#[test]
fn radius_and_bounds_reconfigure_without_replacing_the_state() {
    let config = Config::new(2, 4).unwrap();
    let mut host = Host::new(config);
    let target = Target::new([0; 3]).unwrap();
    host.settle(target);
    let old = visible(&host.state);
    let bytes = host.state.reserved_bytes();
    host.state.set_radius(5).unwrap();
    host.settle(target);
    assert_ne!(visible(&host.state), old);
    let grown_bytes = host.state.reserved_bytes();
    assert!(grown_bytes >= bytes);
    let config = host
        .state
        .config()
        .with_bounds(Some(Bounds::new([0; 3], [2; 3]).unwrap()));
    host.state.reconfigure(config).unwrap();
    host.settle(target);
    assert_eq!(host.state.reserved_bytes(), grown_bytes);
}

#[test]
fn repeated_edit_cancels_the_old_refresh_within_the_output_budget() {
    let config = Config::new(1, 4)
        .unwrap()
        .with_bounds(Some(Bounds::new([0; 3], [1; 3]).unwrap()));
    let mut state = State::new(config);
    let mut output = Plan::with_capacity(1, 1);
    let target = Target::new([0; 3]).unwrap();
    let budget = Budget {
        requests: 1,
        switches: 1,
    };
    for _ in 0..1_000 {
        let stats = plan(&mut state, target, budget, &mut output).unwrap();
        for build in output.requests() {
            state.complete(build.ticket, 1).unwrap();
        }
        for patch in output.switches() {
            state.publish(patch.token, 0).unwrap();
        }
        output.clear();
        if !stats.pending {
            break;
        }
    }
    let handle = state.find(Chunk::new([0; 3], 0)).unwrap();
    state.invalidate(handle).unwrap();
    plan(&mut state, target, budget, &mut output).unwrap();
    let old = output.requests()[0];
    output.clear();
    state.invalidate(handle).unwrap();
    let stats = plan(&mut state, target, budget, &mut output).unwrap();
    assert_eq!(stats.cancellations, 1);
    assert_eq!(output.cancellations(), &[old.ticket]);
    let next = output.requests()[0];
    output.clear();
    assert_ne!(old.ticket, next.ticket);
    assert_eq!(state.complete(old.ticket, 9).unwrap_err().resource, 9);
    assert_eq!(state.resource(handle), Some(&1));
    state.complete(next.ticket, 10).unwrap();
    plan(&mut state, target, budget, &mut output).unwrap();
    let patch = output.switches()[0];
    assert_eq!(patch.change, Change::Replace(Chunk::new([0; 3], 0)));
    state.publish(patch.token, 5).unwrap();
    assert_eq!(state.resource(handle), Some(&10));
    assert_eq!(state.take_retired(4), None);
    assert_eq!(state.take_retired(5), Some(1));
}

#[test]
fn zero_output_budget_discovers_regions_then_sleeps_until_output_is_available() {
    let config = Config::new(1, 4)
        .unwrap()
        .with_bounds(Some(Bounds::new([-1; 3], [2; 3]).unwrap()));
    let target = Target::new([0; 3]).unwrap();
    let mut state = State::<()>::new(config);
    let mut output = Plan::with_capacity(1, 1);
    let first = plan(&mut state, target, Budget::default(), &mut output).unwrap();
    assert!(first.visits > 1);
    assert_eq!(state.len(), 27);
    assert!(output.is_empty());
    assert_eq!(
        plan(&mut state, target, Budget::default(), &mut output)
            .unwrap()
            .visits,
        0
    );
    let budget = Budget {
        requests: 1,
        switches: 1,
    };
    let resumed = plan(&mut state, target, budget, &mut output).unwrap();
    assert_eq!(resumed.requests, 1);
}

#[test]
fn zero_request_budget_defers_child_slots_until_builds_resume() {
    let config = Config::new(2, 4)
        .unwrap()
        .with_bounds(Some(Bounds::new([0; 3], [2; 3]).unwrap()));
    let target = Target::new([0; 3]).unwrap();
    let mut host = Host::new(config);
    host.complete_requests(target);
    assert_eq!(host.output.requests().len(), 1);
    host.output.clear();

    host.budget = Budget {
        requests: 0,
        switches: 1,
    };
    host.tick(target);
    assert_eq!(host.state.visible().count(), 1);
    assert!(host.tick(target).pending);
    assert_eq!(host.state.len(), 1);
    assert_eq!(host.tick(target).visits, 0);

    host.budget.requests = 1;
    host.settle(target);
    assert_eq!(host.state.visible().count(), 8);
}

#[test]
fn repeated_teleports_drain_old_regions_before_loading_destinations() {
    let config = Config::new(1, 4)
        .unwrap()
        .with_bounds(Some(Bounds::new([-10000, 0, 0], [10000, 1, 1]).unwrap()));
    let mut host = Host::new(config);
    host.settle(Target::new([0; 3]).unwrap());
    let initial = host.state.visible().count();
    assert!(initial > 2);
    host.budget = Budget {
        requests: 8,
        switches: 1,
    };
    for frame in 1..initial {
        let target = Target::new([(frame * 64) as i64, 0, 0]).unwrap();
        host.plan(target);
        assert!(host.output.requests().is_empty());
        let [patch] = host.output.switches() else {
            panic!("expected a single removal")
        };
        assert!(matches!(patch.change, Change::Remove(_)));
        host.state.publish(patch.token, frame as u64).unwrap();
        assert!(host.state.take_retired(frame as u64).is_some());
        host.output.clear();
        assert_eq!(host.state.visible().count(), initial - frame);
    }
    host.settle(Target::new([2000, 0, 0]).unwrap());
}
