//! 每包最多 8 条单调曲线，每个工作组只处理每条曲线最多 64 个子区域。
//! 控制点地址顺序与透明合成顺序都保持不变，仅对预求交任务按跨度排序。
use super::{Batch, Error, Instance, glyph::Piece};

const EDGES: usize = 8;
const CHUNK: u32 = 64;
pub(super) const JOB_WORDS: usize = 6;
// 每个槽保存一个子区域左右（或上下）边界的两个 FP32 参数，零地址表示直接积分。
const MAX_SLOTS: u32 = 16 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Grid {
    pub start: u32,
    pub count: u32,
    pub slots: u32,
}

pub(super) fn pack(
    words: &mut Vec<u32>,
    curves: &[Piece],
    order: &mut Vec<usize>,
    base: usize,
) -> Result<(), Error> {
    order.retain(|&i| curves[i].degree > 1 && curves[i].bounds(1).0 != curves[i].bounds(1).1);
    let span = |i: usize, axis| {
        let (a, b) = curves[i].bounds(axis);
        (b - a) as f32
    };
    let length = |i| span(i, 0) + span(i, 1);
    order.sort_unstable_by(|&i, &j| length(j).total_cmp(&length(i)));
    let n = 1 + order.len() + 2 * order.len().div_ceil(EDGES);
    if words.len() + n > 1 << 24 {
        return Err(Error::Capacity);
    }
    words.try_reserve(n).map_err(|_| Error::Capacity)?;
    words.push(order.len() as u32);
    for chunk in order.chunks(EDGES) {
        for axis in 0..2 {
            words.push(
                chunk
                    .iter()
                    .map(|&i| span(i, axis))
                    .fold(0., f32::max)
                    .to_bits(),
            );
        }
        for &i in chunk {
            words.push((curves[i].degree as u32) << 30 | (base + 8 * i) as u32);
        }
    }
    Ok(())
}

pub(super) fn schedule(
    items: &mut [Instance],
    batches: &[Batch],
    words: &[u32],
    scale: f32,
    extent: [u32; 2],
    jobs: &mut Vec<u32>,
    budget: u64,
) -> Result<Grid, Error> {
    let limit = (budget / 8).min(MAX_SLOTS as u64) as u32;
    if limit == 0 {
        return Ok(Grid::default());
    }
    let mut grid = Grid {
        start: jobs.len() as u32,
        ..Default::default()
    };
    // 直接映射只定位候选，冲突最多损失一次复用。仅记录已完整排定的实例。
    let mut recent = [u32::MAX; 1024];
    for batch in batches {
        // 限制长曲线在小裁剪框外产生的工作。裁剪起点按整像素向外取整，
        // 表以 1/4 像素为单位，未覆盖到的数值边界仍由直接积分接管。
        let [x0, y0, _, _] = batch.clip;
        let x0 = x0.min(65535);
        let y0 = y0.min(65535);
        let l = x0 as f32;
        let t = y0 as f32;
        let r = batch.bounds[2].min(extent[0] as f32);
        let b = batch.bounds[3].min(extent[1] as f32);
        let cap_x = ((r - l) * 4.).ceil() as u32;
        let cap_y = ((b - t) * 4.).ceil() as u32;
        for index in batch.range.clone() {
            let item = items[index as usize];
            if item.params[0] != 1. || item.color[3] == 0. {
                continue;
            }
            let [x, y, w, h] = item.rect.map(|v| v * scale);
            if x.max(batch.bounds[0]) >= (x + w).min(r)
                || y.max(batch.bounds[1]) >= (y + h).min(b)
                || ![x, y, w, h].iter().all(|v| v.abs() <= 65536.)
            {
                continue;
            }
            let table = item.params[1] as usize;
            let base = table + 2 * item.params[2] as usize;
            let mut meta = words[base - 1] as usize;
            let mut left = words[meta];
            if left == 0 {
                continue;
            }
            // 物理原点相差整格时，平移后的局部坐标逐位相同。只在单位比例
            // 和非负原点使用此条件，避免乘法舍入和负数取整改变网格相位。
            let phase = [(x * 4.).fract(), (y * 4.).fract()];
            let slot = (table as u32
                ^ phase[0].to_bits().rotate_left(17)
                ^ phase[1].to_bits().rotate_left(21))
            .wrapping_mul(0x9e3779b9)
                >> 22;
            let previous = &mut recent[slot as usize];
            let share = scale == 1. && x >= 0. && y >= 0.;
            if share
                && let Some(old) = items.get(*previous as usize)
                && old.params[1] == item.params[1]
                && old.rect[2..] == item.rect[2..]
                && [(old.rect[0] * 4.).fract(), (old.rect[1] * 4.).fract()] == phase
            {
                items[index as usize].params[3] = old.params[3];
                continue;
            }
            meta += 1;
            // 每段两个槽存坐标起点及输出布局。按控制点偏移直接索引。
            let header = grid.slots.max(1);
            let mut dst = header + 2 * ((words[table] - base as u32) / 8);
            let start = jobs.len();
            while left != 0 {
                let count = left.min(EDGES as u32);
                let pitch = |i: usize, size: f32| {
                    (f32::from_bits(words[meta + i]) * size * 4.).ceil() as u32 + 3
                };
                let sx = pitch(0, w).min(cap_x);
                let sy = pitch(1, h).min(cap_y);
                let stride = sx + sy;
                // 超大图元或预算不足时整实例回退，不发布部分初始化的地址。
                if sx > 65535 || sy > 65535 || dst + count * stride > limit {
                    jobs.truncate(start);
                    break;
                }
                let groups = stride.div_ceil(CHUNK);
                jobs.try_reserve(groups as usize * JOB_WORDS)
                    .map_err(|_| Error::Capacity)?;
                for group in 0..groups {
                    jobs.extend([
                        index,
                        (meta as u32 + 2) | (count << 24),
                        sx | (sy << 16),
                        dst,
                        group * CHUNK,
                        x0 | (y0 << 16),
                    ]);
                }
                dst += count * stride;
                meta += 2 + count as usize;
                left -= count;
            }
            if left == 0 {
                items[index as usize].params[3] = header as f32;
                if share {
                    *previous = index;
                }
                grid.slots = dst;
            }
        }
    }
    u32::try_from(jobs.len()).map_err(|_| Error::Capacity)?;
    grid.count = (jobs.len() as u32 - grid.start) / JOB_WORDS as u32;
    Ok(grid)
}

/// 同帧覆盖率调度，所有地址均为字偏移。每条任务处理 128 个 FP32 面积。
#[derive(Default)]
pub struct AreaPlan {
    /// 每个实例对应一个输出首地址，零表示未复用。
    pub lookup: u32,
    /// 每条任务两个字，依次为代表实例和局部起点。
    pub start: u32,
    /// 工作组总数。
    pub count: u32,
    /// 交点缓冲尾部的附加字节。
    pub bytes: u64,
}

impl super::Frame2d {
    /// 只供完整 Mitchell 更新使用。追加至槽号表之后，失败不改变已有调度。
    /// 共享的交点表头已验证轮廓、尺寸和四分之一像素相位相同，颜色独立。
    pub fn plan_areas(&self, order: &mut Vec<u32>, scratch: &mut Vec<u32>) -> AreaPlan {
        const CAP: u32 = 2 * 1024 * 1024;
        // 限制临时量，并遵守调用端的交点缓冲总预算。
        let available = self
            .grid_budget
            .unwrap_or(u64::MAX)
            .saturating_sub(u64::from(self.grid.slots) * 8);
        let cap = (available / 4).min(u64::from(CAP)) as u32;
        let n = self.instances.len();
        let slots = self.grid.slots as usize;
        let prefix = self.tiles.data.len() + order.len();
        let mut plan = AreaPlan::default();
        if cap < 128
            || self.scale != 1.
            || slots == 0
            || slots > 262144
            || !(8..=262144).contains(&n)
            || prefix + n + 32768 > u32::MAX as usize
            || scratch
                .try_reserve(slots.saturating_sub(scratch.len()))
                .is_err()
        {
            return plan;
        }
        scratch.clear();
        scratch.resize(slots, 0);
        for item in &self.instances {
            if item.params[0] == 1. && item.params[3] > 0. {
                scratch[item.params[3] as usize] += 1;
            }
        }
        if !scratch.iter().any(|&v| v >= 8) || order.try_reserve(n + 32768).is_err() {
            return plan;
        }
        let offset = order.len();
        order.resize(offset + n, 0);
        let base = 2 * self.grid.slots;
        let mut next = base;
        for (id, item) in self.instances.iter().enumerate() {
            if item.params[0] != 1. || item.params[3] == 0. {
                continue;
            }
            let slot = &mut scratch[item.params[3] as usize];
            if *slot < 8 {
                continue;
            }
            if *slot & (1 << 31) == 0 {
                let [_, _, w, h] = item.rect;
                if w > 64. || h > 64. {
                    *slot = 0;
                    continue;
                }
                let cells = ((4. * w).ceil() as u32 + 1) * ((4. * h).ceil() as u32 + 1);
                let words = cells.next_multiple_of(128);
                if next - base + words > cap {
                    *slot = 0;
                    continue;
                }
                *slot = next | (1 << 31);
                for j in (0..words).step_by(128) {
                    order.extend([id as u32, j]);
                }
                next += words;
            }
            order[offset + id] = *slot & 0x7fff_ffff;
        }
        if next == base {
            order.truncate(offset);
            return plan;
        }
        plan.lookup = prefix as u32;
        plan.start = (prefix + n) as u32;
        plan.count = ((order.len() - offset - n) / 2) as u32;
        plan.bytes = u64::from(next - base) * 4;
        plan
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glyph;

    #[test]
    fn areas_preserve_prefix_and_respect_budget() {
        let mut f = crate::Frame2d::default();
        f.scale = 1.;
        f.grid.slots = 12;
        f.tiles.data = vec![0; 20];
        f.instances = vec![
            Instance {
                rect: [0., 0., 5., 7.],
                color: [1.; 4],
                params: [1., 0., 1., 1.]
            };
            16
        ];
        for item in &mut f.instances[8..] {
            item.params[3] = 7.;
        }
        let mut scratch = Vec::new();
        let mut order = vec![4, 2];
        f.grid_budget = Some(96 + 2559);
        assert_eq!(f.plan_areas(&mut order, &mut scratch).count, 0);
        assert_eq!(order, [4, 2]);
        f.grid_budget = Some(96 + 2560);
        let plan = f.plan_areas(&mut order, &mut scratch);
        assert_eq!(
            (plan.lookup, plan.start, plan.count, plan.bytes),
            (22, 38, 5, 2560)
        );
        assert_eq!(order[2..10], [24; 8]);
        assert_eq!(order[10..18], [0; 8]);
        assert_eq!(order[18..], [0, 0, 0, 128, 0, 256, 0, 384, 0, 512]);
    }
    #[test]
    fn translated_instances_share_only_exact_grid_phases() {
        use render2d::OutlineSegment::Cubic;
        let mut words = Vec::new();
        let mut edges = [Piece::new(Cubic([
            [0., 0.],
            [0.1, 0.1],
            [0.9, 0.9],
            [1., 1.],
        ]))];
        let glyph = glyph::pack(&mut words, &mut edges, &mut Vec::new())
            .unwrap()
            .unwrap();
        let mut items = [0., 32.25, 64.125, 96.125].map(|x| Instance {
            rect: [x, 0., 12., 8.],
            color: [1.; 4],
            params: [1., glyph.table as f32, glyph.bands as f32, 0.],
        });
        items[3].rect[2] = 13.;
        let batch = Batch {
            range: 0..4,
            bounds: [0., 0., 128., 16.],
            clip: [0, 0, 128, 16],
        };
        schedule(
            &mut items,
            &[batch],
            &words,
            1.,
            [128, 16],
            &mut Vec::new(),
            u64::MAX,
        )
        .unwrap();
        let [a, b, c, d] = items.map(|i| i.params[3]);
        assert!(a > 0. && a == b && b != c && c != d);
    }

    #[test]
    fn long_edges_are_split_and_budget_rollback_is_per_instance() {
        use render2d::OutlineSegment::Cubic;
        let mut words = Vec::new();
        let mut curves = [Piece::new(Cubic([[0., 0.], [0.1, 0.1], [0.9, 0.9], [1., 1.]])); 9];
        let glyph = glyph::pack(&mut words, &mut curves, &mut Vec::new())
            .unwrap()
            .unwrap();
        let item = Instance {
            rect: [0., 0., 512., 100.],
            color: [1.; 4],
            params: [1., glyph.table as f32, glyph.bands as f32, 0.],
        };
        let batch = Batch {
            range: 0..2,
            bounds: [0., 0., 512., 100.],
            clip: [0, 0, 512, 100],
        };
        let run = |budget| {
            let mut items = [item; 2];
            items[1].rect[0] = 0.125;
            let mut jobs = vec![42];
            let grid = schedule(
                &mut items,
                std::slice::from_ref(&batch),
                &words,
                1.,
                [512, 100],
                &mut jobs,
                budget,
            )
            .unwrap();
            (items, jobs, grid)
        };
        let (items, jobs, grid) = run(u64::MAX);
        let n = (4u32 * (512 + 100)).div_ceil(CHUNK);
        assert_eq!(grid.count, 4 * n);
        assert_eq!(grid.start, 1);
        for (i, job) in jobs[1..].chunks_exact(JOB_WORDS).enumerate() {
            assert_eq!(job[4], i as u32 % n * CHUNK);
            assert_eq!(job[0], i as u32 / (2 * n));
            assert_eq!(job[1] >> 24, if i as u32 / n % 2 == 0 { 8 } else { 1 });
        }
        let one = items[1].params[3] as u64 * 8;
        let (limited, partial, g) = run(one);
        assert_eq!(g.count, 2 * n);
        assert_eq!(g.slots as u64 * 8, one);
        assert_eq!(limited[1].params[3], 0.);
        assert_eq!(partial, jobs[..partial.len()]);
        let (empty, none, g) = run(one - 1);
        assert!(empty.iter().all(|item| item.params[3] == 0.));
        assert_eq!((g.slots, g.count), (0, 0));
        assert_eq!(none, [42]);
    }
}
