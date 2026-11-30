use crate::Handle;

use std::num::NonZeroU64;

// 槽索引小于 Vec 的长度，usize::MAX 可作链表终点。
const END: usize = usize::MAX;

#[derive(Clone, Copy)]
struct Link {
    generation: Option<NonZeroU64>,
    previous: usize,
    next: usize,
    bucket: u8,
}

impl Default for Link {
    fn default() -> Self {
        Self {
            generation: None,
            previous: END,
            next: END,
            bucket: 0,
        }
    }
}

// 每槽至多一个队列项；覆盖旧代号时直接摘链，不累积过期项。
// 桶区分内部等待条件，就绪操作由空间索引排序。
pub(crate) struct WorkQueue {
    links: Vec<Link>,
    heads: [usize; 128],
    tails: [usize; 128],
    occupied: u128,
    len: usize,
}

impl WorkQueue {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            links: vec![Link::default(); capacity],
            heads: [END; 128],
            tails: [END; 128],
            occupied: 0,
            len: 0,
        }
    }

    pub(crate) const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub(crate) fn reserved_bytes(&self) -> usize {
        self.links.capacity() * std::mem::size_of::<Link>()
    }

    pub(crate) fn insert(&mut self, handle: Handle, bucket: u8) {
        let index = handle.index;
        if self.links[index].generation == Some(handle.generation)
            && self.links[index].bucket == bucket
        {
            return;
        }
        self.remove(index);
        let previous = self.tails[bucket as usize];
        self.links[index] = Link {
            generation: Some(handle.generation),
            previous,
            next: END,
            bucket,
        };
        if previous != END {
            self.links[previous].next = index;
        } else {
            self.heads[bucket as usize] = index;
        }
        self.tails[bucket as usize] = index;
        self.occupied |= 1_u128 << bucket;
        self.len += 1;
    }

    pub(crate) fn pop(&mut self) -> Option<(Handle, u8)> {
        self.pop_mask(u128::MAX)
    }

    pub(crate) const fn has_mask(&self, mask: u128) -> bool {
        self.occupied & mask != 0
    }

    pub(crate) fn reserve_capacity(
        &mut self,
        capacity: usize,
    ) -> Result<(), std::collections::TryReserveError> {
        self.links
            .try_reserve_exact(capacity.saturating_sub(self.links.len()))
    }

    pub(crate) fn grow_capacity(&mut self, capacity: usize) {
        self.links.resize(capacity, Link::default());
    }

    pub(crate) fn pop_mask(&mut self, mask: u128) -> Option<(Handle, u8)> {
        let occupied = self.occupied & mask;
        if occupied == 0 {
            return None;
        }
        let bucket = occupied.trailing_zeros() as usize;
        let index = self.heads[bucket];
        let handle = Handle {
            index,
            generation: self.links[index].generation.expect("队列项拥有代号"),
        };
        self.remove(index);
        Some((handle, bucket as u8))
    }

    pub(crate) fn contains(&self, handle: Handle, mask: u128) -> bool {
        let link = &self.links[handle.index];
        link.generation == Some(handle.generation) && mask & (1_u128 << link.bucket) != 0
    }

    pub(crate) fn discard(&mut self, handle: Handle) {
        if self.links[handle.index].generation == Some(handle.generation) {
            self.remove(handle.index);
        }
    }

    fn remove(&mut self, index: usize) {
        let link = self.links[index];
        if link.generation.is_none() {
            return;
        }
        if link.previous != END {
            self.links[link.previous].next = link.next;
        } else {
            self.heads[link.bucket as usize] = link.next;
        }
        if link.next != END {
            self.links[link.next].previous = link.previous;
        } else {
            self.tails[link.bucket as usize] = link.previous;
        }
        if self.heads[link.bucket as usize] == END {
            self.occupied &= !(1_u128 << link.bucket);
        }
        self.links[index].generation = None;
        self.len -= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handle(index: usize, generation: u64) -> Handle {
        Handle {
            index,
            generation: generation.try_into().unwrap(),
        }
    }

    #[test]
    fn nearer_buckets_precede_farther_buckets() {
        let mut queue = WorkQueue::new(4);
        queue.insert(handle(0, 1), 5);
        queue.insert(handle(1, 2), 1);
        queue.insert(handle(2, 3), 1);
        assert_eq!(queue.pop(), Some((handle(1, 2), 1)));
        assert_eq!(queue.pop(), Some((handle(2, 3), 1)));
        assert_eq!(queue.pop(), Some((handle(0, 1), 5)));
        assert!(queue.is_empty());
    }

    #[test]
    fn slot_reuse_replaces_its_old_queue_entry() {
        let mut queue = WorkQueue::new(1);
        queue.insert(handle(0, 1), 3);
        queue.insert(handle(0, 2), 7);
        assert_eq!(queue.pop(), Some((handle(0, 2), 7)));
        assert!(queue.is_empty());
    }
}
