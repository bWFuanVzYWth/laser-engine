//! CACHE-02/05/08。按屏幕坐标保留可用槽，只重排块头。
//! 后端独占缓存，只有对应设备写入已提交并完成时才能保留上一份快照。
use super::{Frame2d, Instance, ReconstructionFilter, grid::JOB_WORDS};

// 只有实际使用了整帧复用的管线才依赖整帧求值。普通块可局部重算，
// 单字形块在几何快照命中时还可跳过交点与覆盖重建。
#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) enum Previous {
    #[default]
    Whole,
    Plain,
    Glyph,
}

/// 一次前景更新。脏块数为零时仅合成，不上传或运行计算管线。
#[derive(Default)]
pub struct TilePlan<'a> {
    /// 上传到块缓冲的完整字节。
    pub data: &'a [u8],
    /// 本次需要预求交的工作组数。设备分桶时为独立积分的矩形块数。
    pub grid_count: u32,
    /// 脏槽表在块缓冲中的字偏移。零表示连续调度。设备分桶时为矩形前缀长度。
    pub dirty_start: u32,
    /// 本次需要重建的槽位数，绘制仍使用全部非空块。
    pub dirty_count: u32,
}

/// 单个前景缓冲对应的精确输入快照。仅保存上一份，不保留帧历史。
#[derive(Default)]
pub struct TileCache {
    whole_only: bool,
    direct: bool,
    grid_budget: Option<u64>,
    reconstruction_modes: [bool; 2],
    extent: [u32; 2],
    scale: f32,
    count: u32,
    stride: u32,
    clips: usize,
    tiles: Vec<u32>,
    instances: Vec<Instance>,
    // 持久字形按代次只追加，只有临时路径需要快照。
    outline_id: u64,
    persistent: usize,
    words: Vec<u32>,
    // 按屏幕顺序记录物理槽号。GPU 仍以连续槽号寻址。
    slots: Vec<u32>,
    dirty: Vec<u32>,
    used: Vec<u8>,
}

pub(super) fn refs<'a>(
    data: &'a [u32],
    header: &[u32],
    count: u32,
    stride: u32,
) -> impl Iterator<Item = [u32; 2]> + 'a {
    data[header[2] as usize..header[3] as usize]
        .chunks_exact(stride as usize)
        .map(move |p| {
            if stride == 1 {
                [p[0] & 0xfffff, 4 * (count + (p[0] >> 20))]
            } else {
                [p[0], p[1]]
            }
        })
}

impl Frame2d {
    // 跨行时允许不同对沿不同轴分离。仅对最多八个引用做两两检查，最多 28 对。
    // 每轴保留一个完整子格和坐标舍入余量，避免不同图元落入同一个子格。
    fn separated_pairs(&self, data: &[u32], h: &[u32]) -> bool {
        let stride = self.reference_stride();
        if h[3] - h[2] > 8 * stride {
            return false;
        }
        let paths = || refs(data, h, self.tiles.count, stride);
        for (i, [id, _]) in paths().enumerate() {
            let a = self.instances[id as usize].rect;
            for [prev, _] in paths().take(i) {
                let b = self.instances[prev as usize].rect;
                if !(0..2).any(|k| a[k] + a[k + 2] + 0.5 <= b[k] || b[k] + b[k + 2] + 0.5 <= a[k]) {
                    return false;
                }
            }
        }
        true
    }

    // 覆盖四组的滤波支撑域，优先用一次线性扫描验证有序路径。
    // 事件路径在发布前调用，视口和引用起点必须来自本次分块。
    pub(super) fn isolated_tile(
        &self,
        data: &[u32],
        slot: u32,
        unclipped: bool,
        extent: [u32; 2],
    ) -> bool {
        let h = &data[slot as usize * 4..][..4];
        let mut end = [f32::NEG_INFINITY; 2];
        let mut axes = [true; 2];
        for [id, clip] in refs(data, h, self.tiles.count, self.reference_stride()) {
            let item = &self.instances[id as usize];
            if item.params[0] != 1. || item.rect.iter().any(|v| v.abs() > 65536.) {
                return false;
            }
            if !unclipped {
                let bounds = &data[clip as usize..][..4];
                for k in 0..2 {
                    if f32::from_bits(bounds[k]) > (h[k] as f32 - 1.5).max(0.)
                        || f32::from_bits(bounds[k + 2])
                            < (h[k] as f32 + 17.5).min(extent[k] as f32)
                    {
                        return false;
                    }
                }
            }
            for k in 0..2 {
                axes[k] &= end[k] <= item.rect[k];
                end[k] = item.rect[k] + item.rect[k + 2] + 0.5;
            }
            if !axes[0] && !axes[1] && h[3] - h[2] > 8 * self.reference_stride() {
                return false;
            }
        }
        axes[0] || axes[1] || self.separated_pairs(data, h)
    }

    /// 对本帧计划中的物理槽分组，返回独立路径块数。混合时将新顺序追加到上传数据末尾。
    /// 单一分组保留原调度，分配失败时全部走通用管线。
    pub fn split_paths(&self, plan: &TilePlan<'_>, order: &mut Vec<u32>) -> u32 {
        order.clear();
        let n = plan.dirty_count as usize;
        // 事件模式已在准备时逐块验证分离性，且不跨帧重排或复用物理槽。
        if self.jump_stats.paths && self.jump_stats.local_tiles == 0 {
            return plan.dirty_count;
        }
        if !self.jump_stats.paths
            || n == 0
            || self.scale != 1.
            || plan.data.len() / 4 + n > u32::MAX as usize
            || order.try_reserve(n).is_err()
        {
            return 0;
        }
        let data: &[u32] = bytemuck::cast_slice(plan.data);
        order.resize(n, 0);
        let mut front = 0;
        let mut back = n;
        for i in 0..n {
            let slot = if plan.dirty_start == 0 {
                i as u32
            } else {
                data[plan.dirty_start as usize + i]
            };
            let independent = {
                // 混排保留原路径引用，扫描块只引用预合成实例或透明占位。
                let first = data[slot as usize * 4 + 2] as usize;
                self.instances[(data[first] & 0xfffff) as usize].params[0] == 1.
            };
            if independent {
                order[front] = slot;
                front += 1;
            } else {
                back -= 1;
                order[back] = slot;
            }
        }
        if front == n || front == 0 {
            order.clear();
        }
        front as u32
    }
}

impl TileCache {
    // 单字引用按实例编号递增。裁剪数组和轮廓相同时，公共实例前缀只需比较一次。
    fn common(&self, f: &Frame2d, stable: usize) -> u32 {
        if stable != usize::MAX || self.stride != 1 || self.clips != f.batches.len() {
            return 0;
        }
        let old = self.count as usize * 4;
        let new = f.tile_count() as usize * 4;
        if self.tiles[old..old + 4 * self.clips] != f.tiles.data[new..new + 4 * self.clips] {
            return 0;
        }
        let n = self.instances.len().min(f.instances.len());
        let a = &self.instances[..n];
        let b = &f.instances[..n];
        if bytemuck::cast_slice::<_, u8>(a) == bytemuck::cast_slice::<_, u8>(b) {
            return n as u32;
        }
        a.iter()
            .zip(b)
            .take_while(|(x, y)| bytemuck::bytes_of(*x) == bytemuck::bytes_of(*y))
            .count() as u32
    }
    fn same(&self, f: &Frame2d, slot: usize, i: usize, stable: usize, common: u32) -> bool {
        let a = &self.tiles[4 * slot..4 * slot + 4];
        let b = &f.tiles.data[4 * i..4 * i + 4];
        if a[..2] != b[..2] || a[3] - a[2] != b[3] - b[2] {
            return false;
        }
        if common > 0 && (f.tiles.data[b[3] as usize - 1] & 0xfffff) < common {
            return self.tiles[a[2] as usize..a[3] as usize]
                == f.tiles.data[b[2] as usize..b[3] as usize];
        }
        refs(&self.tiles, a, self.count, self.stride)
            .zip(refs(&f.tiles.data, b, f.tile_count(), f.reference_stride()))
            .all(|(x, y)| {
                let l = x[1] as usize;
                let r = y[1] as usize;
                let item = &self.instances[x[0] as usize];
                // 路径和分区的首地址均在 params.y。临时数据变化不影响普通形状和持久字形。
                let kind = item.params[0];
                (kind == 0. || kind == 2. || (item.params[1].to_bits() as usize) < stable)
                    && self.tiles[l..l + 4] == f.tiles.data[r..r + 4]
                    && bytemuck::bytes_of(item) == bytemuck::bytes_of(&f.instances[y[0] as usize])
            })
    }
    // 归并两帧有序块头。先保留未变且仍在绘制范围内的槽，再用空槽接收所有脏块。
    fn assign(&mut self, f: &Frame2d, stable: usize) {
        let n = f.tile_count() as usize;
        self.dirty.clear();
        self.used.clear();
        self.used.resize(n, 0);
        let common = self.common(f, stable);
        let mut prev = 0;
        for i in 0..n {
            let mut reuse = u32::MAX;
            let key = (f.tiles.data[4 * i + 1], f.tiles.data[4 * i]);
            while let Some(&slot) = self.slots.get(prev) {
                let j = 4 * slot as usize;
                let old = (self.tiles[j + 1], self.tiles[j]);
                if old > key {
                    break;
                }
                prev += 1;
                if old == key {
                    if (slot as usize) < n && self.same(f, slot as usize, i, stable, common) {
                        reuse = slot;
                        self.used[slot as usize] = 1;
                    }
                    break;
                }
            }
            self.dirty.push(reuse);
        }
        std::mem::swap(&mut self.slots, &mut self.dirty);
        self.dirty.clear();
        let mut free = 0;
        for slot in &mut self.slots {
            if *slot == u32::MAX {
                while self.used[free] != 0 {
                    free += 1;
                }
                *slot = free as u32;
                self.dirty.push(*slot);
                free += 1;
            }
        }
    }
    /// 生成前景更新计划。缓存关闭、滤波器不支持或预算不足时返回 None 走全量路径。
    /// 会覆盖旧快照。若设备未完成对应更新，调用方必须丢弃本对象。
    pub fn plan<'a>(&'a mut self, f: &'a Frame2d) -> Option<TilePlan<'a>> {
        self.plan_with_stamps(f, false, false)
    }

    /// 重建算法的选择依赖整帧复用次数，换算法会改变舍入。上一帧或当前帧可能
    /// 使用单通道重建时只允许复用完整快照。提交失败仍须丢弃快照。
    pub fn plan_with_stamps<'a>(
        &'a mut self,
        f: &'a Frame2d,
        stamps: bool,
        glyphs: bool,
    ) -> Option<TilePlan<'a>> {
        self.plan_inner(f, stamps, glyphs, &mut Previous::Whole)
    }

    // 调用者仅在上一份单字形缓冲仍有效时允许跳过重建。
    pub(super) fn plan_inner<'a>(
        &'a mut self,
        f: &'a Frame2d,
        stamps: bool,
        glyphs: bool,
        resident: &mut Previous,
    ) -> Option<TilePlan<'a>> {
        let last = std::mem::take(resident);
        let n = f.tile_count() as usize;
        if !f.cache_enabled() || f.filter != ReconstructionFilter::Mitchell || n == 0 {
            *self = Self::default();
            return None;
        }
        // 按光栅实例标记共享任务，临时位图与求交缓冲大小无关。
        let marks = f.raster_count().div_ceil(8);
        let scratch = marks.max(n).max(f.instances.len());
        let persistent = f.persistent_bytes() / 4;
        let transient = &f.words[persistent..];
        let size = f.tile_data().len()
            + f.instances().len()
            + std::mem::size_of_val(transient)
            + 12 * n
            + scratch;
        const LIMIT: usize = 32 * 1024 * 1024;
        // 不同场景的容量峰值不能叠加为无界的保留开销。
        let retained = 4 * self.tiles.capacity().max(f.tiles.data.len() + n)
            + 48 * self.instances.capacity().max(f.instances.len())
            + 4 * self.words.capacity().max(transient.len())
            + 4 * self.dirty.capacity().max(n)
            + 4 * self.slots.capacity().max(n)
            + self.used.capacity().max(scratch);
        if retained > LIMIT {
            *self = Self::default();
        }
        if size > LIMIT
            || !reserve(&mut self.tiles, f.tiles.data.len() + n)
            || !reserve(&mut self.instances, f.instances.len())
            || !reserve(&mut self.words, transient.len())
            || !reserve(&mut self.dirty, n)
            || !reserve(&mut self.slots, n)
            || !reserve(&mut self.used, scratch)
        {
            *self = Self::default();
            return None;
        }
        // 格式切换时相同字数可表示不同的候选数量，禁止逐对比较。
        let compatible = std::mem::replace(&mut self.direct, f.direct) == f.direct
            && self.extent == f.extent
            && self.scale == f.scale
            && self.stride == f.reference_stride();
        let stable = if self.outline_id != f.outline_id() {
            0
        } else if self.persistent == persistent && self.words == transient {
            usize::MAX
        } else {
            self.persistent.min(persistent)
        };
        let prefix = f.tiles.data.len() - f.grid.count as usize * JOB_WORDS;
        // 所有实例都移动时省去逐块归并。判断只用于放弃复用，不用于认定相等。
        let rebuild = !compatible
            || (self.instances.len() == f.instances.len()
                && self
                    .instances
                    .iter()
                    .zip(&f.instances)
                    .all(|(a, b)| a.rect[..2] != b.rect[..2]));
        // 块头、裁剪和引用相同时，只检查实例内容。重排过的块头按物理槽号验证。
        let same_layout =
            !rebuild
                && stable == usize::MAX
                && self.count == f.tile_count()
                && self.clips == f.batches.len()
                && self.instances.len() == f.instances.len()
                && (self.tiles.get(..prefix) == Some(&f.tiles.data[..prefix])
                    || (self.tiles.get(4 * n..prefix) == Some(&f.tiles.data[4 * n..prefix])
                        && self.slots.iter().zip(f.tiles.data.chunks_exact(4)).all(
                            |(&slot, h)| {
                                let start = 4 * slot as usize;
                                self.tiles[start..start + 4] == *h
                            },
                        )));
        // 扫描块的实例指向帧内跳变表，只接受整个输入与瞬态数据都相同的快照。
        let whole = !f.direct
            || n >= 128
                && ((stamps && f.has_area_candidates()) || (glyphs && f.glyph_candidates()));
        let previous = std::mem::replace(&mut self.whole_only, whole);
        let previous_budget = std::mem::replace(&mut self.grid_budget, f.grid_budget);
        let modes = [stamps, glyphs];
        let previous_modes = std::mem::replace(&mut self.reconstruction_modes, modes);
        let same_inputs = same_layout
            && previous == whole
            && (!whole || (previous_budget == f.grid_budget && previous_modes == modes));
        if same_inputs && bytemuck::cast_slice::<_, u8>(&self.instances) == f.instances() {
            *resident = last;
            return Some(TilePlan::default());
        }
        // 只有颜色可变。块引用、裁剪、曲线代次、参数地址和透明剔除必须不变。
        let recolor = f.direct
            && last != Previous::Whole
            && same_inputs
            && whole
            && self.instances.iter().zip(&f.instances).all(|(a, b)| {
                a.rect == b.rect && a.params == b.params && (a.color[3] == 0.) == (b.color[3] == 0.)
            });
        if recolor {
            *resident = last;
        }
        let rebuild = rebuild || ((previous || whole) && !recolor);
        if same_layout && !rebuild {
            self.tiles.truncate(prefix);
            self.used.clear();
            for (old, new) in self.instances.iter_mut().zip(&f.instances) {
                let changed = bytemuck::bytes_of(old) != bytemuck::bytes_of(new);
                if changed {
                    *old = *new;
                }
                self.used.push(changed as u8);
            }
            self.dirty.clear();
            for (i, h) in self.tiles[..4 * n].chunks_exact(4).enumerate() {
                if refs(&self.tiles, h, self.count, self.stride)
                    .any(|pair| self.used[pair[0] as usize] != 0)
                {
                    self.dirty.push(i as u32);
                }
            }
        } else {
            if !rebuild {
                self.assign(f, stable);
            }
            self.extent = f.extent;
            self.scale = f.scale;
            self.count = f.tile_count();
            self.stride = f.reference_stride();
            self.clips = f.batches.len();
            self.instances.clone_from(&f.instances);
            self.outline_id = f.outline_id();
            self.persistent = persistent;
            self.words.clear();
            self.words.extend_from_slice(transient);
            self.tiles.clear();
            if rebuild {
                self.slots.clear();
                self.slots.extend(0..self.count);
                self.tiles.extend_from_slice(&f.tiles.data[..prefix]);
                return Some(TilePlan {
                    data: f.tile_data(),
                    grid_count: f.grid.count,
                    dirty_start: 0,
                    dirty_count: self.count,
                });
            }
            self.tiles.resize(4 * n, 0);
            for (&slot, header) in self.slots.iter().zip(f.tiles.data.chunks_exact(4)) {
                let j = 4 * slot as usize;
                self.tiles[j..j + 4].copy_from_slice(header);
            }
            self.tiles.extend_from_slice(&f.tiles.data[4 * n..prefix]);
        }
        let dirty = self.dirty.len() as u32;
        if dirty == 0 {
            return Some(TilePlan::default());
        }
        if dirty == self.count {
            // 全部变脏时也要保持当前物理槽顺序。
            self.tiles.extend_from_slice(&f.tiles.data[prefix..]);
            return Some(TilePlan {
                data: bytemuck::cast_slice(&self.tiles),
                grid_count: f.grid.count,
                dirty_start: 0,
                dirty_count: dirty,
            });
        }
        self.used.clear();
        self.used.resize(marks, 0);
        if *resident != Previous::Glyph && f.grid.count > 0 {
            for &slot in &self.dirty {
                let start = slot as usize * 4;
                for pair in refs(
                    &self.tiles,
                    &self.tiles[start..start + 4],
                    self.count,
                    self.stride,
                ) {
                    if let Some(id) = f.rasters.index(pair[0]) {
                        self.used[id / 8] |= 1 << (id % 8);
                    }
                }
            }
            for job in f.tiles.data[prefix..].chunks_exact(JOB_WORDS) {
                let id = f.rasters.index(job[0]).expect("grid job without raster");
                if self.used[id / 8] & (1 << (id % 8)) != 0 {
                    self.tiles.extend_from_slice(job);
                }
            }
        }
        let jobs = ((self.tiles.len() - prefix) / JOB_WORDS) as u32;
        let start = self.tiles.len() as u32;
        self.tiles.extend_from_slice(&self.dirty);
        Some(TilePlan {
            data: bytemuck::cast_slice(&self.tiles),
            grid_count: jobs,
            dirty_start: start,
            dirty_count: dirty,
        })
    }
}

fn reserve<T>(v: &mut Vec<T>, n: usize) -> bool {
    v.try_reserve_exact(n.saturating_sub(v.len())).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Batch;

    fn frame(count: usize, wide: bool) -> Frame2d {
        let mut f = Frame2d {
            extent: [16, 16],
            scale: 1.,
            cache_enabled: true,
            direct: true,
            ..Default::default()
        };
        f.instances = vec![
            Instance {
                rect: [1., 1., 4., 4.],
                color: [1.; 4],
                params: [0.; 4]
            };
            count
        ];
        f.batches.push(Batch {
            clip: [0, 0, 16, 16],
            bounds: [0., 0., 16., 16.],
            range: 0..count as u32,
        });
        if wide {
            f.batches.resize(
                4097,
                Batch {
                    range: 0..0,
                    ..f.batches[0].clone()
                },
            );
        }
        f.tiles
            .build(&f.instances, &f.batches, 1., f.extent, f.filter)
            .unwrap();
        f
    }

    #[test]
    fn unordered_paths_require_pairwise_separation() {
        for wide in [false, true] {
            let mut f = frame(4, wide);
            for (item, [x, y]) in
                f.instances
                    .iter_mut()
                    .zip([[1., 1.], [7., 1.], [1., 7.], [7., 7.]])
            {
                item.rect = [x, y, 4., 4.];
                item.params[0] = 1.;
            }
            assert!(f.isolated_tile(&f.tiles.data, 0, true, f.extent));
            f.instances[3].rect[0] = 3.;
            assert!(!f.isolated_tile(&f.tiles.data, 0, true, f.extent));
            f.instances[3].rect = [7., 7., 4., 4.];
            f.instances[3].params[0] = 0.;
            assert!(!f.isolated_tile(&f.tiles.data, 0, true, f.extent));
        }
    }

    #[test]
    fn path_partition_respects_clip_spacing_and_physical_slots() {
        for wide in [false, true] {
            let mut f = frame(4, wide);
            f.extent = [64, 16];
            f.batches[0].bounds[2] = 64.;
            for (item, x) in f.instances.iter_mut().zip([3., 7.5, 20., 36.]) {
                item.rect[0] = x;
                item.params[0] = 1.;
            }
            f.instances[2].params[0] = 0.;
            f.tiles
                .build(&f.instances, &f.batches, 1., f.extent, f.filter)
                .unwrap();
            let mut cache = TileCache::default();
            let slots = |f: &Frame2d, plan: TilePlan<'_>| {
                let data = bytemuck::cast_slice(plan.data);
                (0..plan.dirty_count)
                    .map(|i| {
                        if plan.dirty_start == 0 {
                            i
                        } else {
                            data[(plan.dirty_start + i) as usize]
                        }
                    })
                    .filter(|&i| f.isolated_tile(data, i, false, f.extent))
                    .collect::<Vec<_>>()
            };
            assert_eq!(slots(&f, cache.plan(&f).unwrap()), [0, 2]);
            f.instances[1].rect[0] = 7.49;
            f.instances[3].color[0] = 0.;
            let plan = cache.plan(&f).unwrap();
            assert_eq!(plan.dirty_count, 2);
            assert_eq!(slots(&f, plan), [2]);
            f.batches[0].bounds[2] = 49.;
            f.tiles
                .build(&f.instances, &f.batches, 1., f.extent, f.filter)
                .unwrap();
            assert!(slots(&f, cache.plan(&f).unwrap()).is_empty());
        }
    }

    #[test]
    fn early_insertion_preserves_later_slots_and_removal_reclaims_tail() {
        let mut cache = TileCache::default();
        let mut f = frame(3, false);
        f.extent = [64, 16];
        f.batches[0].bounds[2] = 64.;
        for (i, item) in f.instances.iter_mut().enumerate() {
            item.rect[0] = 4. + i as f32 * 16.;
        }
        for (start, dirty) in [(1, 2), (0, 1), (0, 0), (1, 0), (0, 1)] {
            f.batches[0].range.start = start;
            f.tiles
                .build(&f.instances, &f.batches, 1., f.extent, f.filter)
                .unwrap();
            assert_eq!(cache.plan(&f).unwrap().dirty_count, dirty);
            for (i, &slot) in cache.slots.iter().enumerate() {
                assert_eq!(cache.tiles[slot as usize * 4], (i as u32 + start) * 16);
            }
        }
        // 物理槽顺序为 [16,32,0]。即使全部变色也必须沿用这个映射。
        for item in &mut f.instances {
            item.color[0] = 0.;
        }
        let plan = cache.plan(&f).unwrap();
        assert_eq!(plan.dirty_count, 3);
        let data = bytemuck::cast_slice::<u8, u32>(plan.data);
        assert_eq!([data[0], data[4], data[8]], [16, 32, 0]);
        f.instances[0].color[0] = 1.;
        let plan = cache.plan(&f).unwrap();
        assert_eq!(plan.dirty_count, 1);
        assert_eq!(
            bytemuck::cast_slice::<u8, u32>(plan.data)[plan.dirty_start as usize],
            2
        );
    }

    #[test]
    fn moving_every_instance_refreshes_the_snapshot() {
        let mut cache = TileCache::default();
        let mut f = frame(4, false);
        for _ in 0..3 {
            for item in &mut f.instances {
                item.rect[1] += 0.25;
            }
            assert_eq!(cache.plan(&f).unwrap().dirty_count, 1);
            assert_eq!(cache.plan(&f).unwrap().dirty_count, 0);
        }
    }

    #[test]
    fn transient_changes_keep_persistent_glyphs_and_shapes() {
        let mut cache = TileCache::default();
        let mut f = frame(3, false);
        f.extent = [64, 16];
        f.batches[0].bounds[2] = 64.;
        for (i, item) in f.instances.iter_mut().enumerate() {
            item.rect[0] = 4. + i as f32 * 16.;
        }
        f.instances[0].params = [1., 0., 1., 0.];
        f.instances[1].params = [3., 4., 14., 0.];
        f.transient = Some(4);
        f.words = vec![0; 14];
        f.tiles
            .build(&f.instances, &f.batches, 1., f.extent, f.filter)
            .unwrap();
        assert_eq!(cache.plan(&f).unwrap().dirty_count, 3);
        f.words[13] = 1;
        assert_eq!(cache.plan(&f).unwrap().dirty_count, 1);
        f.outline_id += 1;
        assert_eq!(cache.plan(&f).unwrap().dirty_count, 2);
    }

    #[test]
    fn equal_word_lengths_with_different_encodings_are_dirty() {
        let mut cache = TileCache::default();
        for f in [frame(1, true), frame(2, false), frame(1, true)] {
            assert_eq!(cache.plan(&f).unwrap().dirty_count, 1);
            assert_eq!(cache.plan(&f).unwrap().dirty_count, 0);
        }
    }

    #[test]
    fn clip_order_and_eviction_invalidate() {
        let mut cache = TileCache::default();
        let mut f = frame(2, false);
        f.instances[1].color[0] = 0.;
        assert_eq!(cache.plan(&f).unwrap().dirty_count, 1);
        f.instances.swap(0, 1);
        assert_eq!(cache.plan(&f).unwrap().dirty_count, 1);
        f.tiles.data[4] = 0.25f32.to_bits();
        assert_eq!(cache.plan(&f).unwrap().dirty_count, 1);
        f.set_cache_enabled(false);
        assert!(cache.plan(&f).is_none());
        f.set_cache_enabled(true);
        assert_eq!(cache.plan(&f).unwrap().dirty_count, 1);
    }
}
