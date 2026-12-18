//! 从已规范化的图元构造物理空间的单调边。将 x 限制到裁剪区间等价于补上裁剪壁。
use crate::{
    Error, Frame2d, Instance,
    glyph::Piece,
    jump_curve::{Curve, Edge, tick},
    jump_sweep::{Rgba, sweep},
};
#[derive(Default)]
struct Input {
    edges: Vec<Edge>,
    colors: Vec<[f32; 4]>,
    clip: [f64; 4],
    parity: Vec<bool>,
}
fn collinear(a: [f64; 2], b: [f64; 2], q: [f64; 2]) -> bool {
    let diff = |x: f64, y: f64| {
        let d = x - y;
        let u = x - d;
        let residual = (x - (d + u)) + (u - y);
        (residual == 0.).then_some(d)
    };
    let (Some(x), Some(y), Some(u), Some(v)) = (
        diff(b[0], a[0]),
        diff(b[1], a[1]),
        diff(q[0], a[0]),
        diff(q[1], a[1]),
    ) else {
        return false;
    };
    let product = x * v;
    product == y * u && x.mul_add(v, -product) == y.mul_add(u, -product)
}

impl Input {
    fn add(&mut self, c: Curve, a: f64, b: f64, winding: i32) {
        let [l, t, r, d] = self.clip;
        let a = a.max(t);
        let b = b.min(d);
        if a >= b {
            return;
        }
        // 直线的横向范围由两端决定，整段位于裁剪壁内时只需要裁剪高度。
        if let Curve::Bezier(p) = c
            && p.degree == 1
            && p.points[..2].iter().all(|q| l <= q[0] && q[0] <= r)
        {
            let (start, end) = (tick(a), tick(b));
            if start < end {
                self.edges.push(Edge {
                    curve: c,
                    layer: self.colors.len() - 1,
                    winding,
                    start,
                    end,
                });
            }
            return;
        }
        let x = c.x(a);
        let z = c.x(b);
        let mut cuts = [a, b, a, a];
        for (i, wall) in [l, r].into_iter().enumerate() {
            if x.min(z) < wall && wall < x.max(z) {
                cuts[2 + i] = c.y(wall).clamp(a, b);
            }
        }
        cuts.sort_unstable_by(f64::total_cmp);
        for pair in cuts.windows(2) {
            let start = tick(pair[0]);
            let end = tick(pair[1]);
            if start >= end {
                continue;
            }
            let x = c.x((pair[0] + pair[1]) * 0.5);
            let curve = if x < l || x > r {
                let w = x.clamp(l, r);
                Curve::line([w, pair[0]], [w, pair[1]])
            } else {
                c
            };
            self.edges.push(Edge {
                curve,
                layer: self.colors.len() - 1,
                winding,
                start,
                end,
            });
        }
    }
    fn piece(&mut self, mut p: Piece) {
        let a = p.points[0][1];
        let b = p.points[p.degree][1];
        if a == b {
            return;
        }
        if a > b {
            p.points[..=p.degree].reverse()
        }
        // 单调段所有控制点严格共线时，非匀速参数也表示同一条直线。
        // 检查差和乘积的舍入残差，禁止用距离阈值吞掉近共线弯曲。
        let first = p.points[0];
        let last = p.points[p.degree];
        if p.degree > 1
            && p.points[1..p.degree]
                .iter()
                .all(|&q| collinear(first, last, q))
        {
            p.points = [first, last, [0.; 2], [0.; 2]];
            p.degree = 1;
        }
        self.add(
            Curve::Bezier(p),
            a.min(b),
            a.max(b),
            if a > b { -1 } else { 1 },
        );
    }
    fn rect(&mut self, [x, y, w, h]: Rgba, r: f64, sign: i32) {
        if w <= 0. || h <= 0. {
            return;
        }
        for (wall, side) in [(x, -1.), (x + w, 1.)] {
            let dir = sign * side as i32;
            let a = y + r;
            let b = y + h - r;
            self.add(Curve::line([wall, a], [wall, b]), a, b, dir);
            if r > 0. {
                let cx = wall - side * r;
                self.add(Curve::Arc([cx, a], side * r, -1.), y, a, dir);
                self.add(Curve::Arc([cx, b], side * r, 1.), b, y + h, dir);
            }
        }
    }
    fn path(&mut self, words: &[u32], table: usize, bands: usize, [x, y, w, h]: Rgba) {
        for band in 0..bands {
            let i = table + 2 * band;
            for &tag in &words[words[i] as usize..words[i + 1] as usize] {
                if (tag >> 26) & 15 != band as u32 {
                    continue;
                }
                let addr = (tag & 0x03ff_ffff) as usize * 8;
                let read = |i: usize| f32::from_bits(words[addr + i]) as f64;
                let degree = (tag >> 30) as usize;
                let mut p = Piece {
                    degree,
                    points: [[0.; 2]; 4],
                };
                for (j, point) in p.points.iter_mut().enumerate().take(degree + 1) {
                    *point = [x + w * read(j * 2), y + h * read(j * 2 + 1)];
                }
                self.piece(p);
            }
        }
    }
    fn item(&mut self, item: Instance, words: &[u32], scale: f64) {
        let [kind, a, b, _] = item.params;
        if kind == 3. {
            for i in (a.to_bits() as usize..b.to_bits() as usize).step_by(10) {
                let read = |j: usize| f32::from_bits(words[i + j]) as f64;
                self.colors
                    .push(std::array::from_fn(|j| f32::from_bits(words[i + 6 + j])));
                self.path(
                    words,
                    words[i] as usize,
                    words[i + 1] as usize,
                    std::array::from_fn(|j| read(2 + j) * scale),
                );
            }
            return;
        }
        if item.color[3] == 0. {
            return;
        }
        self.colors.push(item.color);
        let rect = item.rect.map(|v| v as f64 * scale);
        let [x, y, w, h] = rect;
        if kind == 1. {
            self.path(words, a.to_bits() as usize, b as usize, rect)
        } else if kind == 2. {
            let u = a as f64 * scale;
            let v = b as f64 * scale;
            let points = [
                [x, y],
                [x + w, y + h],
                [x + w + u, y + h + v],
                [x + u, y + v],
                [x, y],
            ];
            // 凸包完全在裁剪框内时直接生成有向边，省去逐边裁剪和通用曲线构造。
            let [l, t, r, b] = self.clip;
            if points[..4]
                .iter()
                .all(|&[x, y]| l <= x && x <= r && t <= y && y <= b)
            {
                let times = points.map(|p| tick(p[1]));
                let layer = self.colors.len() - 1;
                self.edges.reserve(4);
                for i in 0..4 {
                    let (j, k, winding) = if times[i] < times[i + 1] {
                        (i, i + 1, 1)
                    } else if times[i] > times[i + 1] {
                        (i + 1, i, -1)
                    } else {
                        continue;
                    };
                    self.edges.push(Edge {
                        curve: Curve::line(points[j], points[k]),
                        layer,
                        winding,
                        start: times[j],
                        end: times[k],
                    });
                }
                return;
            }
            for ab in points.windows(2) {
                let Curve::Bezier(p) = Curve::line(ab[0], ab[1]) else {
                    unreachable!()
                };
                self.piece(p);
            }
        } else {
            let r = (a as f64 * scale).min(w.min(h) * 0.5);
            let d = b as f64 * scale;
            self.rect(rect, r, 1);
            if d > 0. {
                self.rect([x + d, y + d, w - 2. * d, h - 2. * d], (r - d).max(0.), -1);
            }
        }
    }
}
impl Frame2d {
    /// 最近成功准备的事件统计。尚未准备或准备失败时返回空。
    pub fn jump_stats(&self) -> Option<crate::JumpStats> {
        (!self.extent.contains(&0)).then_some(crate::JumpStats {
            local_tiles: self.runs.local as usize,
            paths: self.runs.paths,
            rect_tiles: self.runs.rectangles as usize,
            split_tiles: self.runs.split as usize,
            direct_refs: self.jump_stats.direct_refs,
            rect_refs: self.jump_stats.rect_refs,
            rect_layers: self.jump_stats.rect_layers,
            edges: self.jump_stats.edges,
            scan_bands: self.jump_stats.scan_bands,
            certificates: self.jump_stats.certificates,
            continuations: self.jump_stats.continuations,
            paired_events: self.jump_stats.paired_events,
            swaps: self.jump_stats.swaps,
            updates: self.jump_stats.updates,
            spans: self.jump_stats.spans,
            reduced: self.jump_stats.reduced,
            references: self.jump_stats.references,
            nodes: self.jump_stats.nodes,
        })
    }
    // 单一公共裁剪下，所有相交图元都必须是先画的填充包含后画的图元。
    // 先限制总引用再分块，防止仅为验证就展开 N 张全屏覆盖表。
    fn direct_jumps_eligible(&self, extent: [u32; 2], scale: f32) -> bool {
        let blocks = u64::from(extent[0].div_ceil(16)) * u64::from(extent[1].div_ceil(16));
        // 直接证明需要稠密索引，超出单缓冲范围交给通用扫描。
        if blocks > crate::MAX_WORDS as u64 || self.batches.is_empty() || scale != 1. {
            return false;
        }
        let mut mixed_fill = false;
        let mut has_path = false;
        let mut budget = 32 * (blocks + self.instances.len() as u64);
        for a in &self.instances {
            let [x, y, w, h] = a.rect;
            mixed_fill |= a.params[0] == 6.;
            has_path |= a.params[0] == 1.;
            if !matches!(a.params[0], 0. | 1. | 6.)
                || x.abs() > 65536.
                || y.abs() > 65536.
                || !(0.0..=65536.).contains(&w)
                || !(0.0..=65536.).contains(&h)
                || (a.params[0] == 1. && w.max(h) > 32.)
            {
                return false;
            }
            // 每轴至多 ceil((尺寸+3)/16)+1，另留一格容纳舍入。
            let n = (((w + 3.) / 16.).ceil() as u64 + 2) * (((h + 3.) / 16.).ceil() as u64 + 2);
            if n > budget {
                return false;
            }
            budget -= n;
        }
        !mixed_fill || has_path
    }

    pub(super) fn direct_jumps(&mut self, extent: [u32; 2], scale: f32) -> Result<bool, Error> {
        if !self.direct_jumps_eligible(extent, scale) {
            return Ok(false);
        }
        self.tiles
            .build(&self.instances, &self.batches, scale, extent, self.filter)?;
        // 原始填充须经绕数扫描，保留本次分块供 local_candidates 接管其他独立字形。
        if !self.paths.is_empty() && self.instances.iter().any(|i| i.params[0] == 6.) {
            return Ok(false);
        }
        let count = self.tiles.count as usize;
        let data = &self.tiles.data;
        let paths = self.instances.iter().all(|a| a.params[0] == 1.);
        let reuse = paths && self.filter == crate::ReconstructionFilter::Mitchell;
        // 多裁剪只允许逐块验证独立路径，包含链仍然要求共同裁剪。
        if self.batches.len() != 1 && !reuse {
            return Ok(false);
        }
        let unclipped = self.batches.len() == 1
            && self.batches[0].bounds == [0., 0., extent[0] as f32, extent[1] as f32];
        // 混排中的小路径优先复用专用管线，避免光标移到字间时整帧转入直接逐格积分。
        if !paths
            && self.instances.iter().any(|a| a.params[0] == 1.)
            && (0..self.tiles.count).any(|slot| self.isolated_tile(data, slot, unclipped, extent))
        {
            return Ok(false);
        }
        // 单轴依次分离只需比较相邻投影。小图层组共享一次全局包含性证明。
        let ordered = !reuse
            && (0..2).any(|k| {
                self.instances.windows(2).all(|pair| {
                    let a = pair[0].rect;
                    let b = pair[1].rect;
                    f64::from(a[k]) + f64::from(a[k + 2]) <= f64::from(b[k])
                })
            });
        let global = !reuse && !ordered && self.instances.len() <= 16;
        let all: [u32; 16] = std::array::from_fn(|i| i as u32);
        let mut parent = Vec::new();
        let stride = self.tiles.stride as usize;
        let mut refs = 0;
        for (slot, h) in data[..4 * count].as_chunks::<4>().0.iter().enumerate() {
            let ids = &data[h[2] as usize..h[3] as usize];
            if ids.len() > 16 * stride {
                return Ok(false);
            }
            refs += ids.len() / stride;
            if reuse {
                if !self.isolated_tile(data, slot as u32, unclipped, extent) {
                    return Ok(false);
                }
                continue;
            }
            if ordered || (global && slot != 0) {
                continue;
            }
            let (ids, step) = if global {
                (&all[..self.instances.len()], 1)
            } else {
                (ids, stride)
            };
            for j in (0..ids.len()).step_by(step) {
                let id = ids[j];
                let a = self.instances[id as usize];
                let [x, y, w, h] = a.rect.map(f64::from);
                for &prev in ids[..j].iter().step_by(step) {
                    let b = self.instances[prev as usize];
                    let [l, t, u, v] = b.rect.map(f64::from);
                    if x + w <= l || l + u <= x || y + h <= t || t + v <= y {
                        continue;
                    }
                    if b.params[0] != 0. || b.params[2] != 0. {
                        return Ok(false);
                    }
                    let r = f64::from(b.params[1]).min(0.5 * u.min(v));
                    let same = a.params[0] == 0. && a.rect == b.rect && a.params[1] == b.params[1];
                    let inside = x >= l
                        && y >= t
                        && x + w <= l + u
                        && y + h <= t + v
                        && ((x >= l + r && x + w <= l + u - r)
                            || (y >= t + r && y + h <= t + v - r));
                    if !same && !inside {
                        return Ok(false);
                    }
                    if parent.is_empty() {
                        parent.resize(self.instances.len(), u32::MAX)
                    }
                    parent[id as usize] = prev;
                }
            }
        }
        // 同一位置上覆盖的祖先构成一条包含链。每层存相对父层的预乘颜色差。
        // 系数允许负 RGB 和零 alpha，不能拿来按透明度剔除。
        if !parent.is_empty() {
            let mut colors = Vec::<[f64; 4]>::with_capacity(parent.len());
            for (item, id) in self.instances.iter_mut().zip(parent) {
                let bg = if id == u32::MAX {
                    [0.; 4]
                } else {
                    colors[id as usize]
                };
                let c = item.color.map(f64::from);
                let jump: [f64; 4] = std::array::from_fn(|k| c[k] - bg[k] * c[3]);
                colors.push(std::array::from_fn(|k| bg[k] + jump[k]));
                item.color = jump.map(|v| v as f32);
            }
        }
        self.jump_stats.direct_refs = refs;
        self.runs.paths = reuse;
        if reuse {
            self.schedule_geometry(extent, scale)?;
        }
        Ok(true)
    }
    // 直接路径已按支撑域分块，但只有部分块通过。对其余块的候选取并集，
    // 依原顺序只扫描一次。跨块轮廓可以同时参与独立积分和扫描。
    fn local_candidates(&mut self, extent: [u32; 2]) -> Option<Vec<bool>> {
        let count = self.tiles.count as usize;
        if count == 0 || self.tiles.stride != 1 || !self.instances.iter().any(|i| i.params[0] == 1.)
        {
            return None;
        }
        let bounds = self.batches[0].bounds;
        let unclipped =
            self.batches.len() == 1 && bounds == [0., 0., extent[0] as f32, extent[1] as f32];
        let mut slots = Vec::new();
        let mut refs = 0;
        for (slot, h) in self.tiles.data[..4 * count]
            .as_chunks::<4>()
            .0
            .iter()
            .enumerate()
        {
            if h[3] - h[2] <= 16
                && self.isolated_tile(&self.tiles.data, slot as u32, unclipped, extent)
            {
                refs += (h[3] - h[2]) as usize;
            } else {
                slots.push(slot);
            }
        }
        if refs == 0 || self.instances.len() + slots.len() + 1 > 1 << 20 {
            return None;
        }
        self.runs.local = slots.len() as u32;
        self.jump_stats.direct_refs = refs;
        self.runs.paths = self.filter == crate::ReconstructionFilter::Mitchell;
        if slots.is_empty() {
            return Some(Vec::new());
        }
        let mut selected = vec![false; self.instances.len()];
        let columns = extent[0].div_ceil(16);
        // 复用分块计数表。零表示保留直接积分，其他值指向块的首个引用。
        self.tiles.offsets.fill(0);
        let clear = self.instances.len() as u32;
        for &slot in &slots {
            let h = slot * 4;
            let data = &mut self.tiles.data;
            let first = data[h + 2] as usize;
            for &id in &data[first..data[h + 3] as usize] {
                selected[(id & 0xfffff) as usize] = true;
            }
            self.tiles.offsets[((data[h + 1] / 16) * columns + data[h] / 16) as usize] =
                first as u32;
            data[h + 3] = first as u32 + 1;
            data[first] = clear;
        }
        // 完全抵消的区域可能没有扫描输出，先引用透明矩形。
        self.instances.push(Instance {
            rect: [0.; 4],
            color: [0.; 4],
            params: [0.; 4],
        });
        Some(selected)
    }

    pub(super) fn jumps(
        &mut self,
        list: &render2d::DrawList,
        extent: [u32; 2],
        scale: f32,
    ) -> Result<(), Error> {
        let timer = self.profile.as_ref().map(|_| std::time::Instant::now());
        let selected = self.local_candidates(extent);
        if selected.as_ref().is_some_and(Vec::is_empty) {
            return self.schedule_geometry(extent, scale);
        }
        // 仅让小矩形本身支付稠密目录的成本。其他图层继续沿原边生成路径处理。
        let threshold = usize::try_from(
            (extent[0].div_ceil(16) as u64 * extent[1].div_ceil(16) as u64).div_ceil(8),
        )
        .unwrap_or(usize::MAX);
        let pending = selected.is_none()
            && self.rect_bins
            && self.device_bins
            && !self.cache_enabled
            && self.filter == crate::ReconstructionFilter::Mitchell
            && self.instances.len() >= threshold
            && self
                .instances
                .iter()
                .filter(|it| {
                    it.params[..3] == [0.; 3]
                        && it.rect[2] * scale <= 16.
                        && it.rect[3] * scale <= 16.
                })
                .nth(threshold - 1)
                .is_some();
        let mut fills = if pending {
            Vec::with_capacity(self.instances.len())
        } else {
            Vec::new()
        };
        let mut input = Input::default();
        input.colors.reserve(self.instances.len());
        if !pending && selected.is_none() && self.instances.len() >= 2048 {
            let quads = self
                .instances
                .iter()
                .filter(|it| it.params[0] == 2. && it.color[3] != 0.)
                .count();
            input.edges.reserve(4 * quads);
        }
        for batch in &self.batches {
            let [l, t, r, b] = batch.bounds.map(f64::from);
            input.clip = [
                l.max(0.),
                t.max(0.),
                r.min(extent[0] as f64),
                b.min(extent[1] as f64),
            ];
            if input.clip[0] >= input.clip[2] || input.clip[1] >= input.clip[3] {
                continue;
            }
            for i in batch.range.clone() {
                if selected.as_ref().is_some_and(|mask| !mask[i as usize]) {
                    continue;
                }
                let it = self.instances[i as usize];
                if it.params[0] == 6. {
                    if it.color[3] == 0. {
                        continue;
                    }
                    let (_, range, style) = &self.paths[it.params[1].to_bits() as usize];
                    if *style == render2d::PathStyle::Fill(render2d::FillRule::EvenOdd) {
                        input.parity.resize(input.colors.len(), false);
                        input.parity.push(true);
                    }
                    input.colors.push(it.color);
                    for &seg in &list.segments()[range.clone()] {
                        self.pieces.clear();
                        Piece::new(seg).monotone(&mut self.pieces);
                        for mut p in self.pieces.drain(..) {
                            for q in &mut p.points[..=p.degree] {
                                *q = q.map(|x| x * scale as f64);
                            }
                            input.piece(p);
                        }
                    }
                } else if pending && it.params[..3] == [0.; 3] && it.color[3] != 0. {
                    let layer = input.colors.len();
                    input.colors.push(it.color);
                    let [x, y, w, h] = it.rect.map(|u| f64::from(u) * f64::from(scale));
                    let [l, t, r, b] = input.clip;
                    let lo = tick(y.max(t));
                    let hi = tick((y + h).min(b));
                    if w > 0. && lo < hi {
                        let q = crate::jump_curve::SCALE;
                        fills.push(crate::jump_rect::Fill {
                            layer,
                            bounds: [
                                x.clamp(l, r),
                                lo as f64 / q,
                                (x + w).clamp(l, r),
                                hi as f64 / q,
                            ],
                        });
                    }
                } else {
                    input.item(it, &self.words, scale as f64);
                }
            }
        }
        if let Some(p) = &mut self.profile {
            p.input = crate::elapsed(timer);
        }
        if selected.is_some() {
            let mut spans = sweep(
                &input.edges,
                &input.colors,
                &input.parity,
                &mut self.jump_stats,
            )?;
            crate::jump_bins::build(self, extent, &mut spans, true, &Default::default())?;
            if self.runs.paths {
                self.schedule_geometry(extent, scale)?;
            }
            return Ok(());
        }
        self.words.truncate(self.transient.unwrap());
        self.instances.clear();
        self.batches.clear();
        self.tiles.data.clear();
        self.tiles.count = 0;
        self.tiles.stride = 1;
        let rects = if !fills.is_empty() {
            crate::jump_rect::Rectangles::extract(
                self,
                &mut input.edges,
                &input.colors,
                extent,
                &fills,
            )?
        } else {
            Default::default()
        };

        if let Some(p) = &mut self.profile {
            p.rects = crate::elapsed(timer) - p.input;
        }
        if crate::jump_bins::bands(
            self,
            extent,
            &input.edges,
            &input.colors,
            &input.parity,
            &rects,
        )? {
            return Ok(());
        }
        let scan_start = self.profile.as_ref().map(|_| std::time::Instant::now());
        let mut spans = sweep(
            &input.edges,
            &input.colors,
            &input.parity,
            &mut self.jump_stats,
        )?;
        if let Some(p) = &mut self.profile {
            p.serial_scan = crate::elapsed(scan_start);
        }
        crate::jump_bins::build(self, extent, &mut spans, false, &rects)?;
        if let Some(p) = &mut self.profile {
            p.serial_pack = crate::elapsed(scan_start) - p.serial_scan;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn direct_rejects_unbounded_footprints_and_non_nested_pairs() {
        let mut frame = Frame2d::default();
        frame.batches.push(crate::Batch {
            clip: [0, 0, 3840, 2160],
            bounds: [0., 0., 3840., 2160.],
            range: 0..128,
        });
        let item = Instance {
            rect: [0., 0., 3840., 2160.],
            color: [1.; 4],
            params: [0.; 4],
        };
        frame.instances = vec![item; 128];
        assert!(!frame.direct_jumps_eligible([3840, 2160], 1.));
        frame.instances.truncate(2);
        frame.batches[0].range = 0..2;
        frame.instances[0].rect = [0., 0., 12., 12.];
        frame.instances[1].rect = [4., 4., 12., 12.];
        assert!(!frame.direct_jumps([16, 16], 1.).unwrap());
        frame.instances[1].rect = [5., 5., 4., 4.];
        assert!(frame.direct_jumps([16, 16], 1.).unwrap());
    }
    #[test]
    fn direct_path_checks_candidate_clip_before_publication() {
        use render2d::{Color, DrawList, OutlineSegment::Line, Rect};
        let mut list = DrawList::new();
        list.canvas(Rect::new(0., 0., 8., 16.)).fill_path(
            &[
                Line([[1., 1.], [11., 1.]]),
                Line([[11., 1.], [11., 11.]]),
                Line([[11., 11.], [1., 1.]]),
            ],
            Color::WHITE,
        );
        let mut frame = Frame2d::default();
        frame
            .prepare(&list, &mut crate::tests::fonts(), [16; 2], 1.)
            .unwrap();
        assert!(!frame.jump_stats().unwrap().paths);
        assert!(frame.jump_stats().unwrap().edges > 0);
    }
    #[test]
    fn collinear_pieces_share_one_order_even_at_different_speeds() {
        let mut input = Input {
            clip: [0., 0., 8., 8.],
            colors: vec![[1.; 4]],
            ..Default::default()
        };
        for (degree, points) in [
            (1, [[0., 0.], [6., 6.], [0.; 2], [0.; 2]]),
            (3, [[0., 0.], [0., 0.], [1., 1.], [6., 6.]]),
            (2, [[0., 0.], [3., 3.], [6., 6.], [0.; 2]]),
            (3, [[0., 0.], [2., 2.], [4., 4.], [6., 6.]]),
        ] {
            input.piece(Piece { degree, points });
        }
        assert!(!collinear([0., 0.], [6., 6.], [1., 1. + f64::EPSILON]));
        for pair in input.edges.windows(2) {
            assert_eq!(pair[0].next(pair[1], 0, true).unwrap(), None);
        }
    }
}
