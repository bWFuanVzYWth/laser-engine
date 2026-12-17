//! 几何地址仅在当前轮廓代次有效，光栅号只在本计划内有效。
//! 颜色和裁剪留在绘制实例上。交点表与面积表都是可选的求值结果。
use super::{Error, Instance};
use std::num::NonZeroU32;

#[derive(PartialEq)]
struct GeometryId(u32);
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct DrawId(pub(super) u32);
#[derive(Clone, Copy, PartialEq, Eq)]
struct RasterId(NonZeroU32);
impl RasterId {
    fn index(self) -> usize {
        self.0.get() as usize - 1
    }
}

#[derive(PartialEq)]
struct RasterKey {
    geometry: GeometryId,
    size: [f32; 2],
    phase: [f32; 2],
}
impl RasterKey {
    fn new(item: &Instance) -> Self {
        let [x, y, w, h] = item.rect;
        Self {
            geometry: GeometryId(item.params[1].to_bits()),
            size: [w, h],
            phase: [(x * 4.).fract(), (y * 4.).fract()],
        }
    }
    fn slot(&self) -> usize {
        ((self.geometry.0
            ^ self.phase[0].to_bits().rotate_left(17)
            ^ self.phase[1].to_bits().rotate_left(21))
        .wrapping_mul(0x9e3779b9)
            >> 22) as usize
    }
}

// 固定大小候选表只用于定位。冲突时多建一个等价实例，不能用槽号判等。
pub(super) struct Candidates([Option<RasterId>; 1024]);
impl Default for Candidates {
    fn default() -> Self {
        Self([None; 1024])
    }
}

struct Raster {
    draw: DrawId,
    uses: u32,
}
#[derive(Default)]
pub(super) struct Rasters {
    by_draw: Vec<Option<RasterId>>,
    entries: Vec<Raster>,
}
impl Rasters {
    pub(super) fn clear(&mut self) {
        self.entries.clear();
        self.by_draw.clear();
    }
    pub(super) fn reset(&mut self, n: usize) -> Result<(), Error> {
        self.clear();
        self.by_draw.try_reserve(n).map_err(|_| Error::Capacity)?;
        self.by_draw.resize(n, None);
        Ok(())
    }
    pub(super) fn index(&self, draw: u32) -> Option<usize> {
        self.by_draw
            .get(draw as usize)
            .copied()
            .flatten()
            .map(RasterId::index)
    }
    // 当前只对单位缩放、非负原点证明四分之一格平移等价。其他实例独占条目。
    pub(super) fn bind(
        &mut self,
        recent: &mut Candidates,
        items: &[Instance],
        draw: DrawId,
        scale: f32,
    ) -> Result<DrawId, Error> {
        let item = &items[draw.0 as usize];
        let key = RasterKey::new(item);
        let slot = &mut recent.0[key.slot()];
        let share = scale == 1. && item.rect[0] >= 0. && item.rect[1] >= 0.;
        if share && let Some(id) = *slot {
            let raster = &mut self.entries[id.index()];
            if key == RasterKey::new(&items[raster.draw.0 as usize]) {
                raster.uses += 1;
                self.by_draw[draw.0 as usize] = Some(id);
                return Ok(raster.draw);
            }
        }
        self.entries.try_reserve(1).map_err(|_| Error::Capacity)?;
        self.entries.push(Raster { draw, uses: 1 });
        let id = RasterId(NonZeroU32::new(self.entries.len() as u32).ok_or(Error::Capacity)?);
        self.by_draw[draw.0 as usize] = Some(id);
        if share {
            *slot = Some(id);
        }
        Ok(draw)
    }
}

/// 同帧覆盖率调度，所有地址均为字偏移。每条任务处理 128 个 FP32 面积。
#[derive(Default, Clone, Copy)]
pub struct AreaPlan {
    include_rare: bool,
    /// 面积数据在交点缓冲内的起始字偏移。
    pub base: u32,
    /// 每个实例对应一个 16 位输出块号，零表示未复用。
    pub lookup: u32,
    /// 每条任务两个字，依次为代表实例和局部起点。
    pub start: u32,
    /// 工作组总数。
    pub count: u32,
    /// 交点缓冲尾部的附加字节。
    pub bytes: u64,
}

const CHUNK: u32 = 128;
fn area_jobs(w: f32, h: f32) -> u32 {
    let cells = ((4. * w).ceil() as u32 + 1) * ((4. * h).ceil() as u32 + 1);
    cells.div_ceil(CHUNK)
}

impl super::Frame2d {
    /// 本帧有效的路径光栅条目数。重分块后重新编号。
    pub fn raster_count(&self) -> usize {
        self.rasters.entries.len()
    }

    pub(super) fn has_area_candidates(&self) -> bool {
        self.rasters.entries.iter().any(|r| r.uses >= 8)
    }

    /// 完整 Mitchell 更新时，将面积表和任务追加在槽号之后。无任务时保持原数组。
    /// 表中每个 u16 是从 1 开始的 128 格块号。stamps 表示后续还会规划单通道重建。
    pub fn plan_areas(&self, order: &mut Vec<u32>, stamps: bool) -> AreaPlan {
        const MAX_JOBS: u32 = 16384;
        let available = self
            .grid_budget
            .unwrap_or(u64::MAX)
            .saturating_sub(u64::from(self.grid.slots) * 8);
        let cap = (available / (4 * CHUNK as u64)).min(MAX_JOBS as u64) as u32;
        let n = self.instances.len();
        let prefix = self.tiles.data.len() + order.len();
        let lookup = n.div_ceil(2);
        let max_words = lookup + 2 * cap as usize;
        if cap == 0
            || self.scale != 1.
            || self.filter != super::ReconstructionFilter::Mitchell
            || self.extent.contains(&0)
            || !(8..=262144).contains(&n)
            || prefix + max_words > u32::MAX as usize
            || !self.has_area_candidates()
            || order.try_reserve(max_words).is_err()
        {
            return AreaPlan::default();
        }
        // 少量低频相位会迫使整批启动解析管线。仅在高复用、外框小且全部
        // 面积不超过 2 MiB 时补齐，同时为重建保留完整的 2 MiB 预算。
        let include_rare =
            stamps && available >= 4 * 1024 * 1024 && self.raster_count() <= n / 16 && {
                let mut uses = 0;
                let mut jobs = 0;
                self.rasters.entries.iter().all(|r| {
                    uses += r.uses;
                    let [_, _, w, h] = self.instances[r.draw.0 as usize].rect;
                    if w > 32. || h > 32. {
                        return false;
                    }
                    jobs += area_jobs(w, h);
                    jobs <= 4096
                }) && uses >= 16 * self.raster_count() as u32
            };
        let offset = order.len();
        order.resize(offset + lookup, 0);
        let mut count = 0;
        for r in &self.rasters.entries {
            if r.uses < 8 && !include_rare {
                continue;
            }
            let id = r.draw.0 as usize;
            let [_, _, w, h] = self.instances[id].rect;
            if w > 64. || h > 64. {
                continue;
            }
            let jobs = area_jobs(w, h);
            if count + jobs > cap {
                continue;
            }
            order[offset + id / 2] |= (count + 1) << ((id % 2) * 16);
            for j in 0..jobs {
                order.extend([r.draw.0, j * CHUNK]);
            }
            count += jobs;
        }
        if count == 0 {
            order.truncate(offset);
            return AreaPlan::default();
        }
        // 尾部普通形状增删不会移动前缀中的路径。跳过未登记光栅身份的绘制。
        for (id, raster) in self.rasters.by_draw.iter().take(n).enumerate() {
            if let Some(raster) = raster {
                let source = self.rasters.entries[raster.index()].draw.0 as usize;
                let block = (order[offset + source / 2] >> ((source % 2) * 16)) & 65535;
                order[offset + id / 2] |= block << ((id % 2) * 16);
            }
        }
        AreaPlan {
            include_rare,
            base: 2 * self.grid.slots,
            lookup: prefix as u32,
            start: (prefix + lookup) as u32,
            count,
            bytes: u64::from(count * CHUNK) * 4,
        }
    }
}

/// 独占的逐帧工作区。每个面积条目最多对应 4×4 种整像素内的子格位置。
#[derive(Default)]
pub struct StampScratch(Vec<[u32; 16]>);

/// 同帧单通道重建。仅消费已经判定为分离且裁剪完整的路径块。
#[derive(Default, Clone, Copy)]
pub struct StampPlan {
    /// 为真时每个实例只派发一组，lookup 每项一个字，直接存储局部像素起点。
    pub glyphs: bool,
    /// 字形缓冲在交点缓冲中的起始字偏移。
    pub base: u32,
    /// 非 glyphs 模式每个绘制实例一个 u16，零表示缺失，其余为首个 8×8 块编号加一。
    pub lookup: u32,
    /// 每项任务一个字，低 20 位为实例号，高位为局部块坐标。
    pub start: u32,
    /// 重建工作组数。
    pub count: u32,
    /// 重排后的槽表起始字偏移。零表示全命中时直接使用物理槽号。
    pub slots: u32,
    /// 槽表前缀中可直接着色的块数。
    pub hits: u32,
    /// 字形缓冲用量。
    pub bytes: u64,
}

// 当最外侧子格与图元完全分离时，视口延拓与外部补零等价。
// 采用 0.5 px 余量，覆盖一个子格和坐标舍入。
pub(super) fn empty_border(item: &Instance, extent: [u32; 2]) -> bool {
    let [x, y, w, h] = item.rect;
    x >= 0.5 && y >= 0.5 && x + w + 0.5 <= extent[0] as f32 && y + h + 0.5 <= extent[1] as f32
}

fn phase(item: &Instance) -> usize {
    let [x, y, ..] = item.rect;
    ((x * 4.) as usize & 3) | (((y * 4.) as usize & 3) << 2)
}

impl super::Frame2d {
    pub(super) fn glyph_candidates(&self) -> bool {
        let n = self.instances.len();
        (128..=65535).contains(&n) && self.raster_count() >= n.div_ceil(2)
    }

    /// 完整 Mitchell 计划。混合批次须先由 split_paths 写入槽序。
    /// 每项存储相对字偏移，任一实例超出共享存储上限或预算不足则撤回整批。
    pub fn plan_glyphs(&self, isolated: u32, order: &mut Vec<u32>) -> StampPlan {
        if isolated < 128
            || isolated < self.tile_count().div_ceil(2)
            || (isolated < self.tile_count() && order.len() != self.tile_count() as usize)
        {
            return StampPlan::default();
        }
        let prefix = self.tiles.data.len();
        self.glyph_layout(
            isolated,
            order,
            prefix,
            if order.is_empty() { 0 } else { prefix as u32 },
        )
    }

    pub(super) fn glyph_layout(
        &self,
        isolated: u32,
        order: &mut Vec<u32>,
        prefix: usize,
        slots: u32,
    ) -> StampPlan {
        let n = self.instances.len();
        let start = order.len();
        if !self.glyph_candidates()
            || self.filter != super::ReconstructionFilter::Mitchell
            || self.scale != 1.
            || prefix + start + n > u32::MAX as usize
            || order.try_reserve(n).is_err()
        {
            return StampPlan::default();
        }
        // glyph_grid_main 每槽写一个字，通用交点管线每槽写两个字。
        let base = self.grid.slots;
        let budget = self
            .grid_budget
            .unwrap_or(u64::MAX)
            .saturating_sub(u64::from(base) * 4);
        let mut words = 0u32;
        // 23 px 最多占 93×93 子格，按 8 行取整后不超过 96 行。
        // 含滤波支撑后最多 28×28 个输出。不可见的实例没有有效光栅身份。
        for (id, item) in self.instances.iter().enumerate() {
            let [_, _, w, h] = item.rect;
            if item.params[0] != 1. {
                order.push(0);
                continue;
            }
            if self.rasters.index(id as u32).is_none()
                || w > 23.
                || h > 23.
                || !empty_border(item, self.extent)
            {
                order.truncate(start);
                return StampPlan::default();
            }
            order.push(words);
            words += (w.ceil() as u32 + 5) * (h.ceil() as u32 + 5);
        }
        let bytes = u64::from(words) * 4;
        if bytes > budget {
            order.truncate(start);
            return StampPlan::default();
        }
        StampPlan {
            glyphs: true,
            base,
            lookup: (prefix + start) as u32,
            slots,
            count: n as u32,
            hits: isolated,
            bytes,
            ..Default::default()
        }
    }

    /// 顺序调用 split_paths、plan_areas 后传入同一份完整更新计划与顺序表。
    /// 仅重排独立前缀。复用不足时撤回追加数据，前缀仍为相同槽的排列。
    pub fn plan_stamps(
        &self,
        plan: &super::TilePlan<'_>,
        isolated: u32,
        area: &AreaPlan,
        order: &mut Vec<u32>,
        scratch: &mut StampScratch,
    ) -> StampPlan {
        let n = self.instances.len();
        let len = order.len();
        let prefix = plan.data.len() / 4;
        let lookup = n.div_ceil(2);
        let base = u64::from(area.base) * 4 + area.bytes;
        let available = self.grid_budget.unwrap_or(u64::MAX).saturating_sub(base);
        let cap = (available / 256).min(8192) as u32;
        let all = isolated == self.tile_count();
        let extra = lookup + cap as usize + if all { isolated as usize } else { 0 };
        let phases = &mut scratch.0;
        phases.clear();
        if cap == 0
            || area.count == 0
            || isolated == 0
            || plan.dirty_count != self.tile_count()
            || prefix != self.tiles.data.len()
            || prefix + len + extra > u32::MAX as usize
            || order.try_reserve(extra).is_err()
            || phases.try_reserve(area.count as usize + 1).is_err()
        {
            return StampPlan::default();
        }
        // 以面积首块号直接索引，最多 16385 行，未入选的实例不占相位表。
        phases.resize(area.count as usize + 1, [0; 16]);
        let areas = area.lookup as usize - prefix;
        let block = |id: usize, words: &[u32]| {
            ((words[areas + id / 2] >> (16 * (id % 2))) & 65535) as usize
        };
        if !area.include_rare {
            for (id, item) in self.instances.iter().enumerate() {
                let row = block(id, order);
                if row != 0 {
                    phases[row][phase(item)] += 1;
                }
            }
        }
        order.resize(len + lookup, 0);
        let mut count = 0;
        // 第二遍从首个命中实例得到精确相位。高位区分尚未消费的次数和已分配的块。
        let mut direct = all;
        const READY: u32 = 1 << 31;
        for (id, item) in self.instances.iter().enumerate() {
            let row = block(id, order);
            if row == 0 {
                direct = false;
                continue;
            }
            let entry = &mut phases[row][phase(item)];
            if *entry < 8 && !area.include_rare {
                direct = false;
                continue;
            }
            if *entry & READY == 0 {
                let [_, _, w, h] = item.rect;
                let nx = (w.ceil() as u32 + 5).div_ceil(8);
                let ny = (h.ceil() as u32 + 5).div_ceil(8);
                if count + nx * ny > cap {
                    direct = false;
                    *entry = 0;
                    continue;
                }
                *entry = READY | (count + 1);
                for y in 0..ny {
                    for x in 0..nx {
                        order.push(id as u32 | (x << 20) | (y << 24));
                    }
                }
                count += nx * ny;
            }
            direct &= empty_border(item, self.extent);
            order[len + id / 2] |= (*entry & !READY) << (16 * (id % 2));
        }
        if count == 0 {
            order.truncate(len);
            return StampPlan::default();
        }
        // 全命中时省掉整个槽表以及每组的第一次间接读取。
        let (slots, hits) = if direct {
            (0, isolated as usize)
        } else {
            let slots = if all {
                let start = order.len();
                order.extend(0..isolated);
                start
            } else {
                0
            };
            let data = bytemuck::cast_slice::<_, u32>(plan.data);
            let mut hits = 0;
            for i in slots..slots + isolated as usize {
                let h = &data[order[i] as usize * 4..][..4];
                let border = (0..2).any(|k| h[k] < 2 || h[k] + 18 > self.extent[k]);
                if super::cache::refs(data, h, self.tile_count(), self.reference_stride()).all(
                    |[id, _]| {
                        let id = id as usize;
                        (order[len + id / 2] >> (16 * (id % 2))) & 65535 != 0
                            && (!border || empty_border(&self.instances[id], self.extent))
                    },
                ) {
                    order.swap(i, slots + hits);
                    hits += 1;
                }
            }
            ((prefix + slots) as u32, hits)
        };
        if hits < 128 || hits * 4 < count as usize {
            order.truncate(len);
            return StampPlan::default();
        }
        StampPlan {
            glyphs: false,
            base: (base / 4) as u32,
            lookup: (prefix + len) as u32,
            start: (prefix + len + lookup) as u32,
            count,
            slots,
            hits: hits as u32,
            bytes: u64::from(count) * 256,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identity_is_local_to_geometry_size_and_phase() {
        let mut items = [Instance {
            rect: [1.125, 2.25, 8., 12.],
            color: [1.; 4],
            params: [1., 8., 2., 0.],
        }; 7];
        items[1].rect[0] += 37.25;
        items[1].color = [0.2; 4];
        items[1].params[3] = 123.;
        items[2].rect[1] += 0.125;
        items[3].rect[2] += 1.;
        items[4].params[1] += 1.;
        items[5].rect[0] -= 2.;
        let mut rasters = Rasters::default();
        let mut recent = Candidates::default();
        rasters.reset(items.len()).unwrap();
        for i in 0..items.len() {
            rasters
                .bind(
                    &mut recent,
                    &items,
                    DrawId(i as u32),
                    if i == 6 { 1.5 } else { 1. },
                )
                .unwrap();
        }
        assert_eq!(rasters.index(0), rasters.index(1));
        assert_eq!(rasters.entries.len(), 6);
        for i in 2..7 {
            assert_ne!(rasters.index(0), rasters.index(i));
        }
    }

    #[test]
    fn glyph_storage_is_bounded_and_rolls_back_the_whole_batch() {
        let mut f = crate::Frame2d {
            extent: [8192, 64],
            scale: 1.,
            ..Default::default()
        };
        f.tiles.count = 128;
        f.grid.slots = 15;
        f.rasters.reset(128).unwrap();
        let mut recent = Candidates::default();
        for id in 0..128 {
            f.instances.push(Instance {
                rect: [2. + id as f32 * 32. + id as f32 / 1024., 2., 23., 23.],
                color: [1.; 4],
                params: [1., 8., 1., 0.],
            });
            f.rasters
                .bind(&mut recent, &f.instances, DrawId(id), 1.)
                .unwrap();
        }
        let mut order = Vec::new();
        let bytes = 128 * 28 * 28 * 4;
        f.grid_budget = Some(60 + bytes - 1);
        assert!(!f.plan_glyphs(128, &mut order).glyphs);
        assert!(order.is_empty());
        f.grid_budget = Some(60 + bytes);
        assert!(!f.plan_glyphs(127, &mut order).glyphs);
        let plan = f.plan_glyphs(128, &mut order);
        assert_eq!((plan.base, plan.count, plan.bytes), (15, 128, bytes));
        assert_eq!(order[127], 127 * 28 * 28);
        order.clear();
        for rect in [[0., 1., 8., 8.], [1., 1., 23.01, 8.], [1., 1., 8., 24.]] {
            f.instances[127].rect = rect;
            assert!(!f.plan_glyphs(128, &mut order).glyphs);
            assert!(order.is_empty());
        }
    }

    #[test]
    fn stamps_split_all_pixel_phases_and_fall_back_on_budget() {
        let mut f = crate::Frame2d {
            extent: [256, 256],
            scale: 1.,
            ..Default::default()
        };
        let mut recent = Candidates::default();
        f.rasters.reset(144).unwrap();
        for i in 0..144u32 {
            let x = 20. + 16. * (i % 12) as f32 + 0.25 * (i % 4) as f32;
            let y = 20. + 16. * (i / 12) as f32 + 0.25 * ((i / 4) % 4) as f32;
            f.instances.push(Instance {
                rect: [x, y, 3., 3.],
                color: [1.; 4],
                params: [1., 8., 1., 0.],
            });
            f.rasters
                .bind(&mut recent, &f.instances, DrawId(i), 1.)
                .unwrap();
        }
        assert_eq!(f.raster_count(), 1);
        f.batches.push(crate::Batch {
            clip: [0, 0, 256, 256],
            bounds: [0., 0., 256., 256.],
            range: 0..144,
        });
        f.tiles
            .build(&f.instances, &f.batches, 1., f.extent, f.filter)
            .unwrap();
        let mut scratch = StampScratch::default();
        f.jump_stats.paths = true;
        for budget in [0, 256, 4096] {
            f.grid_budget = Some(1024 + budget);
            let plan = crate::TilePlan {
                data: f.tile_data(),
                dirty_count: f.tile_count(),
                ..Default::default()
            };
            let mut order = Vec::new();
            let paths = f.split_paths(&plan, &mut order);
            assert_eq!(paths, 144);
            let area = f.plan_areas(&mut order, true);
            assert_eq!(area.bytes, 1024);
            let before = order.clone();
            let stamps = f.plan_stamps(&plan, paths, &area, &mut order, &mut scratch);
            if budget < 4096 {
                assert_eq!(stamps.count, 0);
                assert_eq!(order, before);
            } else {
                assert_eq!(stamps.slots, 0);
                assert_eq!((stamps.count, stamps.hits, stamps.bytes), (16, 144, 4096));
                let start = stamps.lookup as usize - f.tiles.data.len();
                for i in 0..144 {
                    assert_eq!(
                        (order[start + i / 2] >> (16 * (i % 2))) & 65535,
                        1 + (i % 16) as u32
                    );
                }
            }
        }
    }

    #[test]
    fn rare_phases_require_headroom_and_empty_borders() {
        let mut f = crate::Frame2d {
            extent: [1024, 64],
            scale: 1.,
            ..Default::default()
        };
        let mut recent = Candidates::default();
        f.rasters.reset(32).unwrap();
        for i in 0..32u32 {
            f.instances.push(Instance {
                rect: [if i == 0 { 0.125 } else { 16. * i as f32 }, 8., 3., 3.],
                color: [1.; 4],
                params: [1., 8., 1., 0.],
            });
            f.rasters
                .bind(&mut recent, &f.instances, DrawId(i), 1.)
                .unwrap();
        }
        assert!(!empty_border(&f.instances[0], f.extent));
        assert!(empty_border(&f.instances[1], f.extent));
        assert!(!empty_border(&f.instances[1], [19, 64]));
        assert_eq!(f.raster_count(), 2);
        for (stamps, budget, rare) in [
            (false, 1 << 22, false),
            (true, (1 << 22) - 1, false),
            (true, 1 << 22, true),
        ] {
            f.grid_budget = Some(budget);
            let mut order = Vec::new();
            let area = f.plan_areas(&mut order, stamps);
            assert_eq!(area.include_rare, rare);
            assert_eq!(order[0] & 65535 != 0, rare);
            assert_ne!(order[0] >> 16, 0);
        }
    }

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
        f.extent = [64, 64];
        f.instances[8..].iter_mut().for_each(|i| i.params[1] = 3.);
        f.rasters.reset(16).unwrap();
        let mut recent = Candidates::default();
        for i in 0..16 {
            f.rasters
                .bind(&mut recent, &f.instances, DrawId(i), 1.)
                .unwrap();
        }
        let mut order = vec![4, 2];
        f.grid_budget = Some(96 + 2559);
        assert_eq!(f.plan_areas(&mut order, true).count, 0);
        assert_eq!(order, [4, 2]);
        f.grid_budget = Some(96 + 2560);
        let plan = f.plan_areas(&mut order, true);
        assert_eq!(
            (plan.lookup, plan.start, plan.count, plan.bytes),
            (22, 30, 5, 2560)
        );
        assert_eq!(plan.base, 24);
        assert_eq!(order[2..6], [0x10001; 4]);
        assert_eq!(order[10..], [0, 0, 0, 128, 0, 256, 0, 384, 0, 512]);
    }
}
