//! 按节点的资源和覆盖状态生成构建、替换或回收操作。
use super::*;

#[derive(Clone, Copy)]
enum Phase {
    Empty,
    Requested(crate::Ticket),
    Ready,
    Visible,
    Refreshing(crate::Ticket),
    Replacement,
}

fn phase<R>(value: &ResourcePhase<R>) -> Phase {
    match value {
        ResourcePhase::Empty => Phase::Empty,
        ResourcePhase::Requested(ticket) => Phase::Requested(*ticket),
        ResourcePhase::Ready(_) => Phase::Ready,
        ResourcePhase::Visible(_) => Phase::Visible,
        ResourcePhase::Refreshing { ticket, .. } => Phase::Refreshing(*ticket),
        ResourcePhase::Replacement { .. } => Phase::Replacement,
    }
}

fn root_of(chunk: Chunk, max_lod: u8) -> Chunk {
    let scale = 1_i64 << (max_lod - chunk.lod);
    Chunk::new(
        chunk.coord.map(|coordinate| coordinate.div_euclid(scale)),
        max_lod,
    )
}

pub(super) fn advance_node<R>(
    state: &mut State<R>,
    handle: Handle,
    bucket: Option<u8>,
    budget: Budget,
    removal_limit: usize,
    output: &mut Plan,
    stats: &mut Stats,
) -> Result<(), StateError> {
    let Some(node) = state.node(handle) else {
        return Ok(());
    };
    let target = state.target.expect("规划已有目标");
    let config = *state.config();
    if let Some(bucket) = bucket {
        let distance = distance_bucket(config.distance2(node.chunk, target));
        if bucket != distance {
            state.schedule.queue.insert(handle, distance);
            return Ok(());
        }
    }
    if node.pending.is_some() {
        return Ok(());
    }
    let chunk = node.chunk;
    let topology = node.topology;
    let resource = phase(&node.phase);
    let children = node.children;
    let parent = node.parent;
    let invalidated = node.invalidated;
    let deferred = node.refresh_deferred;
    let outside = !config.contains_root(root_of(chunk, config.max_lod()), target);
    let result = if matches!(resource, Phase::Refreshing(_)) {
        if outside || invalidated {
            cleanup_resource(state, handle, resource, outside, output, stats)
        } else if config.should_split(chunk, target)
            && let Some(octant) = children.iter().position(Option::is_none)
        {
            reserve_child(state, handle, octant, budget, output, stats)
        } else {
            Ok(())
        }
    } else if matches!(resource, Phase::Replacement) {
        if outside || invalidated {
            state.discard_replacement(handle, outside)
        } else {
            emit_patch(
                state,
                handle,
                budget,
                output,
                stats,
                State::prepare_replace_planned,
            )
        }
    } else if !outside && invalidated && !matches!(resource, Phase::Empty) {
        match resource {
            Phase::Visible => {
                refresh_dirty_leaf(state, handle, parent, deferred, budget, output, stats)
            }
            _ => cleanup_resource(state, handle, resource, outside, output, stats),
        }
    } else if outside {
        if topology == Topology::Leaf {
            if output.switches.len() < removal_limit.min(output.switches.capacity()) {
                state
                    .prepare_remove(handle)
                    .map(|patch| output.switches.push(patch))
            } else {
                retry_handle(state, handle, Wait::Remove);
                stats.blocked += 1;
                Ok(())
            }
        } else if children.iter().any(Option::is_some) {
            for child in children.into_iter().flatten() {
                if !state.schedule.queue.contains(child, u128::MAX)
                    && !state.schedule.retry.contains(child, Wait::OUTSIDE)
                {
                    queue_handle(state, child);
                }
            }
            cleanup_resource(state, handle, resource, outside, output, stats)
        } else {
            match resource {
                Phase::Empty => state.remove_outside_empty(handle),
                _ => cleanup_resource(state, handle, resource, outside, output, stats),
            }
        }
    } else if topology == Topology::Detached {
        let wanted = parent.is_none_or(|parent| {
            state.node(parent).is_some_and(|node| {
                node.topology == Topology::Branch || config.should_split(node.chunk, target)
            })
        });
        if !wanted {
            if children.iter().any(Option::is_some) {
                for child in children.into_iter().flatten() {
                    queue_handle(state, child);
                }
                cleanup_resource(state, handle, resource, outside, output, stats)
            } else if matches!(resource, Phase::Empty) {
                state.remove_empty(handle)
            } else {
                cleanup_resource(state, handle, resource, outside, output, stats)
            }
        } else {
            match resource {
                Phase::Empty => emit_request(state, handle, budget, output, stats),
                Phase::Ready => {
                    let can_activate = parent.is_none_or(|parent| {
                        state
                            .node(parent)
                            .is_some_and(|node| node.topology == Topology::Branch)
                    });
                    if can_activate {
                        emit_patch(
                            state,
                            handle,
                            budget,
                            output,
                            stats,
                            State::prepare_activate_planned,
                        )
                    } else {
                        Ok(())
                    }
                }
                _ => Ok(()),
            }
        }
    } else if config.should_split(chunk, target) {
        if let Some(octant) = children.iter().position(Option::is_none) {
            reserve_child(state, handle, octant, budget, output, stats)
        } else if topology == Topology::Leaf {
            if children_ready(state, children, true) {
                emit_patch(
                    state,
                    handle,
                    budget,
                    output,
                    stats,
                    State::prepare_split_planned,
                )
            } else {
                Ok(())
            }
        } else {
            cleanup_resource(state, handle, resource, outside, output, stats)
        }
    } else if topology == Topology::Branch {
        if let Some(octant) = children.iter().position(Option::is_none) {
            reserve_child(state, handle, octant, budget, output, stats)
        } else {
            for child in children.into_iter().flatten() {
                queue_handle(state, child);
            }
            match resource {
                Phase::Empty => emit_request(state, handle, budget, output, stats),
                Phase::Ready => {
                    if children_ready(state, children, false) {
                        emit_patch(
                            state,
                            handle,
                            budget,
                            output,
                            stats,
                            State::prepare_merge_planned,
                        )
                    } else {
                        Ok(())
                    }
                }
                _ => Ok(()),
            }
        }
    } else {
        for child in children.into_iter().flatten() {
            queue_handle(state, child);
        }
        Ok(())
    };
    if matches!(result, Err(StateError::Capacity)) {
        state.schedule.queue.discard(handle);
        state
            .schedule
            .retry
            .insert(handle, Wait::NodeSlots as u8 + chunk.lod - 1);
    } else if matches!(result, Err(StateError::RetirementFull)) {
        let family = !outside
            && !config.should_split(chunk, target)
            && topology == Topology::Branch
            && matches!(resource, Phase::Ready);
        retry_handle(
            state,
            handle,
            if outside {
                Wait::OutsideRetire
            } else if family {
                Wait::RetireFamily
            } else {
                Wait::RetireOne
            },
        );
    }
    result
}

fn reserve_child<R>(
    state: &mut State<R>,
    parent: Handle,
    octant: usize,
    budget: Budget,
    output: &Plan,
    stats: &mut Stats,
) -> Result<(), StateError> {
    if !request_available(budget, output) {
        retry_handle(state, parent, Wait::Request);
        stats.blocked += 1;
        return Ok(());
    }
    state.reserve_child(parent, octant).map(|_| ())
}

fn children_ready<R>(state: &State<R>, children: [Option<Handle>; 8], split: bool) -> bool {
    children.into_iter().all(|child| {
        child
            .and_then(|child| state.node(child))
            .is_some_and(|node| {
                node.pending.is_none()
                    && if split {
                        node.topology == Topology::Detached
                            && !node.invalidated
                            && matches!(node.phase, ResourcePhase::Ready(_))
                    } else {
                        node.topology == Topology::Leaf
                            && matches!(node.phase, ResourcePhase::Visible(_))
                    }
            })
    })
}

fn refresh_dirty_leaf<R>(
    state: &mut State<R>,
    handle: Handle,
    parent: Option<Handle>,
    deferred: bool,
    budget: Budget,
    output: &mut Plan,
    stats: &mut Stats,
) -> Result<(), StateError> {
    let target = state.target.expect("规划已有目标");
    let config = *state.config();
    let node = state.node(handle).expect("已验证节点");
    let merge = parent.filter(|parent| {
        state.node(*parent).is_some_and(|node| {
            node.topology == Topology::Branch
                && node.pending.is_none()
                && !config.should_split(node.chunk, target)
                && node.children.iter().all(|child| {
                    child.is_some_and(|child| {
                        state
                            .node(child)
                            .is_some_and(|node| node.topology == Topology::Leaf)
                    })
                })
        })
    });
    let split = merge.is_none() && config.should_split(node.chunk, target);
    if let Some(parent) = merge {
        let node = state.node(parent).expect("已验证父节点");
        if state.available_retirements() >= 8
            && !node.invalidated
            && matches!(node.phase, ResourcePhase::Ready(_))
            && children_ready(state, node.children, false)
        {
            if output.switches.len() < budget.switches.min(output.switches.capacity()) {
                output.switches.push(state.prepare_merge_planned(parent)?);
            } else {
                retry_handle(state, handle, Wait::Switch);
                stats.blocked += 1;
            }
            return Ok(());
        }
    } else if split
        && state.available_retirements() != 0
        && children_ready(state, node.children, true)
    {
        return emit_patch(
            state,
            handle,
            budget,
            output,
            stats,
            State::prepare_split_planned,
        );
    }
    if (split || merge.is_some()) && !request_available(budget, output) {
        retry_handle(state, handle, Wait::Request);
        stats.blocked += 1;
        return Ok(());
    }
    let continue_reserving = split
        && state.free_lods & (1 << (node.chunk.lod - 1)) != 0
        && node.children.iter().any(Option::is_none)
        && node.children.into_iter().flatten().all(|child| {
            state.node(child).is_some_and(|child| {
                !child.invalidated && matches!(child.phase, ResourcePhase::Ready(_))
            })
        });
    if (!deferred || continue_reserving) && (split || merge.is_some()) {
        if let Some(parent) = merge {
            queue_handle(state, parent);
        } else {
            // 父叶退场前先给子资源构建一轮调度机会。
            let mut slots = budget
                .requests
                .min(output.requests.capacity())
                .saturating_sub(output.requests.len());
            let child_lod = node.chunk.lod - 1;
            for (octant, child) in node.children.into_iter().enumerate() {
                if let Some(child) = child {
                    queue_handle(state, child);
                } else if slots != 0 && state.free_lods & (1 << child_lod) != 0 {
                    state.reserve_child(handle, octant)?;
                    slots -= 1;
                }
            }
        }
        state.node_mut(handle)?.refresh_deferred = true;
        // 预留子槽会唤醒父节点，本轮只保留接替资源的构建工作。
        state.schedule.queue.discard(handle);
        retry_handle(
            state,
            handle,
            Wait::deferred_refresh(state.schedule.refresh_turn),
        );
        return Ok(());
    }
    let continue_split = split && node.children.iter().any(Option::is_none);
    let count = output.requests.len();
    emit_refresh(state, handle, budget, output, stats)?;
    if continue_split && output.requests.len() != count {
        queue_handle(state, handle);
    }
    Ok(())
}

fn cleanup_resource<R>(
    state: &mut State<R>,
    handle: Handle,
    phase: Phase,
    outside: bool,
    output: &mut Plan,
    stats: &mut Stats,
) -> Result<(), StateError> {
    match phase {
        Phase::Ready => state.retire_ready(handle, outside),
        Phase::Requested(ticket) | Phase::Refreshing(ticket) => {
            if output.cancellations.len() == output.cancellations.capacity() {
                stats.blocked += 1;
                retry_handle(
                    state,
                    handle,
                    if outside {
                        Wait::OutsideCancel
                    } else {
                        Wait::Cancel
                    },
                );
                return Ok(());
            }
            if outside {
                state.cancel_outside(ticket)?;
            } else {
                state.cancel(ticket)?;
            }
            output.cancellations.push(ticket);
            Ok(())
        }
        Phase::Empty | Phase::Visible => Ok(()),
        Phase::Replacement => state.discard_replacement(handle, outside),
    }
}

fn emit_request<R>(
    state: &mut State<R>,
    handle: Handle,
    budget: Budget,
    output: &mut Plan,
    stats: &mut Stats,
) -> Result<(), StateError> {
    if output.requests.len() >= budget.requests
        || output.requests.len() == output.requests.capacity()
    {
        stats.blocked += 1;
        retry_handle(state, handle, Wait::Request);
        return Ok(());
    }
    output.requests.push(state.request_planned(handle)?);
    Ok(())
}

fn emit_refresh<R>(
    state: &mut State<R>,
    handle: Handle,
    budget: Budget,
    output: &mut Plan,
    stats: &mut Stats,
) -> Result<(), StateError> {
    if output.requests.len() >= budget.requests
        || output.requests.len() == output.requests.capacity()
    {
        stats.blocked += 1;
        retry_handle(state, handle, Wait::Request);
        return Ok(());
    }
    output.requests.push(state.request_refresh_planned(handle)?);
    Ok(())
}

fn emit_patch<R>(
    state: &mut State<R>,
    handle: Handle,
    budget: Budget,
    output: &mut Plan,
    stats: &mut Stats,
    prepare: fn(&mut State<R>, Handle) -> Result<Patch, StateError>,
) -> Result<(), StateError> {
    if output.switches.len() >= budget.switches
        || output.switches.len() == output.switches.capacity()
    {
        stats.blocked += 1;
        retry_handle(state, handle, Wait::Switch);
        return Ok(());
    }
    output.switches.push(prepare(state, handle)?);
    Ok(())
}
