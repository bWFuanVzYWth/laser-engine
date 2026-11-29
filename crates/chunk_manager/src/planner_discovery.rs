//! 将观察目标变化转换为待协调的区块。
use super::*;

pub(super) fn update_target<R>(state: &mut State<R>, target: Target) {
    let previous_config = state
        .schedule
        .config_before
        .take()
        .unwrap_or(*state.config());
    let previous = state.target.replace(target);
    if previous != Some(target) {
        state.schedule.distances_current = state.schedule.queue.is_empty();
    }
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
    if let (Some(old), Some(new)) = (
        rectangle(previous_config, previous),
        rectangle(config, target),
    ) {
        if old == new {
            return;
        }
        if state.schedule.root_diff.is_none()
            && state.schedule.diff_mask == 0
            && state.schedule.bounds_diffs.len() < WINDOW_DIFFS
        {
            // 保留有界历史，回转时曾离开/跳过的节点也会收到后续重入事件。
            state
                .schedule
                .bounds_diffs
                .push_back(BoundsDiff::new(old, new));
        } else {
            state.schedule.reset_geometry(state.len());
        }
        return;
    }
    if previous_config != config {
        state.schedule.reset_geometry(state.len());
        return;
    }
    let old = previous.coords();
    let new = target.coords();
    let mut changed = 0_u32;
    for axis in 0..3 {
        let delta = new[axis] - old[axis];
        if !(-1..=1).contains(&delta) {
            state.schedule.fallback(state.len());
            return;
        }
        let crossing = match delta {
            1 => new[axis],
            -1 => old[axis],
            _ => continue,
        };
        if crossing != 0 {
            let lod = crossing.trailing_zeros() + 1;
            if lod < config.lod_count() as u32 {
                changed |= 1 << lod;
            }
        }
    }
    while changed != 0 {
        let lod = changed.trailing_zeros() as usize;
        changed &= changed - 1;
        if state.schedule.diffs[lod].is_none() {
            state.schedule.diffs[lod] = Some(LevelDiffCursor::new(
                config, previous, target, lod as u8, false,
            ));
            state.schedule.diff_mask |= 1 << lod;
        } else {
            state.schedule.fallback(state.len());
            return;
        }
    }
    let top = config.max_lod();
    if config.anchor(previous, top) != config.anchor(target, top) {
        if state.schedule.root_diff.is_none() {
            state.schedule.root_diff = Some(RootDiffCursor::new(config, previous, target));
        } else {
            state.schedule.fallback(state.len());
        }
    }
}

fn rectangle(config: Config, target: Target) -> Option<crate::Bounds> {
    if config.lod_count() != 1 {
        return None;
    }
    let bounds = config.bounds()?;
    for octant in 0..8 {
        let coord = std::array::from_fn(|axis| {
            if octant & (1 << axis) == 0 {
                bounds.minimum()[axis]
            } else {
                bounds.maximum()[axis] - 1
            }
        });
        if !config.contains_root(Chunk::new(coord, 0), target) {
            return None;
        }
    }
    Some(bounds)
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
            if !state.schedule.capacity_checked {
                state.schedule.scan_remaining = state.len();
                state.schedule.capacity_checked = true;
            }
            return Err(StateError::Capacity);
        }
        Err(error) => return Err(error),
    }
    Ok(())
}

pub(super) fn advance_diff<R>(state: &mut State<R>) -> Result<(), StateError> {
    let target = state.target.expect("规划已有目标");
    if state.schedule.root_pending.is_none() && !state.schedule.bounds_diffs.is_empty() {
        match state
            .schedule
            .bounds_diffs
            .front_mut()
            .expect("已有窗口游标")
            .next()
        {
            Some(RootChange::Enter(chunk) | RootChange::Exit(chunk)) => {
                if state.config().contains_root(chunk, target) {
                    reserve_root(state, chunk)?;
                } else if let Some(handle) = state.find(chunk) {
                    queue_handle(state, handle);
                }
            }
            None => {
                state.schedule.bounds_diffs.pop_front();
            }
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
                if state.config().contains_root(chunk, target) {
                    reserve_root(state, chunk)?;
                } else if let Some(handle) = state.find(chunk) {
                    queue_handle(state, handle);
                }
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
                queue_handle(state, handle);
            }
        }
    }
    Ok(())
}

pub(super) fn advance_scan<R>(state: &mut State<R>) {
    let index = state.schedule.scan_index;
    state.schedule.scan_index = (index + 1) % state.len();
    state.schedule.scan_remaining -= 1;
    if let Some(handle) = state.occupied_handle(index) {
        queue_handle(state, handle);
    }
}
