//! CACHE-02/05/08。槽位错位保守重算，已消失的尾部不再绘制。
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
    words: Vec<u32>,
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
    fn same(&self, f: &Frame2d, i: usize) -> bool {
        let a = &self.tiles[4 * i..4 * i + 4];
        let b = &f.tiles.data[4 * i..4 * i + 4];
        if a[..2] != b[..2] || a[3] - a[2] != b[3] - b[2] {
            return false;
        }
        refs(&self.tiles, a, self.count, self.stride)
            .zip(refs(&f.tiles.data, b, f.tile_count(), f.reference_stride()))
            .all(|(x, y)| {
                let l = x[1] as usize;
                let r = y[1] as usize;
                self.tiles[l..l + 4] == f.tiles.data[r..r + 4]
                    && bytemuck::bytes_of(&self.instances[x[0] as usize])
                        == bytemuck::bytes_of(&f.instances[y[0] as usize])
            })
    }
    /// 生成前景更新计划。缓存关闭、滤波器不支持或预算不足时返回 None 走全量路径。
    /// 会覆盖旧快照。若设备未完成对应更新，调用方必须丢弃本对象。
    pub fn plan<'a>(&'a mut self, f: &'a Frame2d) -> Option<TilePlan<'a>> {
        let n = f.tile_count() as usize;
        if !f.cache_enabled || f.filter != ReconstructionFilter::Mitchell || n == 0 {
            *self = Self::default();
            return None;
        }
        let size = f.tile_data().len()
            + f.instances().len()
            + f.outlines().len()
            + 8 * n
            + f.instances.len();
        const LIMIT: usize = 32 * 1024 * 1024;
        // 不同场景的容量峰值不能叠加为无界的保留开销。
        let retained = 4 * self.tiles.capacity().max(f.tiles.data.len() + n)
            + 48 * self.instances.capacity().max(f.instances.len())
            + 4 * self.words.capacity().max(f.words.len())
            + 4 * self.dirty.capacity().max(n)
            + self.used.capacity().max(f.instances.len());
        if retained > LIMIT {
            *self = Self::default();
        }
        if size > LIMIT
            || !reserve(&mut self.tiles, f.tiles.data.len() + n)
            || !reserve(&mut self.instances, f.instances.len())
            || !reserve(&mut self.words, f.words.len())
            || !reserve(&mut self.dirty, n)
            || !reserve(&mut self.used, f.instances.len())
        {
            *self = Self::default();
            return None;
        }
        // 格式切换时相同字数可表示不同的候选数量，禁止逐对比较。
        let compatible = self.extent == f.extent
            && self.scale == f.scale
            && self.stride == f.reference_stride()
            && self.words == f.words;
        let prefix = f.tiles.data.len() - f.grid.count as usize * JOB_WORDS;
        if compatible
            && self.count == f.tile_count()
            && self.tiles.get(..prefix) == Some(&f.tiles.data[..prefix])
            && bytemuck::cast_slice::<_, u8>(&self.instances) == f.instances()
        {
            return Some(TilePlan::default());
        }
        self.dirty.clear();
        for i in 0..n {
            if !compatible || i >= self.count as usize || !self.same(f, i) {
                self.dirty.push(i as u32);
            }
        }
        self.extent = f.extent;
        self.scale = f.scale;
        self.count = f.tile_count();
        self.stride = f.reference_stride();
        self.instances.clone_from(&f.instances);
        self.words.clone_from(&f.words);
        self.tiles.clear();
        self.tiles.extend_from_slice(&f.tiles.data[..prefix]);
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
        self.used.resize(f.instances.len(), 0);
        for &slot in &self.dirty {
            let start = slot as usize * 4;
            for pair in refs(
                &self.tiles,
                &self.tiles[start..start + 4],
                self.count,
                self.stride,
            ) {
                self.used[pair[0] as usize] = 1;
            }
        }
        for job in f.tiles.data[prefix..].chunks_exact(JOB_WORDS) {
            if self.used[job[0] as usize] != 0 {
                self.tiles.extend_from_slice(job);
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
