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
    let outside = !config.contains_root(root_of(chunk, config.max_lod()), target);
    let result = if matches!(resource, Phase::Refreshing(_)) {
        if outside || invalidated {
            cleanup_resource(state, handle, resource, outside, output, stats)
        } else {
            Ok(())
        }
    } else if matches!(resource, Phase::Replacement) {
        if outside || invalidated {
            state.discard_replacement(handle)
        } else {
            emit_patch(state, handle, budget, output, stats, State::prepare_replace)
        }
    } else if !outside && invalidated && !matches!(resource, Phase::Empty) {
        match resource {
            Phase::Visible => emit_refresh(state, handle, budget, output, stats),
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
                queue_handle(state, child);
            }
            cleanup_resource(state, handle, resource, outside, output, stats)
        } else {
            match resource {
                Phase::Empty => {
                    state.detach_empty(handle)?;
                    state.remove_empty(handle)
                }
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
                            State::prepare_activate,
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
            state.reserve_child(handle, octant).map(|_| ())
        } else if topology == Topology::Leaf {
            let ready = children.into_iter().flatten().all(|child| {
                state.node(child).is_some_and(|node| {
                    node.pending.is_none()
                        && !node.invalidated
                        && matches!(node.phase, ResourcePhase::Ready(_))
                })
            });
            if ready {
                emit_patch(state, handle, budget, output, stats, State::prepare_split)
            } else {
                Ok(())
            }
        } else {
            cleanup_resource(state, handle, resource, outside, output, stats)
        }
    } else if topology == Topology::Branch {
        if let Some(octant) = children.iter().position(Option::is_none) {
            state.reserve_child(handle, octant).map(|_| ())
        } else {
            for child in children.into_iter().flatten() {
                queue_handle(state, child);
            }
            match resource {
                Phase::Empty => emit_request(state, handle, budget, output, stats),
                Phase::Ready => {
                    let leaves = children.into_iter().flatten().all(|child| {
                        state.node(child).is_some_and(|node| {
                            node.topology == Topology::Leaf
                                && node.pending.is_none()
                                && !node.invalidated
                                && matches!(node.phase, ResourcePhase::Visible(_))
                        })
                    });
                    if leaves {
                        emit_patch(state, handle, budget, output, stats, State::prepare_merge)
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
        retry_handle(state, handle, Wait::Node);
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

fn cleanup_resource<R>(
    state: &mut State<R>,
    handle: Handle,
    phase: Phase,
    outside: bool,
    output: &mut Plan,
    stats: &mut Stats,
) -> Result<(), StateError> {
    match phase {
        Phase::Ready => state.retire_ready(handle),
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
            state.cancel(ticket)?;
            output.cancellations.push(ticket);
            Ok(())
        }
        Phase::Empty | Phase::Visible => Ok(()),
        Phase::Replacement => state.discard_replacement(handle),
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
