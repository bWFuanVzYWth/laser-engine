//! 请求代次和资源所有权。刷新完成只产生替换候选，旧可见资源直到提交才转移。
use crate::planner_policy::Phase;
use std::num::NonZeroU64;
use vstd::prelude::*;
verus! {

/// 带槽代号的区块句柄；槽复用不会使旧句柄重新有效。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Handle {
    pub(crate) index: usize,
    pub(crate) generation: NonZeroU64,
}

impl Handle {
    /// 返回所属状态内的槽索引，可用于长度为配置容量的临时位图。
    ///
    /// 槽可复用；跨批缓存须同时保存完整句柄并校验代号，或在每批清空位图。
    /// 索引不延长节点有效期，也不能在另一份状态中解释。
    pub const fn slot(self) -> usize {
        self.index
    }
}

/// 一次构建请求的代号；相机移动不使它失效。
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Ticket {
    pub(crate) handle: Handle,
    pub(crate) generation: u64,
}

pub(crate) enum ResourcePhase<R> {
    Empty,
    Requested(Ticket),
    Ready(R),
    Visible(R),
    Refreshing { current: R, ticket: Ticket },
    Replacement { current: R, next: R },
}

impl<R> ResourcePhase<R> {
    pub(crate) fn phase(&self) -> Phase {
        match self {
            ResourcePhase::Empty => Phase::Empty,
            ResourcePhase::Requested(_) => Phase::Requested,
            ResourcePhase::Ready(_) => Phase::Ready,
            ResourcePhase::Visible(_) => Phase::Visible,
            ResourcePhase::Refreshing { .. } => Phase::Refreshing,
            ResourcePhase::Replacement { .. } => Phase::Replacement,
        }
    }
}

impl Ticket {
    pub(crate) open spec fn key(self) -> (usize, u64, u64) {
        (self.handle.index, self.handle.generation.get(), self.generation)
    }

    #[inline(always)]
    fn same(self, b: Ticket) -> (yes: bool)
        ensures
            yes == (self.key() == b.key()),
    {
        self.generation == b.generation && self.handle.index == b.handle.index
            && self.handle.generation.get() == b.handle.generation.get()
    }
}

impl<R> ResourcePhase<R> {
    pub(crate) open spec fn active(&self) -> Option<(usize, u64, u64)> {
        match self {
            Self::Requested(t) => Some(t.key()),
            Self::Refreshing { ticket, .. } => Some(ticket.key()),
            _ => None,
        }
    }

    pub(crate) open spec fn shown(&self) -> Option<R> {
        match self {
            Self::Visible(r) => Some(*r),
            Self::Refreshing { current, .. } => Some(*current),
            Self::Replacement { current, .. } => Some(*current),
            _ => None,
        }
    }

    #[inline(always)]
    fn take(&mut self) -> (r: Self)
        ensures
            r == *old(self),
            *final(self) is Empty,
    {
        let mut v = Self::Empty;
        std::mem::swap(self, &mut v);
        v
    }

    #[inline(always)]
    fn accepts(&self, t: Ticket) -> (ok: bool)
        ensures
            ok == (self.active() == Some(t.key())),
    {
        match self {
            Self::Requested(a) => a.same(t),
            Self::Refreshing { ticket, .. } => ticket.same(t),
            _ => false,
        }
    }

    #[inline(always)]
    pub(crate) fn complete(&mut self, t: Ticket, value: R) -> (out: Result<(), R>)
        ensures
            out.is_ok() == (old(self).active() == Some(t.key())),
            final(self).shown() == old(self).shown(),
            out.is_err() ==> *final(self) == *old(self) && out == Result::<(), R>::Err(value),
            out.is_ok() ==> final(self).active().is_none() && (match old(self).shown() {
                None => *final(self) == Self::Ready(value),
                Some(r) => *final(self) == Self::Replacement { current: r, next: value },
            }),
    {
        if !self.accepts(t) {
            return Err(value);
        }
        let next = match self.take() {
            Self::Requested(_) => Self::Ready(value),
            Self::Refreshing { current, .. } => Self::Replacement { current, next: value },
            _ => unreachable!(),
        };
        *self = next;
        Ok(())
    }

    #[inline(always)]
    pub(crate) fn stop(&mut self, t: Ticket, only_refresh: bool) -> (ok: bool)
        ensures
            ok == (old(self).active() == Some(t.key()) && (!only_refresh || old(
                self,
            ).shown().is_some())),
            !ok ==> *final(self) == *old(self),
            final(self).shown() == old(self).shown(),
            ok ==> *final(self) == match old(self).shown() {
                Some(r) => Self::Visible(r),
                None => Self::Empty,
            },
    {
        if !self.accepts(t) || (only_refresh && !matches!(self, Self::Refreshing { .. })) {
            return false;
        }
        let next = match self.take() {
            Self::Requested(_) => Self::Empty,
            Self::Refreshing { current, .. } => Self::Visible(current),
            _ => unreachable!(),
        };
        *self = next;
        true
    }

    #[inline(always)]
    pub(crate) fn publish_replacement(&mut self) -> (retired: R)
        requires
            *old(self) is Replacement,
        ensures
            *old(self) == (Self::Replacement {
                current: retired,
                next: final(self).shown().unwrap(),
            }),
            *final(self) is Visible,
    {
        let (current, next) = match self.take() {
            Self::Replacement { current, next } => (current, next),
            _ => unreachable!(),
        };
        *self = Self::Visible(next);
        current
    }
}

pub(crate) struct Slot<N> {
    pub(crate) generation: u64,
    pub(crate) occupied_index: usize,
    pub(crate) node: Option<N>,
}

impl<N> Slot<N> {
    #[inline(always)]
    pub(crate) fn lookup(&self, h: Handle) -> (r: Option<&N>)
        ensures
            r.is_some() == (self.generation == h.generation.get() && self.node.is_some()),
            r matches Some(n) ==> self.node == Some(*n),
    {
        if self.generation == h.generation.get() {
            self.node.as_ref()
        } else {
            None
        }
    }

    #[inline(always)]
    pub(crate) fn lookup_mut(&mut self, h: Handle) -> (r: Option<&mut N>)
        ensures
            r.is_some() == (old(self).generation == h.generation.get() && old(self).node.is_some()),
            final(self).generation == old(self).generation,
            final(self).occupied_index == old(self).occupied_index,
            r matches Some(n) ==> old(self).node == Some(*n) && final(self).node == Some(*final(n)),
            r.is_none() ==> *final(self) == *old(self),
    {
        if self.generation == h.generation.get() {
            self.node.as_mut()
        } else {
            None
        }
    }
}

#[inline(always)]
pub(crate) fn version(base: u64, offset: u64) -> (v: u64)
    requires
        base + offset < u64::MAX,
    ensures
        v == base + offset + 1,
{
    base + offset + 1
}

} // verus!
