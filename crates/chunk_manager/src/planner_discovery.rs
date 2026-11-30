//! 将观察目标变化转换为待协调的区块。
use super::*;

pub(super) fn update_target<R>(state: &mut State<R>, target: Target) {
    let previous_config = state
        .schedule
        .config_before
        .take()
        .unwrap_or(*state.config());
    let previous = state.target.replace(target);
    let Some(previous) = previous else {
        state.schedule.reset_geometry(state.len());
        state.schedule.roots_again = true;
        return;
    };
    let config = *state.config();
    if previous == target && previous_config == config {
        return;
    }
    state.schedule.capacity_checked = false;
    if state.schedule.root_pending.is_some() {
        start_root_scan(state);
    }
    let change = GeometryChange {
        previous: (previous_config, previous),
        current: (config, target),
    };
    if let (Some(old), Some(new)) = (
        rectangle(previous_config, previous),
        rectangle(config, target),
    ) {
        if old == new {
            return;
        }
    } else if disjoint_root_boxes(change)
        || (previous_config != config
            && LevelDiffCursor::between(
                previous_config,
                previous,
                config,
                target,
                config.max_lod(),
                true,
            )
            .prefers_root_rebuild(state.len()))
    {
        state.schedule.fallback(state.len());
        return;
    }

    let schedule = &mut state.schedule;
    if schedule.root_diff.is_none()
        && schedule.bounds_diff.is_none()
        && schedule.diff_mask == 0
        && schedule.geometry_history.is_empty()
    {
        start_change(schedule, change);
    } else if schedule.geometry_history.len() < GEOMETRY_HISTORY {
        // 中间目标可能已协调部分节点。保留各次进入/退出，推进时按最新目标过滤。
        schedule.geometry_history.push_back(change);
    } else {
        state.schedule.fallback(state.len());
    }
}

fn disjoint_root_boxes(change: GeometryChange) -> bool {
    let (old_config, old_target) = change.previous;
    let (new_config, new_target) = change.current;
    let lod = new_config.max_lod();
    let old = old_config.anchor(old_target, lod);
    let new = new_config.anchor(new_target, lod);
    let width = u64::from(old_config.radius()) + u64::from(new_config.radius()) + 5;
    (0..3).any(|axis| old[axis].abs_diff(new[axis]) > width)
}

fn changed_levels(change: GeometryChange) -> u32 {
    let (old_config, old_target) = change.previous;
    let (new_config, new_target) = change.current;
    let all_coarse = (1 << new_config.lod_count()) - 2;
    if old_config != new_config {
        return all_coarse;
    }

    let old = old_target.coords();
    let new = new_target.coords();
    let mut mask = 0;
    for axis in 0..3 {
        let crossing = match new[axis] - old[axis] {
            1 => new[axis],
            -1 => old[axis],
            0 => continue,
            _ => return all_coarse,
        };
        // 非零的半格交界恰属于 trailing_zeros + 1 层。
        if crossing != 0 {
            let lod = crossing.trailing_zeros() + 1;
            if lod < u32::from(new_config.lod_count()) {
                mask |= 1 << lod;
            }
        }
    }
    mask
}

fn start_change(schedule: &mut Schedule, change: GeometryChange) {
    let (old_config, old_target) = change.previous;
    let (new_config, new_target) = change.current;
    if let (Some(old), Some(new)) = (
        rectangle(old_config, old_target),
        rectangle(new_config, new_target),
    ) {
        if old != new {
            schedule.bounds_diff = Some(BoundsDiff::new(old, new));
        }
        return;
    }
    let top = new_config.max_lod();
    let mut changed = changed_levels(change);
    if top == 0 || changed & (1 << top) != 0 {
        let root =
            LevelDiffCursor::between(old_config, old_target, new_config, new_target, top, true);
        schedule.root_diff = (!root.is_done()).then_some(root);
    }
    while changed != 0 {
        let lod = changed.trailing_zeros() as u8;
        changed &= changed - 1;
        let level =
            LevelDiffCursor::between(old_config, old_target, new_config, new_target, lod, false);
        if !level.is_done() {
            schedule.diffs[lod as usize] = Some(level);
            schedule.diff_mask |= 1 << lod;
        }
    }
}

fn rectangle(config: Config, target: Target) -> Option<crate::Bounds> {
    if config.lod_count() != 1 {
        return None;
    }
    let bounds = config.bounds()?;
    let farthest = std::array::from_fn(|axis| {
        crate::priority::farthest_cell(
            bounds.minimum()[axis],
            bounds.maximum()[axis] - 1,
            target.coords()[axis],
        )
    });
    config
        .contains_root(Chunk::new(farthest, 0), target)
        .then_some(bounds)
}

pub(super) fn advance_roots<R>(state: &mut State<R>) -> Result<(), StateError> {
    let target = state.target.expect("规划已有目标");
    if let Some(chunk) = state.schedule.root_pending.take() {
        return reserve_root(state, chunk);
    }
    if state.schedule.roots.is_none() {
        state.schedule.roots = Some(RootCursor::new(*state.config(), target));
        state.schedule.roots_again = false;
    }
    match state
        .schedule
        .roots
        .as_mut()
        .expect("已启动根游标")
        .advance()
    {
        CursorStep::Progress => {}
        CursorStep::Done => state.schedule.roots = None,
        CursorStep::Item(chunk) => {
            if state.config().contains_root(chunk, target) {
                reserve_root(state, chunk)?;
            }
        }
    }
    Ok(())
}

fn reserve_root<R>(state: &mut State<R>, chunk: Chunk) -> Result<(), StateError> {
    if !state
        .config()
        .contains_root(chunk, state.target.expect("规划已有目标"))
    {
        return Ok(());
    }
    match state.reserve_root(chunk) {
        Ok(handle) => queue_handle(state, handle),
        Err(StateError::Capacity) => {
            state.schedule.root_pending = Some(chunk);
            start_root_scan(state);
            return Err(StateError::Capacity);
        }
        Err(error) => return Err(error),
    }
    Ok(())
}

fn start_root_scan<R>(state: &mut State<R>) {
    if !state.schedule.capacity_checked {
        state.schedule.capacity_checked = true;
        if state.schedule.scan_remaining == 0 {
            state.schedule.root_scan = 0..state.root_arena_len();
        }
    }
}

pub(super) fn advance_diff<R>(state: &mut State<R>) -> Result<(), StateError> {
    if let Some(current) = state.schedule.wake_stack.pop() {
        if let Some(n) = state.node(current) {
            let children = n.children;
            state
                .schedule
                .wake_stack
                .extend(children.into_iter().flatten());
            state.wake_one(current);
        }
        return Ok(());
    }
    let target = state.target.expect("规划已有目标");
    let schedule = &mut state.schedule;
    if schedule.bounds_diff.is_none() && schedule.root_diff.is_none() && schedule.diff_mask == 0 {
        if let Some(change) = schedule.geometry_history.pop_front() {
            start_change(schedule, change);
        }
        return Ok(());
    }
    if let Some(cursor) = schedule.bounds_diff.as_mut() {
        match cursor.next() {
            Some(RootChange::Enter(chunk) | RootChange::Exit(chunk)) => {
                reconcile_root(state, chunk, target)?;
            }
            None => state.schedule.bounds_diff = None,
        }
        return Ok(());
    }
    let root_turn = state.schedule.diff_root_turn || state.schedule.diff_mask == 0;
    let no_pending_root = state.schedule.root_pending.is_none();
    if let Some(cursor) = state
        .schedule
        .root_diff
        .as_mut()
        .filter(|_| root_turn && no_pending_root)
    {
        state.schedule.diff_root_turn = false;
        match cursor.advance() {
            CursorStep::Progress => {}
            CursorStep::Done => state.schedule.root_diff = None,
            CursorStep::Item(change) => {
                let chunk = match change {
                    RootChange::Enter(chunk) | RootChange::Exit(chunk) => chunk,
                };
                reconcile_root(state, chunk, target)?;
            }
        }
        return Ok(());
    }
    state.schedule.diff_root_turn = true;
    let mask = state.schedule.diff_mask;
    let start = state.schedule.diff_turn as u32;
    let following = mask & (u32::MAX << start);
    let lod = if following != 0 { following } else { mask }.trailing_zeros() as usize;
    state.schedule.diff_turn = (lod as u8 + 1) % 31;
    let cursor = state.schedule.diffs[lod]
        .as_mut()
        .expect("活跃层拥有差分游标");
    match cursor.advance() {
        CursorStep::Progress => {}
        CursorStep::Done => {
            state.schedule.diffs[lod] = None;
            state.schedule.diff_mask &= !(1 << lod);
        }
        CursorStep::Item(RootChange::Enter(chunk) | RootChange::Exit(chunk)) => {
            if let Some(handle) = state.find(chunk) {
                wake_family(state, handle);
            }
        }
    }
    Ok(())
}

fn wake_family<R>(state: &mut State<R>, h: Handle) {
    if let Some(n) = state.node(h) {
        for child in n.children.into_iter().flatten() {
            state.wake_one(child);
        }
        state.wake_one(h);
    }
}

fn reconcile_root<R>(state: &mut State<R>, chunk: Chunk, target: Target) -> Result<(), StateError> {
    if state.config().contains_root(chunk, target) {
        if let Some(h) = state.find(chunk) {
            state.schedule.wake_stack.push(h);
        } else {
            reserve_root(state, chunk)?;
        }
    } else if let Some(handle) = state.find(chunk) {
        state.schedule.wake_stack.push(handle);
    }
    Ok(())
}

pub(super) fn advance_scan<R>(state: &mut State<R>) {
    if let Some(slot) = state.schedule.root_scan.next() {
        // Patricia 删除只释放槽。扫描经过的槽若被复用，新根已进入队列。
        if let Some(handle) = state.root_arena_handle(slot) {
            let chunk = state.chunk(handle).expect("根索引中的句柄有效");
            if !state
                .config()
                .contains_root(chunk, state.target.expect("规划已有目标"))
            {
                queue_handle(state, handle);
            }
        }
        return;
    }
    let index = state.schedule.scan_index;
    state.schedule.scan_index = (index + 1) % state.len();
    state.schedule.scan_remaining -= 1;
    if let Some(handle) = state.occupied_handle(index) {
        queue_handle(state, handle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_root_pool_scans_only_roots_with_many_inner_nodes() {
        let bounds = crate::Bounds::new([0; 3], [8, 4, 4]).unwrap();
        let config = Config::new(3, 4).unwrap().with_bounds(Some(bounds));
        let mut state = State::<()>::new(config);
        state.target = Some(Target::new([0; 3]).unwrap());
        let inside = state.reserve_root(Chunk::new([0; 3], 2)).unwrap();
        for octant in 0..8 {
            let child = state.reserve_child(inside, octant).unwrap();
            for octant in 0..8 {
                state.reserve_child(child, octant).unwrap();
            }
        }
        let outside = [2, 3, 4].map(|x| state.reserve_root(Chunk::new([x, 0, 0], 2)).unwrap());
        while state.schedule.queue.pop().is_some() {}

        let wanted = Chunk::new([1, 0, 0], 2);
        assert!(matches!(
            reserve_root(&mut state, wanted),
            Err(StateError::Capacity)
        ));
        assert_eq!(state.len(), 76);
        assert_eq!(state.schedule.root_scan.len(), 7);
        assert_eq!(state.schedule.scan_remaining, 0);
        while !state.schedule.root_scan.is_empty() {
            advance_scan(&mut state);
        }
        for handle in outside {
            assert!(state.schedule.queue.contains(handle, u128::MAX));
            state.schedule.queue.discard(handle);
        }
        assert!(state.schedule.queue.is_empty());

        state.remove_outside_empty(outside[0]).unwrap();
        advance_roots(&mut state).unwrap();
        assert!(state.find(wanted).is_some());
    }

    #[test]
    fn unit_movement_identifies_only_changed_coarse_anchors() {
        let config = Config::new(31, 4).unwrap();
        let target = |coord| Target::new(coord).unwrap();
        let previous = target([-8, 3, 0]);
        let current = target([-9, 4, -1]);
        let change = GeometryChange {
            previous: (config, previous),
            current: (config, current),
        };
        assert_eq!(changed_levels(change), (1 << 3) | (1 << 4));
        assert_eq!(
            changed_levels(GeometryChange {
                previous: change.current,
                current: change.previous,
            }),
            (1 << 3) | (1 << 4),
        );
    }

    #[test]
    fn nearby_transitions_keep_active_diff_and_pause_without_root_restart() {
        let config = Config::new(4, 8).unwrap();
        let mut state = State::<()>::new(config);
        let target = |coord| Target::new(coord).unwrap();
        update_target(&mut state, target([0; 3]));
        // 模拟初始发现完成，再单独推进几何差分。
        state.schedule.roots_again = false;
        update_target(&mut state, target([5, 1, 0]));
        assert!(state.schedule.root_diff.is_some());
        assert_ne!(state.schedule.diff_mask, 0);
        advance_diff(&mut state).unwrap();
        update_target(&mut state, target([9, 2, 0]));
        state.set_radius(9).unwrap();
        update_target(&mut state, target([9, 2, 0]));
        assert!(state.schedule.root_diff.is_some());
        assert_eq!(state.schedule.geometry_history.len(), 2);
        assert!(!state.schedule.roots_again);
        assert_eq!(state.schedule.scan_remaining, 0);
    }

    #[test]
    fn distant_transition_restarts_root_discovery() {
        let config = Config::new(4, 8).unwrap();
        let mut state = State::<()>::new(config);
        let target = |coord| Target::new(coord).unwrap();
        update_target(&mut state, target([0; 3]));
        state.schedule.roots_again = false;
        update_target(&mut state, target([5, 1, 0]));
        update_target(&mut state, target([8192, 0, 0]));
        assert!(state.schedule.roots_again);
        assert!(state.schedule.root_diff.is_none());
        assert!(state.schedule.geometry_history.is_empty());
        assert_eq!(state.schedule.diff_mask, 0);
    }
}
