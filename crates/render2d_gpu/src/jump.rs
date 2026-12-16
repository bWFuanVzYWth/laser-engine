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
    colors: Vec<Rgba>,
    clip: [f64; 4],
}
impl Input {
    fn add(&mut self, c: Curve, a: f64, b: f64, winding: i32) {
        let [l, t, r, d] = self.clip;
        let a = a.max(t);
        let b = b.min(d);
        if a >= b {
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
        // 只折叠能由控制点直接确认的仿射直线。一般近似共线曲线保持原阶数。
        let first = p.points[0];
        let last = p.points[p.degree];
        let affine = p.points[1..p.degree].iter().enumerate().all(|(j, point)| {
            (0..2).all(|axis| {
                let u = point[axis] - first[axis];
                let v = last[axis] - first[axis];
                u * p.degree as f64 == v * (j + 1) as f64
            })
        });
        if affine {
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
                if (tag >> 24) & 63 != band as u32 {
                    continue;
                }
                let addr = (tag & 0xffffff) as usize;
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
            for i in (a as usize..b as usize).step_by(10) {
                let read = |j: usize| f32::from_bits(words[i + j]) as f64;
                self.colors.push(std::array::from_fn(|j| read(6 + j)));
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
        self.colors.push(item.color.map(f64::from));
        let rect = item.rect.map(|v| v as f64 * scale);
        let [x, y, w, h] = rect;
        if kind == 1. {
            self.path(words, a as usize, b as usize, rect)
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
    /// 下次准备改用有界事件扫描。失败返回错误，不回退到逐格递归。只复用完全相同的主机快照，不使用局部更新。已证明分离的小路径可复用轴。
    pub fn set_jump_enabled(&mut self, on: bool) {
        if on != self.jump_enabled {
            self.extent = [0; 2];
            self.compiled = None;
            self.jump_enabled = on;
        }
    }
    /// 最近成功准备的事件统计，普通路径返回空。
    pub fn jump_stats(&self) -> Option<crate::JumpStats> {
        (self.jump_enabled && !self.extent.contains(&0)).then_some(self.jump_stats)
    }
    // 单一公共裁剪下，所有相交图元都必须是先画的填充包含后画的图元。
    // 先限制总引用再分块，防止仅为验证就展开 N 张全屏覆盖表。
    fn direct_jumps_eligible(&self, extent: [u32; 2], scale: f32) -> bool {
        let blocks = u64::from(extent[0].div_ceil(16)) * u64::from(extent[1].div_ceil(16));
        if blocks > 1 << 20
            || self.batches.len() != 1
            || scale != 1.
            || self.instances.len() > 1 << 20
        {
            return false;
        }
        let mut budget = 32 * (blocks + self.instances.len() as u64);
        for a in &self.instances {
            let [x, y, w, h] = a.rect;
            if !matches!(a.params[0], 0. | 1.)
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
        true
    }

    pub(super) fn direct_jumps(&mut self, extent: [u32; 2], scale: f32) -> Result<bool, Error> {
        if !self.direct_jumps_eligible(extent, scale) {
            return Ok(false);
        }
        self.tiles
            .build(&self.instances, &self.batches, scale, extent, self.filter)?;
        let count = self.tiles.count as usize;
        let data = &self.tiles.data;
        let paths = self.instances.iter().all(|a| a.params[0] == 1.);
        let reuse = paths && self.filter == crate::ReconstructionFilter::Mitchell;
        let unclipped = self.batches[0].bounds == [0., 0., extent[0] as f32, extent[1] as f32];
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
        let mut refs = 0;
        for (slot, h) in data[..4 * count].as_chunks::<4>().0.iter().enumerate() {
            let ids = &data[h[2] as usize..h[3] as usize];
            if ids.len() > 16 {
                return Ok(false);
            }
            refs += ids.len();
            if reuse {
                if !self.isolated_tile(data, slot as u32, unclipped) {
                    return Ok(false);
                }
                continue;
            }
            if ordered || (global && slot != 0) {
                continue;
            }
            let ids = if global {
                &all[..self.instances.len()]
            } else {
                ids
            };
            for (j, &id) in ids.iter().enumerate() {
                let a = self.instances[id as usize];
                let [x, y, w, h] = a.rect.map(f64::from);
                for &prev in &ids[..j] {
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
        self.jump_stats.paths = reuse;
        if reuse {
            self.schedule_geometry(extent, scale)?;
        }
        Ok(true)
    }
    pub(super) fn jumps(&mut self, extent: [u32; 2], scale: f32) -> Result<(), Error> {
        let mut input = Input::default();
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
                input.item(self.instances[i as usize], &self.words, scale as f64);
                if input.edges.len() > 1 << 20 || input.colors.len() > 1 << 20 {
                    return Err(Error::Capacity);
                }
            }
        }
        self.jump_stats = Default::default();
        let mut spans = sweep(&input.edges, &input.colors, &mut self.jump_stats)?;
        self.words.truncate(self.transient.unwrap());
        self.instances.clear();
        self.batches.clear();
        self.tiles.data.clear();
        self.tiles.count = 0;
        self.tiles.stride = 1;
        crate::jump_bins::build(self, extent, &mut spans)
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
    fn same_affine_line_stays_one_order() {
        let mut input = Input {
            clip: [0., 0., 8., 8.],
            colors: vec![[1.; 4]],
            ..Default::default()
        };
        for (degree, points) in [
            (1, [[0., 0.], [6., 6.], [0.; 2], [0.; 2]]),
            (2, [[0., 0.], [3., 3.], [6., 6.], [0.; 2]]),
            (3, [[0., 0.], [2., 2.], [4., 4.], [6., 6.]]),
        ] {
            input.piece(Piece { degree, points });
        }
        for pair in input.edges.windows(2) {
            assert_eq!(pair[0].next(pair[1], 0, true).unwrap(), None);
        }
    }
}
