//! 各操作类别在独立的 64 叉页中保存就绪位置。堆项携带世界前缀，允许共享的物理节点多次出现。
use crate::{Chunk, Handle, Target};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BinaryHeap},
    task::Poll,
};
use svdag::{Child, DagPage, NodeRef, SetCell, ZOrder20x3};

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
        let axis = (0..3)
            .max_by_key(|&axis| {
                (
                    u64::BITS - ((self.0[axis] ^ other.0[axis]) as u64).leading_zeros(),
                    axis,
                )
            })
            .unwrap();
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

#[derive(Default)]
struct Changes {
    changed: u64,
    set: u64,
}

#[derive(Default)]
struct Page {
    data: Option<Box<DagPage>>,
    // 每个原生叶节点占一个条目。changed 记录相对已提交页的翻转，set 给出新值。
    edits: BTreeMap<u16, Changes>,
    count: usize,
}

impl Page {
    fn toggle(&mut self, code: u64, add: bool) {
        let group = (code >> 6) as u16;
        let bit = 1 << (code & 63);
        let entry = self.edits.entry(group).or_default();
        entry.changed ^= bit;
        if add {
            entry.set |= bit;
        } else {
            entry.set &= !bit;
        }
        if entry.changed == 0 {
            self.edits.remove(&group);
        }
    }

    fn changes(&self) -> impl Iterator<Item = SetCell> {
        self.edits.iter().flat_map(|(&group, changes)| {
            let mut bits = changes.changed;
            std::iter::from_fn(move || {
                if bits == 0 {
                    return None;
                }
                let slot = bits.trailing_zeros();
                bits &= bits - 1;
                let code = (u64::from(group) << 6) | u64::from(slot);
                Some(SetCell {
                    path: ZOrder20x3::from_value(code).unwrap(),
                    data: ((changes.set >> slot) & 1) as u32,
                })
            })
        })
    }

    fn sync_batch(&mut self, batch: &mut Vec<SetCell>) -> Result<bool, svdag::Error> {
        if self.edits.is_empty() {
            return Ok(true);
        }
        if self.data.is_none() {
            self.data = Some(Box::new(DagPage::new()?));
        }
        batch.clear();
        batch.extend(self.changes().take(64));
        self.data.as_mut().unwrap().set_cells(batch)?;
        let last = batch.last().unwrap().path.value();
        let last_group = (last >> 6) as u16;
        while let Some(mut first) = self.edits.first_entry() {
            if *first.key() == last_group {
                // 包含末项在内的前缀已提交。分两次移位以涵盖第 63 位。
                first.get_mut().changed &= (u64::MAX << (last & 63)) << 1;
                if first.get().changed != 0 {
                    break;
                }
                first.remove();
                break;
            }
            first.remove();
        }
        Ok(self.edits.is_empty())
    }
}

// 同一深度、原点唯一决定页内前缀。Child 只在持有相应页的查询期间读取。
#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
struct Region {
    distance: u128,
    lod: u8,
    origin: [i64; 3],
    job: Job,
    bits: u8,
    pointer: Option<svdag::NodeIdx>,
}
impl Region {
    fn new(origin: [i64; 3], bits: u8, lod: u8, job: Job, child: Child, target: Target) -> Self {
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
            pointer: match child {
                Child::Leaf(_) => None,
                Child::Ptr(p) => Some(p),
            },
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
    edit_batch: Vec<SetCell>,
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
            + self.edit_batch.capacity() * size_of::<SetCell>()
            + self
                .pages
                .values()
                .map(|p| {
                    size_of::<(PageKey, Page)>()
                        + p.edits.len() * size_of::<(u16, Changes)>()
                        + p.data
                            .as_ref()
                            .map_or(0, |dag| size_of::<DagPage>() + dag.retained_bytes())
                })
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
            p.count += 1;
            if self
                .query
                .is_some_and(|(_, mask)| mask & (1 << job as u8) != 0)
            {
                self.query = None;
            }
        } else {
            p.count -= 1;
        }
        if p.count == 0 {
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
        let path = ZOrder20x3::encode(x, y, z).unwrap();
        p.toggle(path.value(), add);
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
                    Region::new(c.coord, 0, c.lod, j, Child::Leaf(1), target).distance,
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
    ) -> Result<Poll<Option<(Location, Job)>>, svdag::Error> {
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
            return Ok(Poll::Ready(ranked));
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
                return Ok(Poll::Pending);
            }
            self.heap.pop();
            if r.bits == 0 {
                return Ok(Poll::Ready(Some((
                    Location::Spatial(Chunk::new(r.origin, r.lod)),
                    r.job,
                ))));
            }
            if r.bits > PAGE_BITS {
                self.expand_directory(r, target);
                continue;
            }
            // 删除可移走整页。重建页必经插入并重新播种，因此存活页的下级指针仍然有效。
            let Some(page) = self.pages.get_mut(&(r.job, r.lod, page_origin(r.origin))) else {
                continue;
            };
            if r.bits == PAGE_BITS {
                if page.data.is_none() && page.count <= 16 {
                    for change in page.changes() {
                        let (x, y, z) = change.path.decode();
                        let offsets = [x, y, z];
                        let origin =
                            std::array::from_fn(|axis| r.origin[axis] + i64::from(offsets[axis]));
                        self.heap.push(Reverse(Region::new(
                            origin,
                            0,
                            r.lod,
                            r.job,
                            Child::Leaf(1),
                            target,
                        )));
                    }
                    continue;
                }
                let synced = page.sync_batch(&mut self.edit_batch).inspect_err(|_| {
                    self.query = None;
                })?;
                if !synced {
                    self.heap.push(Reverse(r));
                    continue;
                }
            }
            let view = page.data.as_ref().unwrap().view();
            let pointer = if r.bits == PAGE_BITS {
                let mut root = view.root;
                for level in view.levels[(PAGE_BITS / 2) as usize..].iter().rev() {
                    let Child::Ptr(p) = root else { break };
                    root = NodeRef {
                        values: &level.values[p.as_usize()],
                        mask: level.masks[p.as_usize()],
                    }
                    .child(0);
                }
                match root {
                    Child::Ptr(p) => Some(p),
                    Child::Leaf(1) => None,
                    _ => unreachable!("nonempty page"),
                }
            } else {
                r.pointer
            };
            let bits = r.bits - 2;
            let node = pointer.map(|p| {
                let level = &view.levels[(bits / 2) as usize];
                NodeRef {
                    values: &level.values[p.as_usize()],
                    mask: level.masks[p.as_usize()],
                }
            });
            for slot in 0..64u8 {
                let child = node.map_or(Child::Leaf(1), |n| n.child(slot));
                if child == Child::Leaf(0) {
                    continue;
                }
                let origin = child_origin(r.origin, bits, slot);
                self.heap.push(Reverse(Region::new(
                    origin, bits, r.lod, r.job, child, target,
                )));
            }
        }
        Ok(Poll::Ready(ranked))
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
                            key.2.0,
                            PAGE_BITS,
                            lod,
                            job,
                            Child::Leaf(1),
                            target,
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
    Region::new(origin, shared, lod, job, Child::Leaf(1), target)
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
        frontier.nearest(target, mask, time).unwrap().map(|item| {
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
        // 首个时间片只提交一批页编辑，此时还无法确定空间堆与固定目标堆的全局最小项。
        assert_eq!(step(&mut frontier), Poll::Pending);
        assert_eq!(
            frontier.pages.values().next().unwrap().changes().count(),
            n - 64
        );
        for _ in 0..3 {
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
