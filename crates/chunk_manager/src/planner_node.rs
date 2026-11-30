//! 按节点的资源和覆盖状态生成构建、替换或回收操作。
use super::*;

use crate::planner_policy::{Demand, Drain, Phase, child_demand, drain};

pub(super) fn advance_node<R>(
    state: &mut State<R>,
    handle: Handle,
    budget: Budget,
    output: &Plan,
    stats: &mut Stats,
) -> Result<(), StateError> {
    let Some(node) = state.node(handle) else {
        return Ok(());
    };
    let target = state.target.expect("规划已有目标");
    let config = *state.config();
    if node.pending.is_some() {
        state.schedule.frontier.clear(handle);
        return Ok(());
    }
    let chunk = node.chunk;
    let topology = node.topology;
    let resource = node.phase.phase();
    let children = node.children;
    let parent = node.parent;
    let invalidated = node.invalidated;
    let presented = node.presentation_index.is_none();
    let outside = state.outside_target_root(chunk);
    let split = !outside && config.should_split(chunk, target);
    let merging = || {
        parent.is_some_and(|p| {
            state.node(p).is_some_and(|n| {
                n.topology == Topology::Branch && !config.should_split(n.chunk, target)
            })
        })
    };
    let result = if outside {
        let leaf = topology == Topology::Leaf;
        let has_children = children.iter().any(Option::is_some);
        if !leaf && has_children {
            for child in children.into_iter().flatten() {
                if !state.schedule.queue.contains(child, u128::MAX) {
                    queue_handle(state, child);
                }
            }
        }
        match drain(resource, leaf, has_children) {
            Drain::Remove => Ok(Some(Job::Remove)),
            Drain::Cancel => Ok(Some(Job::Cancel)),
            Drain::Retire => state.retire_ready(handle, true).map(|()| None),
            Drain::DiscardReplacement => state.discard_replacement(handle, true).map(|()| None),
            Drain::Free => state.remove_outside_empty(handle).map(|()| None),
            Drain::Wait => Ok(None),
        }
    } else if matches!(resource, Phase::Refreshing | Phase::Replacement)
        && (invalidated || split || merging())
    {
        cleanup_resource(state, handle, resource)
    } else if matches!(resource, Phase::Refreshing) {
        Ok(None)
    } else if matches!(resource, Phase::Replacement) {
        Ok(Some(Job::Replace))
    } else if invalidated && matches!(resource, Phase::Requested | Phase::Ready) {
        cleanup_resource(state, handle, resource)
    } else if topology == Topology::Detached {
        let demand = if let Some(p) = parent {
            let n = state.node(p).ok_or(StateError::Hierarchy)?;
            child_demand(
                n.topology,
                n.presentation_index.is_none(),
                n.topology != Topology::Branch && config.should_split(n.chunk, target),
            )
        } else {
            Demand::Activate
        };
        match demand {
            Demand::WaitForParent => Ok(None),
            Demand::Release => {
                if children.iter().all(Option::is_none) && matches!(resource, Phase::Empty) {
                    state.remove_empty(handle).map(|()| None)
                } else {
                    for child in children.into_iter().flatten() {
                        queue_handle(state, child);
                    }
                    cleanup_resource(state, handle, resource)
                }
            }
            Demand::Activate | Demand::SplitChild => match resource {
                Phase::Empty => Ok(Some(Job::Build)),
                Phase::Ready if matches!(demand, Demand::Activate) => Ok(Some(Job::Activate)),
                _ => Ok(None),
            },
        }
    } else if split && topology == Topology::Leaf && !presented {
        Ok(None)
    } else if split {
        if let Some(octant) = children.iter().position(Option::is_none) {
            reserve_child(state, handle, octant, budget, output, stats)
        } else if topology == Topology::Leaf {
            if children_ready(state, children, true) {
                Ok(Some(Job::Split))
            } else {
                Ok(None)
            }
        } else {
            cleanup_resource(state, handle, resource)
        }
    } else if topology == Topology::Branch {
        if let Some(octant) = children.iter().position(Option::is_none) {
            reserve_child(state, handle, octant, budget, output, stats)
        } else {
            for child in children.into_iter().flatten() {
                queue_handle(state, child);
            }
            match resource {
                Phase::Empty => Ok(Some(Job::Build)),
                Phase::Ready => {
                    if children_ready(state, children, false) {
                        Ok(Some(Job::Merge))
                    } else {
                        Ok(None)
                    }
                }
                _ => Ok(None),
            }
        }
    } else if invalidated && !merging() {
        Ok(Some(Job::Refresh))
    } else {
        for child in children.into_iter().flatten() {
            queue_handle(state, child);
        }
        Ok(None)
    };
    if let Ok(Some(job)) = result {
        state.schedule.frontier.insert(handle, chunk, job);
        return Ok(());
    }
    state.schedule.frontier.clear(handle);
    if matches!(result, Err(StateError::Capacity)) {
        state.schedule.queue.discard(handle);
        state
            .schedule
            .retry
            .insert(handle, Wait::NodeSlots as u8 + chunk.lod - 1);
    } else if matches!(result, Err(StateError::RetirementFull)) {
        let family =
            !outside && !split && topology == Topology::Branch && matches!(resource, Phase::Ready);
        retry_handle(
            state,
            handle,
            if family {
                Wait::RetireFamily
            } else {
                Wait::RetireOne
            },
        );
    }
    result.map(|_| ())
}

fn reserve_child<R>(
    state: &mut State<R>,
    parent: Handle,
    octant: usize,
    budget: Budget,
    output: &Plan,
    stats: &mut Stats,
) -> Result<Option<Job>, StateError> {
    if !request_available(budget, output) {
        retry_handle(state, parent, Wait::Request);
        stats.blocked += 1;
        return Ok(None);
    }
    state.reserve_child(parent, octant).map(|_| None)
}

fn children_ready<R>(state: &State<R>, children: [Option<Handle>; 8], split: bool) -> bool {
    children.into_iter().all(|child| {
        child
            .and_then(|child| state.node(child))
            .is_some_and(|node| node.pending.is_none() && node.ready_for_exchange(split, true))
    })
}

fn cleanup_resource<R>(
    state: &mut State<R>,
    handle: Handle,
    phase: Phase,
) -> Result<Option<Job>, StateError> {
    match phase {
        Phase::Ready => state.retire_ready(handle, false).map(|()| None),
        Phase::Requested | Phase::Refreshing => Ok(Some(Job::Cancel)),
        Phase::Replacement => state.discard_replacement(handle, false).map(|()| None),
        _ => Ok(None),
    }
}
