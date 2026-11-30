//! 规划与准备发布共用的家族条件，以及域外节点的清退决策。
use vstd::prelude::*;

verus! {

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Topology {
    Detached,
    Leaf,
    Branch,
}

#[derive(Clone, Copy)]
pub(crate) enum Phase {
    Empty,
    Requested,
    Ready,
    Visible,
    Refreshing,
    Replacement,
}

// 细化的新八子必须有效。合并时即将退役的八子可以继续显示旧资源。
#[inline(always)]
pub(crate) fn child_ready(
    topology: Topology,
    phase: Phase,
    dirty: bool,
    presented: bool,
    split: bool,
    allow_dirty_outgoing: bool,
) -> (ready: bool)
    ensures
        ready == if split {
            topology is Detached && phase is Ready && !dirty
        } else {
            topology is Leaf && phase is Visible && presented && (!dirty || allow_dirty_outgoing)
        },
{
    if split {
        matches!(topology,Topology::Detached) && matches!(phase,Phase::Ready) && !dirty
    } else {
        matches!(topology,Topology::Leaf) && matches!(phase,Phase::Visible) && presented && (!dirty
            || allow_dirty_outgoing)
    }
}

pub(crate) enum Demand {
    Activate,
    SplitChild,
    WaitForParent,
    Release,
}

// 已经分支的父节点必须先补齐缺口，即使本轮目标要求合并。
#[inline(always)]
pub(crate) fn child_demand(parent: Topology, presented: bool, split: bool) -> (d: Demand)
    ensures
        (d is Activate) == (parent is Branch),
        (d is SplitChild) == (parent is Leaf && presented && split),
        (d is Release) == (!(parent is Branch) && !split),
        (d is WaitForParent) == (split && (parent is Detached || (parent is Leaf && !presented))),
{
    match parent {
        Topology::Branch => Demand::Activate,
        _ if !split => Demand::Release,
        Topology::Leaf if presented => Demand::SplitChild,
        _ => Demand::WaitForParent,
    }
}

pub(crate) enum Drain {
    Remove,
    Cancel,
    Retire,
    DiscardReplacement,
    Free,
    Wait,
}

// 这里只接收已经解锁的节点。所有分支都不需要新的构建或细分资源。
#[inline(always)]
pub(crate) fn drain(phase: Phase, leaf: bool, has_children: bool) -> (action: Drain)
    ensures
        (action is Remove) == (leaf && phase is Visible),
        (action is Cancel) == (phase is Requested || phase is Refreshing),
        (action is Retire) == (phase is Ready),
        (action is DiscardReplacement) == (phase is Replacement),
        (action is Free) == (phase is Empty && !leaf && !has_children),
{
    match phase {
        Phase::Requested | Phase::Refreshing => Drain::Cancel,
        Phase::Ready => Drain::Retire,
        Phase::Replacement => Drain::DiscardReplacement,
        Phase::Visible if leaf => Drain::Remove,
        Phase::Empty if !leaf && !has_children => Drain::Free,
        _ => Drain::Wait,
    }
}

} // verus!
