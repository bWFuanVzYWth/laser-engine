//! 通过公开规划入口与独立的逐点覆盖、全排序和最短路径比较。
use chunk_manager::{Bounds, Budget, Change, Chunk, Config, Plan, State, Target, plan};
use std::collections::{BTreeSet, VecDeque};

fn next(
    state: &mut State<()>,
    target: Target,
    budget: Budget,
    output: &mut Plan,
) -> (usize, Vec<Change>) {
    plan(state, target, budget, output).unwrap();
    let count = output.builds.requests().len();
    let mut patches = Vec::new();
    assert!(output.coverage.cancellations().is_empty());
    for build in output.builds.requests() {
        state.complete(build.ticket, ()).unwrap();
    }
    for patch in output.coverage.patches() {
        state.publish(patch.token, 0).unwrap();
        patches.push(patch.change);
    }
    output.clear();
    while state.take_retired(0).is_some() {}
    (count, patches)
}

#[test]
fn full_two_level_refinement_waits_for_actual_presentation() {
    let cfg = Config::new(3, 4)
        .unwrap()
        .with_bounds(Some(Bounds::new([0; 3], [4; 3]).unwrap()));
    let target = Target::new([0; 3]).unwrap();
    let mut s = State::new(cfg);
    let budget = Budget { requests: 128 };
    let mut out = Plan::with_capacity(128, 128);
    assert_eq!(next(&mut s, target, budget, &mut out), (1, vec![]));
    assert_eq!(
        next(&mut s, target, budget, &mut out).1,
        [Change::Activate(Chunk::new([0; 3], 2))]
    );
    for (lod, leaves) in [(2, 1), (1, 8)] {
        for _ in 0..3 {
            assert_eq!(next(&mut s, target, budget, &mut out), (0, vec![]));
        }
        assert!(s.visible().all(|(_, c, _)| c.lod == lod));
        s.presented();
        assert_eq!(next(&mut s, target, budget, &mut out), (leaves * 8, vec![]));
        let (builds, patches) = next(&mut s, target, budget, &mut out);
        assert_eq!((builds, patches.len()), (0, leaves));
        assert!(
            patches
                .into_iter()
                .all(|p| matches!(p,Change::Split{parent,..} if parent.lod==lod))
        );
    }
    assert_eq!(s.visible().count(), 64);
    // 同一路径上的反向两次合并也必须隔一次呈现。
    let far = Target::new([23, 0, 0]).unwrap();
    assert!(cfg.contains_root(Chunk::new([0; 3], 2), far));
    assert!(!cfg.should_split(Chunk::new([0; 3], 2), far));
    s.presented();
    assert_eq!(next(&mut s, far, budget, &mut out).0, 9);
    assert_eq!(next(&mut s, far, budget, &mut out).1.len(), 8);
    assert_eq!(next(&mut s, far, budget, &mut out), (0, vec![]));
    s.presented();
    assert!(
        matches!(next(&mut s,far,budget,&mut out).1.as_slice(),[Change::Merge{ parent,.. }] if parent.lod==2)
    );
}

#[test]
fn moving_camera_and_edits_agree_with_global_sort_for_every_issued_item() {
    let cfg = Config::new(1, 16)
        .unwrap()
        .with_bounds(Some(Bounds::new([-4; 3], [4; 3]).unwrap()));
    let mut s = State::new(cfg);
    let mut unseen: BTreeSet<_> = (-4..4)
        .flat_map(|x| (-4..4).flat_map(move |y| (-4..4).map(move |z| Chunk::new([x, y, z], 0))))
        .collect();
    let mut ready = BTreeSet::new();
    let mut dirty = BTreeSet::new();
    let mut replacement = BTreeSet::new();
    let mut out = Plan::with_capacity(8, 6);
    for frame in 0..400 {
        let eye = Target::new([frame % 7 - 3, 2 - frame % 5, frame % 3 - 1]).unwrap();
        let budget = Budget {
            requests: 1 + frame as usize % 8,
        };
        s.presented();
        if frame == 40 {
            for (h, c) in s.visible().map(|(h, c, _)| (h, c)).collect::<Vec<_>>() {
                s.invalidate(h).unwrap();
                dirty.insert(c);
            }
        }
        plan(&mut s, eye, budget, &mut out).unwrap();
        assert!(out.coverage.cancellations().is_empty());
        let mut completed = Vec::new();
        let mut refreshed = Vec::new();
        let nearest = |a: &BTreeSet<Chunk>, b: &BTreeSet<Chunk>| {
            a.iter()
                .chain(b)
                .min_by_key(|c| (cfg.distance2(**c, eye), **c))
                .copied()
        };
        assert_eq!(
            out.builds.requests().len(),
            budget.requests.min(unseen.len() + dirty.len())
        );
        for build in out.builds.requests() {
            let c = nearest(&unseen, &dirty).unwrap();
            assert_eq!(build.chunk, c);
            if unseen.remove(&c) {
                completed.push(c);
            } else {
                assert!(dirty.remove(&c));
                refreshed.push(c);
            }
            s.complete(build.ticket, ()).unwrap();
        }
        assert_eq!(
            out.coverage.patches().len(),
            ready.len() + replacement.len()
        );
        for patch in out.coverage.patches() {
            let c = nearest(&ready, &replacement).unwrap();
            if ready.remove(&c) {
                assert_eq!(patch.change, Change::Activate(c));
            } else {
                assert!(replacement.remove(&c));
                assert_eq!(patch.change, Change::Replace(c));
            }
            s.publish(patch.token, 0).unwrap();
        }
        ready.extend(completed);
        replacement.extend(refreshed);
        out.clear();
        while s.take_retired(0).is_some() {}
        if unseen.is_empty() && dirty.is_empty() && ready.is_empty() && replacement.is_empty() {
            assert!(frame > 40);
            assert_eq!(s.visible().count(), 512);
            return;
        }
    }
    panic!("did not converge");
}

// 从每一种完整 cut 出发，独立枚举合法的直接家族交换。低八位为子分支，位 8 为根分支。
#[test]
fn breadth_first_search_matches_the_family_lower_bound_for_all_depth_two_cuts() {
    for start in std::iter::once(0usize).chain(256..512) {
        let mut distance = [usize::MAX; 512];
        distance[start] = 0;
        let mut q = VecDeque::from([start]);
        while let Some(x) = q.pop_front() {
            for bit in 0..9 {
                if bit == 8 && x != 0 && x != 256 || bit < 8 && x == 0 {
                    continue;
                }
                let y = x ^ (1 << bit);
                if distance[y] == usize::MAX {
                    distance[y] = distance[x] + 1;
                    q.push_back(y);
                }
            }
        }
        for goal in std::iter::once(0).chain(256..512) {
            assert_eq!(distance[goal], (goal ^ start).count_ones() as usize);
        }
    }
}

#[test]
fn outside_family_only_removes_leaves_even_with_a_ready_parent() {
    let cfg = Config::new(2, 4)
        .unwrap()
        .with_bounds(Some(Bounds::new([0; 3], [2; 3]).unwrap()));
    let near = Target::new([0; 3]).unwrap();
    let coarse = Target::new([12, 0, 0]).unwrap();
    let outside = Target::new([1024, 0, 0]).unwrap();
    let budget = Budget { requests: 16 };
    let mut state = State::new(cfg);
    let mut out = Plan::with_capacity(16, 16);
    for _ in 0..16 {
        state.presented();
        next(&mut state, near, budget, &mut out);
        if state.visible().count() == 8 {
            break;
        }
    }
    let mut leaves: BTreeSet<_> = state.visible().map(|(_, chunk, _)| chunk).collect();
    assert_eq!(leaves.len(), 8);
    state.presented();
    // 合并需要的父资源刚完成，尚未准备 Merge，此时整棵家族退出需求域。
    assert_eq!(next(&mut state, coarse, budget, &mut out), (1, vec![]));
    plan(&mut state, outside, Budget::default(), &mut out).unwrap();
    assert!(out.builds.requests().is_empty() && out.coverage.cancellations().is_empty());
    let (held, rest) = out.coverage.patches().split_first().unwrap();
    let held = *held;
    let Change::Remove(held_leaf) = held.change else {
        panic!("expected removal")
    };
    assert!(leaves.remove(&held_leaf));
    assert_eq!(rest.len(), 7);
    for patch in rest {
        let Change::Remove(leaf) = patch.change else {
            panic!("expected removal")
        };
        assert!(leaves.remove(&leaf));
    }
    state.prepare_publication(rest, 0).unwrap().commit();
    out.clear();
    assert_eq!(
        next(&mut state, outside, Budget::default(), &mut out),
        (0, vec![])
    );
    assert!(leaves.is_empty());
    assert_eq!(state.visible().count(), 1);

    state.reject_patch(held.token).unwrap();
    assert_eq!(
        next(&mut state, outside, budget, &mut out),
        (0, vec![Change::Remove(held_leaf)])
    );
    assert_eq!(state.visible().count(), 0);
    assert!(!plan(&mut state, outside, budget, &mut out).unwrap().pending);
}

#[test]
fn reentry_keeps_required_children_while_parent_is_detached() {
    let cfg = Config::new(2, 4)
        .unwrap()
        .with_bounds(Some(Bounds::new([0; 3], [2; 3]).unwrap()));
    let near = Target::new([0; 3]).unwrap();
    let far = Target::new([1024, 0, 0]).unwrap();
    let budget = Budget { requests: 8 };
    let mut state = State::new(cfg);
    let mut out = Plan::with_capacity(8, 1);
    next(&mut state, near, budget, &mut out);
    next(&mut state, near, budget, &mut out);
    state.presented();
    plan(&mut state, near, budget, &mut out).unwrap();
    let children = out.builds.requests().to_vec();
    assert_eq!(children.len(), 8);
    out.clear();

    // 目标切换后尚未开始扫描，宿主先移除父叶。四个子 ticket 在重新进入前完成。
    chunk_manager::plan_until(
        &mut state,
        far,
        Budget::default(),
        std::time::Instant::now(),
        &mut out,
    )
    .unwrap();
    let root = Chunk::new([0; 3], 1);
    let removal = state.prepare_remove(state.find(root).unwrap()).unwrap();
    state.publish(removal.token, 0).unwrap();
    for child in &children[..4] {
        state.complete(child.ticket, ()).unwrap();
    }
    assert_eq!(next(&mut state, near, budget, &mut out), (1, vec![]));
    assert_eq!(
        next(&mut state, near, budget, &mut out),
        (0, vec![Change::Activate(root)])
    );
    for child in &children[4..] {
        state.complete(child.ticket, ()).unwrap();
    }
    state.presented();
    let (builds, patches) = next(&mut state, near, budget, &mut out);
    assert_eq!(builds, 0);
    assert!(matches!(patches.as_slice(),[Change::Split{parent,..}] if *parent==root));
    assert_eq!(state.visible().count(), 8);
}
