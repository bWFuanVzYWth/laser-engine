//! CACHE-02/05/08。按屏幕坐标保留可用槽，只重排块头。
//! 后端独占缓存，只有对应设备写入已提交并完成时才能保留上一份快照。
use super::{Frame2d, Instance, ReconstructionFilter, grid::JOB_WORDS};

/// 一次前景更新。脏块数为零时仅合成，不上传或运行计算管线。
#[derive(Default)]
pub struct TilePlan<'a> {
    /// 上传到块缓冲的完整字节。
    pub data: &'a [u8],
    /// 本次需要预求交的工作组数。
    pub grid_count: u32,
    /// 脏槽表在块缓冲中的字偏移。零表示连续调度。
    pub dirty_start: u32,
    /// 本次需要重建的槽位数，绘制仍使用全部非空块。
    pub dirty_count: u32,
}

/// 单个前景缓冲对应的精确输入快照。仅保存上一份，不保留帧历史。
#[derive(Default)]
pub struct TileCache {
    extent: [u32; 2],
    scale: f32,
    count: u32,
    stride: u32,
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

fn refs<'a>(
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

impl TileCache {
    fn same(&self, f: &Frame2d, slot: usize, i: usize, stable: usize) -> bool {
        let a = &self.tiles[4 * slot..4 * slot + 4];
        let b = &f.tiles.data[4 * i..4 * i + 4];
        if a[..2] != b[..2] || a[3] - a[2] != b[3] - b[2] {
            return false;
        }
        refs(&self.tiles, a, self.count, self.stride)
            .zip(refs(&f.tiles.data, b, f.tile_count(), f.reference_stride()))
            .all(|(x, y)| {
                let l = x[1] as usize;
                let r = y[1] as usize;
                let item = &self.instances[x[0] as usize];
                // 路径和分区的首地址均在 params.y。临时数据变化不影响普通形状和持久字形。
                let kind = item.params[0];
                (kind == 0. || kind == 2. || (item.params[1] as usize) < stable)
                    && self.tiles[l..l + 4] == f.tiles.data[r..r + 4]
                    && bytemuck::bytes_of(item) == bytemuck::bytes_of(&f.instances[y[0] as usize])
            })
    }
    // 归并两帧有序块头。先保留未变且仍在绘制范围内的槽，再用空槽接收所有脏块。
    fn assign(&mut self, f: &Frame2d, compatible: bool, stable: usize) {
        let n = f.tile_count() as usize;
        self.dirty.clear();
        self.used.clear();
        self.used.resize(n, 0);
        let mut prev = 0;
        for i in 0..n {
            let mut reuse = u32::MAX;
            if compatible {
                let key = (f.tiles.data[4 * i + 1], f.tiles.data[4 * i]);
                while let Some(&slot) = self.slots.get(prev) {
                    let j = 4 * slot as usize;
                    let old = (self.tiles[j + 1], self.tiles[j]);
                    if old > key {
                        break;
                    }
                    prev += 1;
                    if old == key {
                        if (slot as usize) < n && self.same(f, slot as usize, i, stable) {
                            reuse = slot;
                            self.used[slot as usize] = 1;
                        }
                        break;
                    }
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
        let n = f.tile_count() as usize;
        if !f.cache_enabled || f.filter != ReconstructionFilter::Mitchell || n == 0 {
            *self = Self::default();
            return None;
        }
        // 同一求交表可被多个实例使用。标记表头，不能按任务首个实例判断依赖。
        let marks = (f.grid.slots as usize).div_ceil(8);
        let persistent = f.persistent_bytes() / 4;
        let transient = &f.words[persistent..];
        let size = f.tile_data().len()
            + f.instances().len()
            + std::mem::size_of_val(transient)
            + 12 * n
            + marks.max(n);
        const LIMIT: usize = 32 * 1024 * 1024;
        // 不同场景的容量峰值不能叠加为无界的保留开销。
        let retained = 4 * self.tiles.capacity().max(f.tiles.data.len() + n)
            + 48 * self.instances.capacity().max(f.instances.len())
            + 4 * self.words.capacity().max(transient.len())
            + 4 * self.dirty.capacity().max(n)
            + 4 * self.slots.capacity().max(n)
            + self.used.capacity().max(marks.max(n));
        if retained > LIMIT {
            *self = Self::default();
        }
        if size > LIMIT
            || !reserve(&mut self.tiles, f.tiles.data.len() + n)
            || !reserve(&mut self.instances, f.instances.len())
            || !reserve(&mut self.words, transient.len())
            || !reserve(&mut self.dirty, n)
            || !reserve(&mut self.slots, n)
            || !reserve(&mut self.used, marks.max(n))
        {
            *self = Self::default();
            return None;
        }
        // 格式切换时相同字数可表示不同的候选数量，禁止逐对比较。
        let compatible =
            self.extent == f.extent && self.scale == f.scale && self.stride == f.reference_stride();
        let stable = if self.outline_id != f.outline_id() {
            0
        } else if self.persistent == persistent && self.words == transient {
            usize::MAX
        } else {
            self.persistent.min(persistent)
        };
        let prefix = f.tiles.data.len() - f.grid.count as usize * JOB_WORDS;
        if compatible
            && stable == usize::MAX
            && self.count == f.tile_count()
            && self.tiles.get(4 * n..prefix) == Some(&f.tiles.data[4 * n..prefix])
            && self
                .slots
                .iter()
                .zip(f.tiles.data.chunks_exact(4))
                .all(|(&slot, header)| {
                    let j = slot as usize * 4;
                    self.tiles[j..j + 4] == *header
                })
            && bytemuck::cast_slice::<_, u8>(&self.instances) == f.instances()
        {
            return Some(TilePlan::default());
        }
        self.assign(f, compatible, stable);
        self.extent = f.extent;
        self.scale = f.scale;
        self.count = f.tile_count();
        self.stride = f.reference_stride();
        self.instances.clone_from(&f.instances);
        self.outline_id = f.outline_id();
        self.persistent = persistent;
        self.words.clear();
        self.words.extend_from_slice(transient);
        self.tiles.clear();
        self.tiles.resize(4 * n, 0);
        for (&slot, header) in self.slots.iter().zip(f.tiles.data.chunks_exact(4)) {
            let j = 4 * slot as usize;
            self.tiles[j..j + 4].copy_from_slice(header);
        }
        self.tiles.extend_from_slice(&f.tiles.data[4 * n..prefix]);
        let dirty = self.dirty.len() as u32;
        if dirty == 0 {
            return Some(TilePlan::default());
        }
        if dirty == self.count {
            return Some(TilePlan {
                data: f.tile_data(),
                grid_count: f.grid.count,
                dirty_start: 0,
                dirty_count: dirty,
            });
        }
        self.used.clear();
        self.used.resize(marks, 0);
        if f.grid.count > 0 {
            for &slot in &self.dirty {
                let start = slot as usize * 4;
                for pair in refs(
                    &self.tiles,
                    &self.tiles[start..start + 4],
                    self.count,
                    self.stride,
                ) {
                    let header = f.instances[pair[0] as usize].params[3] as usize;
                    if header != 0 {
                        self.used[header / 8] |= 1 << (header % 8);
                    }
                }
            }
            for job in f.tiles.data[prefix..].chunks_exact(JOB_WORDS) {
                let header = f.instances[job[0] as usize].params[3] as usize;
                if self.used[header / 8] & (1 << (header % 8)) != 0 {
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
