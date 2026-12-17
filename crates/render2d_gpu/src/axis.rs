//! 独立小路径的单轴任务。实例只引用本帧编译出的地址，不跨帧保存几何身份。
use super::{Dispatch, Frame2d, Kernel, ReconstructionFilter, StampPlan, TilePlan, Work};

/// 独立小路径实验。按轴模式共享求根，行模式还共享 Y 端点的归一化横坐标。
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum AxisMode {
    #[default]
    /// 使用原有任务选择。
    Off,
    /// 共享单轴交点，按格积分。
    Cell,
    /// 共享单轴交点和投影，按行逐边积分。
    Rows,
    /// 同 Y 相位最多八图并行。低复用退回独立行，整帧极小路径沿用原规划。
    Packed,
}
/// 结构计数，不读取设备计数器。根数包括保护格及包内补齐。
#[derive(Default, Debug, Clone, Copy)]
pub struct AxisStats {
    /// 实际分配的两轴身份数（候选碰撞可能多算）。
    pub tasks: [u32; 2],
    /// 两轴写入参数数目。
    pub roots: [u32; 2],
    /// 每条单调曲线单轴的最大参数槽数。
    pub max_pitch: u32,
    /// 唯一重建任务的子格行数之和。
    pub rows: u32,
    /// 逐边行派发的工作组数。
    pub row_groups: u32,
    /// 实际构建的单通道重建图数量。
    pub images: u32,
    /// 两轴头、参数与可选归一化投影的总字节数。
    pub grid_bytes: u64,
    /// 水平重建的全局暂存字节数。
    pub horizontal_bytes: u64,
    /// 块头、引用、裁剪与所有任务的上传字节数。
    pub tile_upload_bytes: u64,
}
#[derive(Default)]
pub(super) struct Axes {
    candidates: Vec<[u32; 3]>,
    images: Vec<[u32; 4]>,
    narrow: Vec<u32>,
    slots: Vec<u32>,
    // Y 表地址、桶内图数、下一张图的写入位置。
    buckets: Vec<[u32; 3]>,
}
fn key(item: &super::Instance, axis: usize) -> [u32; 3] {
    [
        item.params[1].to_bits(),
        item.rect[axis + 2].to_bits(),
        (item.rect[axis] * 4.).fract().to_bits(),
    ]
}
// 固定容量直索引，单轴允许两个候选，整图保留一个候选；碰撞时重新分配，绝不凭索引认定相同。
fn slot([a, b, c]: [u32; 3]) -> usize {
    ((a.wrapping_mul(0x9e3779b9) ^ b.rotate_left(9) ^ c.rotate_left(19)).wrapping_mul(0x85ebca6b)
        >> 19) as usize
}
impl Axes {
    pub(super) fn build(
        &mut self,
        f: &Frame2d,
        mode: AxisMode,
        tail: &mut Vec<u32>,
    ) -> Option<(Work, u64)> {
        let n = f.instances.len();
        let mixed = f.jump_stats.local_tiles != 0;
        if !(128..=65535).contains(&n)
            || f.scale != 1.
            || f.filter != ReconstructionFilter::Mitchell
            || f.instances.iter().any(|i| {
                if mixed && i.params[0] != 1. {
                    return false;
                }
                i.params[0] != 1.
                    || i.rect[2] > 23.
                    || i.rect[3] > 23.
                    || !super::raster::empty_border(i, f.extent)
            })
        {
            return None;
        }
        // 每图两轴都能放入 48 子格时，独立重建的固定成本占优。
        if mode == AxisMode::Packed
            && f.instances
                .iter()
                .all(|i| i.params[0] != 1. || i.rect[2].max(i.rect[3]) <= 11.75)
        {
            return None;
        }
        let plan = TilePlan {
            data: f.tile_data(),
            dirty_count: f.tile_count(),
            ..Default::default()
        };
        let hits = f.split_paths(&plan, &mut self.slots);
        if hits == 0 || (!mixed && hits != f.tile_count()) {
            return None;
        }
        let prefix = u32::try_from(f.tiles.data.len()).ok()?;
        let rows = mode != AxisMode::Cell;
        let limit = (f.grid_budget.unwrap_or(u64::MAX) / 4).min(crate::MAX_WORDS as u64) as u32;
        let mut stats = AxisStats::default();
        if limit == 0 {
            return None;
        }
        self.candidates
            .try_reserve(8192usize.saturating_sub(self.candidates.len()))
            .ok()?;
        self.candidates.resize(8192, [0; 3]);
        self.candidates.fill([0; 3]);
        let pack = mode == AxisMode::Packed;
        self.buckets.clear();
        if pack {
            self.buckets.try_reserve(n).ok()?;
        }
        self.images.clear();
        self.images.try_reserve(n).ok()?;
        tail.try_reserve(n * 3).ok()?;
        tail.resize(3 * n, 0);
        let mut words = 0u32;
        let mut pixels = 0u32;
        let mut horiz = 0u32;

        for (id, it) in f.instances.iter().enumerate() {
            if it.params[0] != 1. {
                continue;
            }
            // 重建图按整像素平移共享，命中后只需保留实例到像素块的映射。
            let bucket = slot([
                it.params[1].to_bits(),
                it.rect[0].fract().to_bits(),
                it.rect[1].fract().to_bits(),
            ]);
            let prev = &mut self.candidates[bucket][2];
            if *prev != 0 {
                let j = *prev as usize - 1;
                let old = &f.instances[j];
                if it.params[1] == old.params[1]
                    && it.rect[2..] == old.rect[2..]
                    && it.rect[0].fract() == old.rect[0].fract()
                    && it.rect[1].fract() == old.rect[1].fract()
                {
                    tail[id] = tail[j];
                    continue;
                }
            }
            *prev = id as u32 + 1;
            let table = it.params[1].to_bits() as usize;
            let base = table + 2 * it.params[2] as usize;
            let mut axes = [0; 2];
            for axis in 0..2 {
                let k = key(it, axis);
                let idx = slot(k);
                let prior = self.candidates[idx][axis];
                let idx = if prior != 0 && key(&f.instances[prior as usize - 1], axis) != k {
                    idx ^ 4096
                } else {
                    idx
                };
                let candidate = &mut self.candidates[idx][axis];
                if *candidate != 0 && key(&f.instances[*candidate as usize - 1], axis) == k {
                    axes[axis] = tail[n + 2 * (*candidate as usize - 1) + axis];
                } else {
                    *candidate = id as u32 + 1;
                    stats.tasks[axis] += 1;
                    axes[axis] = words;
                    words += 2 * ((f.words[table] as usize - base) / 8) as u32;
                    if words > limit {
                        return None;
                    }
                    let mut m = f.words[base - 1] as usize;
                    let mut left = f.words[m];
                    m += 1;
                    while left > 0 {
                        let count = left.min(8);
                        let pitch = (f32::from_bits(f.words[m + axis]) * it.rect[2 + axis] * 4.)
                            .ceil() as u32
                            + 3;
                        if pitch > 128 {
                            return None;
                        }
                        stats.max_pitch = stats.max_pitch.max(pitch);
                        stats.roots[axis] += count * pitch;
                        tail.try_reserve(5).ok()?;
                        tail.extend([
                            id as u32 | (axis as u32) << 16,
                            (m as u32 + 2) | ((count - 1) << 29),
                            axes[axis],
                            words,
                            pitch,
                        ]);
                        words += count
                            * pitch
                            * if mode != AxisMode::Cell && axis == 1 {
                                2
                            } else {
                                1
                            };
                        if words > limit {
                            return None;
                        }
                        left -= count;
                        m += count as usize + 2;
                    }
                    if axis == 1 && pack {
                        self.buckets.push([axes[1], 0, 0]);
                        axes[1] = stats.tasks[1] - 1;
                    }
                }
                tail[n + 2 * id + axis] = axes[axis];
            }
            tail[id] = pixels;
            let width = it.rect[2].ceil() as u32 + 5;
            let height = (it.rect[3] * 4.).ceil() as u32 + 1;
            if pack {
                self.buckets[axes[1] as usize][1] += 1;
            }
            self.images.push([id as u32, axes[0], axes[1], horiz]);
            pixels += width * (it.rect[3].ceil() as u32 + 5);
            stats.rows += height;
            if rows {
                horiz += width * height;
            }
        }
        tail.drain(n..3 * n);
        let start = n;
        let jobs = (tail.len() - start) / 5;
        let image_start = tail.len();
        stats.images = self.images.len() as u32;
        // 平均不足四图时低利用率和额外派发抵消了分组收益。
        let pack = pack && self.images.len() >= 4 * self.buckets.len();
        if !pack && !self.buckets.is_empty() {
            for image in &mut self.images {
                image[2] = self.buckets[image[2] as usize][0];
            }
        }
        tail.try_reserve(self.images.len() * 7).ok()?;
        if pack {
            // 单轴身份已连续编号，直接按桶散布，保持桶内实例顺序。
            let mut cursor = 0;
            for [_, len, next] in &mut self.buckets {
                *next = cursor;
                cursor += *len;
            }
            tail.resize(image_start + 4 * self.images.len(), 0);
            for &[id, x, y, h] in &self.images {
                let [base, _, next] = &mut self.buckets[y as usize];
                let offset = image_start + 4 * (*next as usize);
                tail[offset..offset + 4].copy_from_slice(&[id, x, *base, h]);
                *next += 1;
            }
        } else {
            tail.extend_from_slice(self.images.as_flattened());
        }
        let row_start = tail.len();
        self.narrow.clear();
        if pack {
            self.narrow.try_reserve(3 * self.images.len()).ok()?;
        }
        if rows {
            let mut index = 0;
            let mut buckets = self.buckets.iter();
            while index < self.images.len() {
                let mut left = if pack { buckets.next()?[1] as usize } else { 1 };
                while left != 0 {
                    let log = left.min(8).ilog2();
                    let count = 1usize << log;
                    let mut h = 0;
                    let mut small = pack;
                    for i in index..index + count {
                        let rect = f.instances[tail[image_start + 4 * i] as usize].rect;
                        h = h.max((rect[3] * 4.).ceil() as u32 + 1);
                        small &= rect[2] * 4. <= 47.;
                    }
                    let dest = if small { &mut self.narrow } else { &mut *tail };
                    // 低 16 位为第一张图，其次为首行和 log2(图数)。
                    // 组内同一图的相邻行连续，尾桶按二次幂拆分，无重复写入。
                    for y in (0..h).step_by(32 >> log) {
                        dest.push(index as u32 | (y << 16) | (log << 24));
                    }
                    index += count;
                    left -= count;
                }
            }
        }
        let narrow_start = tail.len();
        tail.extend_from_slice(&self.narrow);
        let groups = (narrow_start - row_start) as u32;
        let end = prefix as usize + tail.len();
        if words + horiz + pixels > limit || end + self.slots.len() > crate::MAX_WORDS {
            return None;
        }
        stats.grid_bytes = words as u64 * 4;
        stats.horizontal_bytes = horiz as u64 * 4;
        stats.row_groups = (tail.len() - row_start) as u32;
        let slots = if self.slots.is_empty() {
            0
        } else {
            tail.try_reserve(self.slots.len()).ok()?;
            tail.extend_from_slice(&self.slots);
            end as u32
        };
        stats.tile_upload_bytes = (prefix as u64 + tail.len() as u64) * 4;

        let images = prefix + image_start as u32;
        let stamp = StampPlan {
            glyphs: true,
            lookup: prefix,
            base: words + horiz,
            count: stats.images,
            start: images,
            hits,
            slots,
            bytes: pixels as u64 * 4,
            ..Default::default()
        };
        let mut work = Work {
            axis: stats,
            stamp,
            ..Default::default()
        };
        work.area.lookup = images;
        work.area.base = words;
        work.stages = [
            Dispatch::new(
                if mode != AxisMode::Cell {
                    Kernel::AxisProject
                } else {
                    Kernel::AxisGrid
                },
                jobs as u32,
                prefix + start as u32,
            ),
            Dispatch::new(
                if !pack {
                    Kernel::AxisRows
                } else {
                    Kernel::AxisPack
                },
                groups,
                prefix + row_start as u32,
            ),
            Dispatch::new(
                Kernel::AxisNarrow,
                self.narrow.len() as u32,
                prefix + narrow_start as u32,
            ),
            Dispatch::new(
                if pack {
                    Kernel::AxisStripe
                } else if rows {
                    Kernel::AxisVertical
                } else {
                    Kernel::AxisCell
                },
                stats.images,
                images,
            ),
        ];
        work.batches[0] = Dispatch::new(Kernel::GlyphGather, hits, 0);
        if hits < f.tile_count() {
            work.batches[2] = Dispatch::new(Kernel::Jump, f.tile_count() - hits, hits);
        }
        Some((work, (words + horiz + pixels) as u64 * 4))
    }
}
