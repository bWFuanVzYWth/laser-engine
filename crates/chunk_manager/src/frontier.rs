//! 各操作类别在独立的 64 叉页中保存就绪位置。堆项只携带空间前缀，跨暂停不保存可移动的槽号。
use crate::{Chunk, Handle, Target};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BinaryHeap},
    task::Poll,
};
use svdag_view::ZOrder20x3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Job {
    Build,
    Refresh,
    Activate,
    Replace,
    Split,
    Merge,
    Remove,
    Cancel,
}
impl Job {
    pub const ALL: [Self; 8] = [
        Self::Build,
        Self::Refresh,
        Self::Activate,
        Self::Replace,
        Self::Split,
        Self::Merge,
        Self::Remove,
        Self::Cancel,
    ];
}
// 高位目录按有符号 Morton 序排列，空间前缀在 BTreeMap 中是一段连续区间。
#[derive(Clone, Copy, Eq, PartialEq)]
struct MortonOrigin([i64; 3]);
impl Ord for MortonOrigin {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        // 最高差异位相同时，交错编码中 Z 的位高于 Y，Y 高于 X。
        let [x, y, z] = std::array::from_fn(|axis| (self.0[axis] ^ other.0[axis]).leading_zeros());
        let axis = if z <= x && z <= y {
            2
        } else if y <= x {
            1
        } else {
            0
        };
        self.0[axis].cmp(&other.0[axis])
    }
}
impl PartialOrd for MortonOrigin {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
type PageKey = (Job, u8, MortonOrigin);
const PAGE_BITS: u8 = 6;
const EDGE: i64 = 1 << PAGE_BITS;
fn page_origin(coords: [i64; 3]) -> MortonOrigin {
    MortonOrigin(coords.map(|v| v & !(EDGE - 1)))
}

fn slots(mut mask: u64) -> impl Iterator<Item = u8> {
    std::iter::from_fn(move || {
        if mask == 0 {
            return None;
        }
        let slot = mask.trailing_zeros() as u8;
        mask &= mask - 1;
        Some(slot)
    })
}

/// 三个 Morton 段依次选择 16³、4³ 和单点。只保留非零的 4³ 位图，
/// count 等于所有位图的置位数。同一位置由唯一就绪槽登记，插入和删除严格交替。
#[derive(Default)]
struct Page {
    leaves: BTreeMap<u16, u64>,
    count: usize,
}

impl Page {
    fn edit(&mut self, code: u64, add: bool) {
        let group = (code >> 6) as u16;
        let bit = 1 << (code & 63);
        let leaf = self.leaves.entry(group).or_default();
        debug_assert_eq!(*leaf & bit == 0, add);
        *leaf ^= bit;
        if *leaf == 0 {
            self.leaves.remove(&group);
        }
        self.count = if add { self.count + 1 } else { self.count - 1 };
    }

    // 每个非空 16³ 前缀仅查看第一个键，单步最多展开 64 项。
    fn root_mask(&self) -> u64 {
        let mut mask = 0;
        let mut start = 0;
        while let Some((&group, _)) = self.leaves.range(start..).next() {
            mask |= 1 << (group >> 6);
            start = (group | 63) + 1;
        }
        mask
    }

    fn children(&self, prefix: u16) -> impl Iterator<Item = u8> {
        let start = prefix << 6;
        self.leaves
            .range(start..start + 64)
            .map(|(&key, _)| (key & 63) as u8)
    }
}

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
struct Region {
    distance: u128,
    lod: u8,
    origin: [i64; 3],
    job: Job,
    bits: u8,
    prefix: u16,
}
impl Region {
    fn new(origin: [i64; 3], bits: u8, lod: u8, job: Job, prefix: u16, target: Target) -> Self {
        let scale = 1i128 << lod;
        let edge = (1i128 << bits) * scale;
        let mut distance = 0u128;
        for (cell, eye) in origin.into_iter().zip(target.coords()) {
            let lo = i128::from(cell) * scale;
            let eye = i128::from(eye);
            let delta = crate::priority::axis_gap(eye, lo, lo + edge);
            distance = crate::priority::add_squared_gap(distance, delta);
        }
        Self {
            distance,
            lod,
            origin,
            job,
            bits,
            prefix,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Location {
    Slot(usize),
    Spatial(Chunk),
}

// 同一目标下按槽索引摘除任意堆项。一个槽只占一个位置，连续家族唤醒不会留下旧优先级。
type Ranked = (u128, u8, [i64; 3], usize);
#[derive(Default)]
struct RankedHeap(Vec<Ranked>);
impl RankedHeap {
    fn fix(&mut self, mut i: usize, positions: &mut [usize]) {
        let entry = self.0[i];
        while i != 0 {
            let p = (i - 1) / 2;
            if self.0[p] <= entry {
                break;
            }
            self.0[i] = self.0[p];
            positions[self.0[i].3] = i;
            i = p;
        }
        while 2 * i + 1 < self.0.len() {
            let mut child = 2 * i + 1;
            if child + 1 < self.0.len() && self.0[child + 1] < self.0[child] {
                child += 1;
            }
            if entry <= self.0[child] {
                break;
            }
            self.0[i] = self.0[child];
            positions[self.0[i].3] = i;
            i = child;
        }
        self.0[i] = entry;
        positions[entry.3] = i;
    }
    fn insert(&mut self, entry: Ranked, positions: &mut [usize]) {
        self.0.push(entry);
        self.fix(self.0.len() - 1, positions);
    }
    fn remove(&mut self, slot: usize, positions: &mut [usize]) {
        let i = positions[slot];
        self.0.swap_remove(i);
        if i < self.0.len() {
            self.fix(i, positions);
        }
    }
}
#[derive(Default)]
pub(crate) struct Frontier {
    pages: BTreeMap<PageKey, Page>,
    target: Option<Target>,
    ranked: [RankedHeap; 8],
    positions: Vec<usize>,
    spatial: u8,
    slots: Vec<Option<(Chunk, Job)>>,
    active_jobs: u8,
    page_counts: [[usize; 31]; 8],
    occupied_lods: [u32; 8],
    heap: BinaryHeap<Reverse<Region>>,
    // 搜索停在第一个可发行项。删点暂留在堆中，出队时由状态校验。
    query: Option<(Target, u8)>,
}
impl Frontier {
    pub fn reserve(&mut self, capacity: usize) -> Result<(), std::collections::TryReserveError> {
        self.positions
            .try_reserve_exact(capacity - self.positions.len())?;
        self.slots.try_reserve_exact(capacity - self.slots.len())
    }
    pub fn grow(&mut self, capacity: usize) {
        self.slots.resize(capacity, None);
        self.positions.resize(capacity, 0);
    }
    pub fn bytes(&self) -> usize {
        self.positions.capacity() * size_of::<usize>()
            + self
                .ranked
                .iter()
                .map(|q| q.0.capacity() * size_of::<(u128, u8, [i64; 3], usize)>())
                .sum::<usize>()
            + self.slots.capacity() * size_of::<Option<(Chunk, Job)>>()
            + self.heap.capacity() * size_of::<Region>()
            + self
                .pages
                .values()
                .map(|p| size_of::<(PageKey, Page)>() + p.leaves.len() * size_of::<(u16, u64)>())
                .sum::<usize>()
    }
    pub fn has(&self, j: Job) -> bool {
        self.active_jobs & (1 << j as u8) != 0
    }
    pub fn pending(&self) -> bool {
        self.active_jobs != 0
    }
    fn edit(&mut self, c: Chunk, job: Job, add: bool) {
        let key = (job, c.lod, page_origin(c.coord));
        let p = self.pages.entry(key).or_default();
        if add {
            if p.count == 0 {
                self.page_counts[job as usize][c.lod as usize] += 1;
                self.occupied_lods[job as usize] |= 1 << c.lod;
                self.active_jobs |= 1 << job as u8;
            }
            if self
                .query
                .is_some_and(|(_, mask)| mask & (1 << job as u8) != 0)
            {
                self.query = None;
            }
        } else if p.count == 1 {
            let count = &mut self.page_counts[job as usize][c.lod as usize];
            *count -= 1;
            if *count == 0 {
                let levels = &mut self.occupied_lods[job as usize];
                *levels &= !(1 << c.lod);
                if *levels == 0 {
                    self.active_jobs &= !(1 << job as u8);
                }
            }
            self.pages.remove(&key);
            return;
        }
        let [x, y, z] = c.coord.map(|v| v.rem_euclid(EDGE) as u32);
        p.edit(ZOrder20x3::encode(x, y, z).unwrap().value(), add);
    }
    pub fn clear(&mut self, h: Handle) {
        if let Some((c, j)) = self.slots[h.slot()].take() {
            if self.target.is_some() && self.spatial & (1 << j as u8) == 0 {
                self.ranked[j as usize].remove(h.slot(), &mut self.positions);
            }
            self.edit(c, j, false);
            if !self.has(j) {
                self.ranked[j as usize].0.clear();
                self.spatial &= !(1 << j as u8);
            }
        }
    }
    pub fn insert(&mut self, h: Handle, c: Chunk, j: Job) {
        if self.slots[h.slot()] == Some((c, j)) {
            return;
        }
        self.clear(h);
        self.slots[h.slot()] = Some((c, j));
        self.edit(c, j, true);
        if let Some(target) = self.target
            && self.spatial & (1 << j as u8) == 0
        {
            let q = &mut self.ranked[j as usize];
            q.insert(
                (
                    Region::new(c.coord, 0, c.lod, j, 0, target).distance,
                    c.lod,
                    c.coord,
                    h.slot(),
                ),
                &mut self.positions,
            );
        }
    }
    pub fn job(&self, h: Handle) -> Option<Job> {
        self.slots[h.slot()].map(|pair| pair.1)
    }
    pub fn move_to(&mut self, target: Target) {
        if self.target == Some(target) {
            return;
        }
        self.target = Some(target);
        self.query = None;
        self.spatial = self.active_jobs;
        for heap in &mut self.ranked {
            heap.0.clear();
        }
    }

    pub fn nearest(
        &mut self,
        target: Target,
        allowed: u8,
        has_time: &mut impl FnMut() -> bool,
    ) -> Poll<Option<(Location, Job)>> {
        let mut best = None;
        let mut jobs = allowed & self.active_jobs & !self.spatial;
        while jobs != 0 {
            let job = Job::ALL[jobs.trailing_zeros() as usize];
            jobs &= jobs - 1;
            if let Some(&(dist, lod, coords, slot)) = self.ranked[job as usize].0.first() {
                let key = (dist, lod, coords, job, slot);
                if best.is_none_or(|k| key < k) {
                    best = Some(key);
                }
            }
        }
        let ranked = best.map(|(_, _, _, job, slot)| (Location::Slot(slot), job));
        let mask = allowed & self.spatial;
        if mask == 0 {
            return Poll::Ready(ranked);
        }
        if self.query != Some((target, mask)) {
            self.seed_search(target, mask);
            self.query = Some((target, mask));
        }
        while let Some(&Reverse(r)) = self.heap.peek() {
            if best.is_some_and(|key| key <= (r.distance, r.lod, r.origin, r.job, 0)) {
                break;
            }
            if !has_time() {
                return Poll::Pending;
            }
            self.heap.pop();
            if r.bits == 0 {
                return Poll::Ready(Some((
                    Location::Spatial(Chunk::new(r.origin, r.lod)),
                    r.job,
                )));
            }
            if r.bits > PAGE_BITS {
                self.expand_directory(r, target);
                continue;
            }
            // 暂停期间删除可使页或子树消失。重新按前缀定位，插入已使整个查询失效。
            let Some(page) = self.pages.get(&(r.job, r.lod, page_origin(r.origin))) else {
                continue;
            };
            if r.bits == PAGE_BITS && page.count <= 16 {
                for (&group, &leaf) in &page.leaves {
                    for slot in slots(leaf) {
                        let code = (u64::from(group) << 6) | u64::from(slot);
                        let (x, y, z) = ZOrder20x3::from_value(code).unwrap().decode();
                        let [ox, oy, oz] = r.origin;
                        let origin = [ox | i64::from(x), oy | i64::from(y), oz | i64::from(z)];
                        self.heap
                            .push(Reverse(Region::new(origin, 0, r.lod, r.job, 0, target)));
                    }
                }
                continue;
            }
            let bits = r.bits - 2;
            let push = |slot| {
                let origin = child_origin(r.origin, bits, slot);
                let prefix = if bits == 0 {
                    0
                } else {
                    (r.prefix << 6) | u16::from(slot)
                };
                self.heap.push(Reverse(Region::new(
                    origin, bits, r.lod, r.job, prefix, target,
                )));
            };
            match r.bits {
                PAGE_BITS => slots(page.root_mask()).for_each(push),
                4 => page.children(r.prefix).for_each(push),
                2 => {
                    if let Some(&leaf) = page.leaves.get(&r.prefix) {
                        slots(leaf).for_each(push);
                    }
                }
                _ => unreachable!(),
            }
        }
        Poll::Ready(ranked)
    }

    fn expand_directory(&mut self, r: Region, target: Target) {
        use std::ops::Bound::{Excluded, Included};
        let key = |coords| (r.job, r.lod, MortonOrigin(coords));
        let bits = r.bits - 2;
        let mask = ((1u64 << bits) - 1) as i64;
        let hi = r
            .origin
            .map(|v| (i128::from(v) + (1i128 << r.bits) - 1) as i64);
        let end = Included(key(hi));
        let mut start = Included(key(r.origin));
        // Morton 序中子区域连续。直接跳到下一个有页的子区，省去对空槽的区间查找。
        while let Some((&(_, _, first), _)) = self.pages.range((start, end)).next() {
            let upper = key(first.0.map(|v| v | mask));
            let last = self
                .pages
                .range((Included((r.job, r.lod, first)), Included(upper)))
                .next_back()
                .unwrap()
                .0
                .2;
            self.heap
                .push(Reverse(directory_region(r.job, r.lod, first, last, target)));
            if upper == key(hi) {
                break;
            }
            start = Excluded(upper);
        }
    }

    fn seed_search(&mut self, target: Target, mask: u8) {
        self.heap.clear();
        for job in Job::ALL {
            if mask & (1 << job as u8) == 0 {
                continue;
            }
            let mut levels = self.occupied_lods[job as usize];
            while levels != 0 {
                let lod = levels.trailing_zeros() as u8;
                levels &= levels - 1;
                let count = self.page_counts[job as usize][lod as usize];
                if count <= 8 {
                    let start = (job, lod, MortonOrigin([i64::MIN; 3]));
                    let end = (job, lod, MortonOrigin([i64::MAX; 3]));
                    for (key, _) in self.pages.range(start..=end) {
                        self.heap.push(Reverse(Region::new(
                            key.2.0, PAGE_BITS, lod, job, 0, target,
                        )));
                    }
                } else {
                    let mut range = self.pages.range(
                        (job, lod, MortonOrigin([i64::MIN; 3]))
                            ..=(job, lod, MortonOrigin([i64::MAX; 3])),
                    );
                    if let Some((first, _)) = range.next() {
                        let last = range.next_back().map_or(first, |(key, _)| key);
                        self.heap
                            .push(Reverse(directory_region(job, lod, first.2, last.2, target)));
                    }
                }
            }
        }
    }
}

fn child_origin(parent: [i64; 3], bits: u8, slot: u8) -> [i64; 3] {
    std::array::from_fn(|axis| {
        let offset = ((slot >> axis) & 1) | ((slot >> (axis + 2)) & 2);
        (i128::from(parent[axis]) + (i128::from(offset) << bits)) as i64
    })
}
fn directory_region(
    job: Job,
    lod: u8,
    first: MortonOrigin,
    last: MortonOrigin,
    target: Target,
) -> Region {
    let different = (0..3)
        .map(|i| (first.0[i] ^ last.0[i]) as u64)
        .fold(0, |a, b| a | b);
    let shared = ((64 - different.leading_zeros()) as u8)
        .next_multiple_of(2)
        .max(PAGE_BITS);
    let origin = if shared == 64 {
        [i64::MIN; 3]
    } else {
        first.0.map(|v| v & !((1u64 << shared) - 1) as i64)
    };
    Region::new(origin, shared, lod, job, 0, target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Config;
    fn nearest(
        frontier: &mut Frontier,
        target: Target,
        mask: u8,
        time: &mut impl FnMut() -> bool,
    ) -> Poll<Option<(Chunk, Job)>> {
        frontier.nearest(target, mask, time).map(|item| {
            item.map(|(location, job)| {
                let chunk = match location {
                    Location::Spatial(c) => c,
                    Location::Slot(s) => frontier.slots[s].unwrap().0,
                };
                (chunk, job)
            })
        })
    }
    #[test]
    fn all_page_paths_round_trip_and_clear() {
        let mut page = Page::default();
        for code in 0..1 << 18 {
            page.edit(code, true);
        }
        let base = [-64, 0, 64];
        assert_eq!(page.count, 64 * 64 * 64);
        assert_eq!(page.root_mask(), u64::MAX);
        for a in slots(page.root_mask()) {
            let block = child_origin(base, 4, a);
            assert!(page.children(a.into()).eq(0..64));
            for b in page.children(a.into()) {
                let group = (u16::from(a) << 6) | u16::from(b);
                let leaf = child_origin(block, 2, b);
                assert_eq!(page.leaves[&group], u64::MAX);
                for slot in slots(page.leaves[&group]) {
                    let [x, y, z] = child_origin(leaf, 0, slot).map(|v| v.rem_euclid(EDGE) as u32);
                    let code = ZOrder20x3::encode(x, y, z).unwrap().value();
                    assert_eq!(code, (u64::from(group) << 6) | u64::from(slot));
                }
            }
        }
        // 先清除各 4³ 子树中除最高位外的所有点，最后逐个摘掉空前缀。
        for slot in 0..64 {
            for group in 0..4096 {
                page.edit((group << 6) | slot, false);
            }
            if slot < 63 {
                assert_eq!(page.root_mask(), u64::MAX);
                assert_eq!(page.leaves.len(), 4096);
            }
        }
        assert_eq!(page.count, 0);
        assert_eq!(page.root_mask(), 0);
        assert!(page.leaves.is_empty());
    }

    #[test]
    fn dense_page_drained_across_deadlines_matches_linear_search() {
        let mut frontier = Frontier::default();
        let mut entries = Vec::new();
        let cfg = Config::new(1, 4).unwrap();
        let target = Target::new([-31, 32, 17]).unwrap();
        frontier.grow(512);
        for index in 0..512 {
            let code = (index * 40503) & ((1 << 18) - 1);
            let (x, y, z) = ZOrder20x3::from_value(code as u64).unwrap().decode();
            let c = Chunk::new([i64::from(x) - 64, i64::from(y), i64::from(z)], 0);
            let h = Handle {
                index,
                generation: 1.try_into().unwrap(),
            };
            frontier.insert(h, c, Job::Build);
            entries.push((h, c));
        }
        frontier.move_to(target);
        entries.sort_unstable_by_key(|&(_, c)| (cfg.distance2(c, target), c.coord));
        for (h, c) in entries {
            // 每次只展开一个前缀，删除已发项后在原堆上继续。
            let next = (0..2048).find_map(|_| {
                let mut once = Some(());
                match nearest(&mut frontier, target, u8::MAX, &mut || {
                    once.take().is_some()
                }) {
                    Poll::Ready(candidate) => candidate,
                    Poll::Pending => None,
                }
            });
            assert_eq!(next, Some((c, Job::Build)));
            frontier.clear(h);
        }
        assert!(frontier.pages.is_empty());
        assert!(!frontier.pending());
    }

    #[test]
    fn paused_search_resumes_and_restarts_after_page_replacement() {
        let mut frontier = Frontier::default();
        let n = 144;
        frontier.grow(n + 2);
        let handle = |index| Handle {
            index,
            generation: 1.try_into().unwrap(),
        };
        for i in 0..n {
            frontier.insert(
                handle(i),
                Chunk::new([(i % 12) as i64, (i / 12) as i64, 0], 0),
                Job::Build,
            );
        }
        let last = Chunk::new([128, 0, 0], 0);
        frontier.insert(handle(n + 1), last, Job::Build);
        let target = Target::new([0; 3]).unwrap();
        frontier.move_to(target);
        let far = Chunk::new([100, 0, 0], 0);
        frontier.insert(handle(n), far, Job::Refresh);
        let step = |frontier: &mut Frontier| {
            let mut one = Some(());
            nearest(frontier, target, u8::MAX, &mut || one.take().is_some())
        };
        // 分两步展开 64³ 和 16³ 前缀。暂停期间整页替换必须使未展开的前缀失效。
        for _ in 0..2 {
            assert_eq!(step(&mut frontier), Poll::Pending);
        }
        for i in 0..n {
            frontier.clear(handle(i));
        }
        let near = Chunk::new([-1, 0, 0], 0);
        frontier.insert(handle(0), near, Job::Build);
        for (h, candidate) in [
            (handle(0), (near, Job::Build)),
            (handle(n), (far, Job::Refresh)),
            (handle(n + 1), (last, Job::Build)),
        ] {
            assert_eq!(
                (0..20).find_map(|_| match step(&mut frontier) {
                    Poll::Ready(candidate) => candidate,
                    Poll::Pending => None,
                }),
                Some(candidate)
            );
            frontier.clear(h);
        }
        assert!(!frontier.pending());
    }

    #[test]
    fn signed_directory_pages_and_changing_quotas_match_linear_search() {
        let mut frontier = Frontier::default();
        let n = 384;
        frontier.reserve(n).unwrap();
        frontier.grow(n);
        let cfg = Config::new(17, 4).unwrap();
        let mut entries = Vec::new();
        for i in 0..n {
            let t = i as i64;
            let coord = [
                ((t * 83) % 61 - 31) * 1_048_577,
                (t % 3 - 1) * 64,
                (t % 17 - 8) * 65,
            ];
            let chunk = Chunk::new(coord, (t % 17) as u8);
            let job = Job::ALL[i % 8];
            let h = Handle {
                index: i,
                generation: 1.try_into().unwrap(),
            };
            entries.push((h, chunk, job));
            frontier.insert(h, chunk, job);
        }
        for step in 0..n {
            let v = step as i64;
            let target = Target::new([157 * v - 16000, 800 - v, 55]).unwrap();
            frontier.move_to(target);
            let allowed = if entries.iter().any(|e| e.2 == Job::Split) && step % 2 == 0 {
                1 << Job::Split as u8
            } else {
                u8::MAX
            };
            let index = entries
                .iter()
                .enumerate()
                .filter(|(_, e)| allowed & (1 << e.2 as u8) != 0)
                .min_by_key(|(_, e)| (cfg.distance2(e.1, target), e.1.lod, e.1.coord, e.2))
                .unwrap()
                .0;
            let (h, c, j) = entries.swap_remove(index);
            assert_eq!(
                nearest(&mut frontier, target, allowed, &mut || true),
                Poll::Ready(Some((c, j)))
            );
            frontier.clear(h);
        }
        assert!(!frontier.pending());
    }
}
