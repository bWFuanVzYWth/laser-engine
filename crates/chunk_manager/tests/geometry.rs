use chunk_manager::{
    Bounds, Chunk, Config, ConfigError, CursorStep, LevelDiffCursor, RootChange, RootCursor,
    RootDiffCursor, Target,
};

#[test]
fn bounds_use_half_open_intersections() {
    let bounds = Bounds::new([-1; 3], [0; 3]).unwrap();
    assert!(bounds.intersects(Chunk::new([-1; 3], 0)));
    assert!(!bounds.intersects(Chunk::new([0; 3], 0)));
    assert_eq!(Bounds::new([0; 3], [0; 3]), Err(ConfigError::Bounds));
}
use std::collections::BTreeSet;

fn target(coord: [i64; 3]) -> Target {
    Target::new(coord).unwrap()
}

fn roots(config: Config, target: Target) -> BTreeSet<Chunk> {
    let mut cursor = RootCursor::new(config, target);
    let mut output = BTreeSet::new();
    loop {
        match cursor.advance() {
            CursorStep::Progress => {}
            CursorStep::Item(chunk) => assert!(output.insert(chunk)),
            CursorStep::Done => break,
        }
    }
    output
}

#[test]
fn rejects_invalid_inputs() {
    assert_eq!(Config::new(0, 4), Err(ConfigError::LodCount));
    assert_eq!(Config::new(32, 4), Err(ConfigError::LodCount));
    assert_eq!(Config::new(1, 3), Err(ConfigError::Radius));
    assert_eq!(Target::new([i64::MIN, 0, 0]), Err(ConfigError::Coordinates));
}

#[test]
fn negative_nearest_anchor_uses_positive_ties() {
    let config = Config::new(5, 4).unwrap();
    assert_eq!(config.anchor(target([-3, -2, -1]), 1), [-1, -1, 0]);
    assert_eq!(config.anchor(target([-3, -2, -1]), 2), [-1, 0, 0]);
}

#[test]
fn unit_move_changes_at_most_one_coarse_anchor() {
    let config = Config::new(12, 4).unwrap();
    for position in -2048..2048 {
        let before = target([position, 0, 0]);
        let after = target([position + 1, 0, 0]);
        let changed = (1..config.lod_count())
            .filter(|&lod| config.anchor(before, lod) != config.anchor(after, lod))
            .count();
        assert!(changed <= 1, "{position}");
    }
}

#[test]
fn sphere_includes_tangent_boxes() {
    let config = Config::new(2, 4).unwrap();
    let target = target([0; 3]);
    assert!(config.should_split(Chunk::new([4, 0, 0], 1), target));
    assert!(config.should_split(Chunk::new([-5, 0, 0], 1), target));
    assert!(!config.should_split(Chunk::new([4, 1, 0], 1), target));
    assert!(!config.should_split(Chunk::new([0; 3], 0), target));
}

#[test]
fn distance_uses_original_target_and_saturates_extreme_boxes() {
    let config = Config::new(31, 4).unwrap();
    assert_eq!(
        config.distance2(Chunk::new([2, -1, 0], 2), target([7, -5, 2])),
        2
    );
    assert_eq!(
        config.distance2(Chunk::new([i64::MAX; 3], 30), target([0; 3])),
        u128::MAX
    );
}

#[test]
fn root_cursor_matches_independent_sphere_oracle() {
    let config = Config::new(1, 4).unwrap();
    let target = target([-2, 1, -3]);
    let mut expected = BTreeSet::new();
    for z in -10..=5 {
        for y in -7..=9 {
            for x in -10..=6 {
                let coord = [x, y, z];
                let distance: i64 = coord
                    .into_iter()
                    .zip(target.coords())
                    .map(|(cell, point)| {
                        let delta = (cell - point).max(point - cell - 1).max(0);
                        delta * delta
                    })
                    .sum();
                if distance <= 36 {
                    expected.insert(Chunk::new(coord, 0));
                }
            }
        }
    }
    assert_eq!(roots(config, target), expected);
}

#[test]
fn root_difference_matches_endpoint_sets() {
    let config = Config::new(3, 4).unwrap();
    let before = target([-7, 3, -1]);
    for after in [target([1, -5, 2]), target([8000, -6000, 0])] {
        let old = roots(config, before);
        let new = roots(config, after);
        let mut cursor = RootDiffCursor::new(config, before, after);
        let mut enters = BTreeSet::new();
        let mut exits = BTreeSet::new();
        loop {
            match cursor.advance() {
                CursorStep::Item(RootChange::Enter(chunk)) => assert!(enters.insert(chunk)),
                CursorStep::Item(RootChange::Exit(chunk)) => assert!(exits.insert(chunk)),
                CursorStep::Progress => {}
                CursorStep::Done => break,
            }
        }
        assert_eq!(enters, new.difference(&old).copied().collect());
        assert_eq!(exits, old.difference(&new).copied().collect());
        assert_eq!(cursor.advance(), CursorStep::Done);
    }
}

#[test]
fn level_difference_matches_split_predicate_in_each_direction() {
    let config = Config::new(4, 4).unwrap();
    let before = target([-8, 3, -1]);
    for after in [
        target([-7, 3, -1]),
        target([-9, 3, -1]),
        target([-8, 4, -1]),
        target([-8, 2, -1]),
        target([-8, 3, 0]),
        target([-8, 3, -2]),
        target([19, -23, 31]),
    ] {
        for lod in 1..config.lod_count() {
            let mut cursor = LevelDiffCursor::new(config, before, after, lod, false);
            let mut actual = BTreeSet::new();
            loop {
                match cursor.advance() {
                    CursorStep::Item(change) => {
                        let (chunk, entered) = match change {
                            RootChange::Enter(chunk) => (chunk, true),
                            RootChange::Exit(chunk) => (chunk, false),
                        };
                        assert_eq!(config.should_split(chunk, after), entered);
                        assert_eq!(config.should_split(chunk, before), !entered);
                        assert!(actual.insert(chunk));
                    }
                    CursorStep::Progress => {}
                    CursorStep::Done => break,
                }
            }
            let mut expected = BTreeSet::new();
            for center in [config.anchor(before, lod), config.anchor(after, lod)] {
                for z in center[2] - 5..=center[2] + 4 {
                    for y in center[1] - 5..=center[1] + 4 {
                        for x in center[0] - 5..=center[0] + 4 {
                            let chunk = Chunk::new([x, y, z], lod);
                            if config.should_split(chunk, before)
                                != config.should_split(chunk, after)
                            {
                                expected.insert(chunk);
                            }
                        }
                    }
                }
            }
            assert_eq!(actual, expected);
        }
    }
}

#[test]
fn unchanged_level_finishes_without_scanning_rows() {
    let config = Config::new(5, 4).unwrap();
    let mut cursor = LevelDiffCursor::new(config, target([-1, 0, 0]), target([0, 0, 0]), 4, false);
    assert_eq!(cursor.advance(), CursorStep::Done);
}

#[test]
fn moving_root_difference_visits_rows_instead_of_volume() {
    let config = Config::new(1, 16).unwrap();
    let mut cursor = RootDiffCursor::new(config, target([0; 3]), target([1, 0, 0]));
    let mut empty_steps = 0;
    let mut changes = 0;
    loop {
        match cursor.advance() {
            CursorStep::Progress => empty_steps += 1,
            CursorStep::Item(_) => changes += 1,
            CursorStep::Done => break,
        }
    }
    let diameter = 2 * (config.radius() as usize + 3);
    assert!(empty_steps <= 2 * diameter * diameter + 2);
    assert!(changes > 0);
}

#[test]
fn root_cursor_preserves_near_to_far_buckets() {
    let config = Config::new(1, 4).unwrap();
    let mut cursor = RootCursor::new(config, target([0; 3]));
    for _ in 0..8 {
        let CursorStep::Item(chunk) = cursor.advance() else {
            panic!("起始区块应覆盖锚点");
        };
        assert_eq!(config.distance2(chunk, target([0; 3])), 0);
    }
    let mut previous = 0;
    loop {
        match cursor.advance() {
            CursorStep::Item(chunk) => {
                let bucket = chunk
                    .coord
                    .into_iter()
                    .map(|cell| cell.max(-cell - 1).max(0))
                    .max()
                    .unwrap();
                assert!(bucket >= previous);
                previous = bucket;
            }
            CursorStep::Progress => {}
            CursorStep::Done => break,
        }
    }
    assert_eq!(cursor.advance(), CursorStep::Done);
}

#[test]
fn bounded_roots_skip_the_exterior_of_a_huge_sphere() {
    let bounds = Bounds::new([-2, -1, -2], [2, 2, 3]).unwrap();
    let config = Config::new(1, u32::MAX).unwrap().with_bounds(Some(bounds));
    for position in [[0; 3], [50_000_000, 0, 0], [-50_000_000, 0, 0]] {
        let mut cursor = RootCursor::new(config, target(position));
        let mut found = BTreeSet::new();
        let mut steps = 0;
        loop {
            steps += 1;
            assert!(steps < 100, "有限范围不应扫描远处空壳");
            match cursor.advance() {
                CursorStep::Item(chunk) => assert!(found.insert(chunk)),
                CursorStep::Progress => {}
                CursorStep::Done => break,
            }
        }
        assert_eq!(found.len(), 4 * 3 * 5);
        assert!(found.iter().all(|&chunk| bounds.intersects(chunk)));
    }
    let mut outside = RootCursor::new(config, target([1 << 40; 3]));
    assert_eq!(outside.advance(), CursorStep::Done);
}

#[test]
fn bounded_difference_matches_endpoint_sets_without_exterior_rows() {
    let config = Config::new(1, u32::MAX)
        .unwrap()
        .with_bounds(Some(Bounds::new([-2, -1, -2], [2, 2, 3]).unwrap()));
    let before = target([0; 3]);
    let after = target([1 << 40; 3]);
    let expected = roots(config, before);
    let mut cursor = RootDiffCursor::new(config, before, after);
    let mut exits = BTreeSet::new();
    let mut steps = 0;
    loop {
        steps += 1;
        assert!(steps < 100, "差分不应扫描有限边界外的行");
        match cursor.advance() {
            CursorStep::Item(RootChange::Exit(chunk)) => assert!(exits.insert(chunk)),
            CursorStep::Item(RootChange::Enter(_)) => panic!("新球完全在有限边界外"),
            CursorStep::Progress => {}
            CursorStep::Done => break,
        }
    }
    assert_eq!(exits, expected);
}

#[test]
fn bounded_difference_handles_empty_old_x_intervals() {
    let config = Config::new(1, 4)
        .unwrap()
        .with_bounds(Some(Bounds::new([-2; 3], [3; 3]).unwrap()));
    for (old, new) in [
        ([-100, 0, 0], [0; 3]),
        ([0; 3], [100, 0, 0]),
        ([-4, -5, 0], [5, 4, 1]),
    ] {
        let old = target(old);
        let new = target(new);
        let old_roots = roots(config, old);
        let new_roots = roots(config, new);
        let mut cursor = RootDiffCursor::new(config, old, new);
        let mut enters = BTreeSet::new();
        let mut exits = BTreeSet::new();
        loop {
            match cursor.advance() {
                CursorStep::Item(RootChange::Enter(chunk)) => assert!(enters.insert(chunk)),
                CursorStep::Item(RootChange::Exit(chunk)) => assert!(exits.insert(chunk)),
                CursorStep::Progress => {}
                CursorStep::Done => break,
            }
        }
        assert_eq!(enters, new_roots.difference(&old_roots).copied().collect());
        assert_eq!(exits, old_roots.difference(&new_roots).copied().collect());
    }
}

#[test]
fn extreme_valid_input_keeps_root_bounds_and_distance_exact() {
    let config = Config::new(31, u32::MAX).unwrap();
    let target = target([Target::LIMIT, -Target::LIMIT, 0]);
    let mut cursor = RootCursor::new(config, target);
    assert!(matches!(cursor.advance(), CursorStep::Item(_)));
    let center = config.anchor(target, config.max_lod());
    let radius = config.radius() as i64 + 2;
    let corner = Chunk::new(center.map(|axis| axis - radius - 1), config.max_lod());
    assert_ne!(config.distance2(corner, target), u128::MAX);
}

#[test]
fn pool_limits_cover_full_sibling_families_inside_thin_bounds() {
    let bounds = Bounds::new([-1, 0, 0], [1, 1, 1]).unwrap();
    let config = Config::new(3, u32::MAX).unwrap().with_bounds(Some(bounds));
    let limits = config.pool_limits().unwrap();
    assert_eq!(limits[..3], [32, 32, 4]);
    assert!(limits[3..].iter().all(|&limit| limit == 0));
}

#[test]
fn pool_limits_bound_two_complete_targets_and_reject_unrepresentable_totals() {
    let config = Config::new(4, 4).unwrap();
    let limits = config.pool_limits().unwrap();
    let top = config.max_lod();
    let target = Target::new([0; 3]).unwrap();
    let mut root = RootCursor::new(config, target);
    let mut roots = 0;
    loop {
        match root.advance() {
            CursorStep::Item(_) => roots += 1,
            CursorStep::Progress => {}
            CursorStep::Done => break,
        }
    }
    assert_eq!(roots, 1304);
    assert_eq!(limits[top as usize], 2 * roots);
    let parents = (-5..=4)
        .flat_map(|x| (-5..=4).flat_map(move |y| (-5..=4).map(move |z| [x, y, z])))
        .filter(|&coord| config.should_split(Chunk::new(coord, 1), target))
        .count();
    assert_eq!(parents, 432);
    for &limit in &limits[..top as usize] {
        assert_eq!(limit, 16 * parents);
    }

    let config = Config::new(31, u32::MAX).unwrap();
    assert_eq!(config.pool_limits(), Err(ConfigError::Capacity));
}
