//! 分层地形的采样模板。内部为等距格，边圈与外侧遮挡列保持单位步长。
//! 每列只取样一次。边长 N 时常驻列数至多 64² + 8N，逐层复用，
//! 与最高、最低编辑间的距离无关。矩形更新直接裁剪各格网，不扫描未采样体素。
use super::{Chunk, Column, Kind, Quad};
use std::ops::Range;

#[derive(Clone, Copy)]
struct Patch {
    x: i32,
    z: i32,
    width: i32,
    height: i32,
    step: i32,
    offset: usize,
}

impl Patch {
    fn index(self, i: i32, j: i32) -> usize {
        self.offset + (i + self.width * j) as usize
    }
    fn clip(self, min: i32, max: i32, start: i32, count: i32) -> Range<i32> {
        let bound = |v: i32| {
            (v.saturating_sub(start).max(0) as u32)
                .div_ceil(self.step as u32)
                .min(count as u32) as i32
        };
        bound(min)..bound(max)
    }
}

/// 一块地形的 XZ 采样列及相邻遮挡列。可在多层切片和 DAG 覆盖间复用。
pub struct TerrainGrid<T> {
    scale: i32,
    patches: Vec<Patch>,
    data: Vec<T>,
}

impl<T> TerrainGrid<T> {
    /// 采样相对坐标，边长 N = 64 << lod，坐标范围 -1..=N，不取外部四角。
    /// lod 不得超过 14。粗层保留单位边圈，中心恰落在边圈时只存一份。
    pub fn new(lod: u8, mut sample: impl FnMut(i32, i32) -> T) -> Self {
        assert!(lod <= 14);
        let scale = 1 << lod;
        let n = 64 * scale;
        let mut patches = Vec::with_capacity(9);
        let mut count = 0;
        let mut add = |x, z, width, height, step| {
            patches.push(Patch {
                x,
                z,
                width,
                height,
                step,
                offset: count,
            });
            count += (width * height) as usize;
        };
        let m = if scale == 2 { 63 } else { 64 };
        add(scale / 2, scale / 2, m, m, scale);
        for d in [1, 0] {
            if d == 0 && scale == 1 {
                break;
            }
            let trim = 1 - d;
            add(-d, 0, 1, n, 1);
            add(n - 1 + d, 0, 1, n, 1);
            add(trim, -d, n - 2 * trim, 1, 1);
            add(trim, n - 1 + d, n - 2 * trim, 1, 1);
        }
        let mut data = Vec::with_capacity(count);
        for p in &patches {
            for j in 0..p.height {
                for i in 0..p.width {
                    data.push(sample(p.x + i * p.step, p.z + j * p.step));
                }
            }
        }
        Self {
            scale,
            patches,
            data,
        }
    }

    /// 以相同位置生成另一组列，保留本组以供下一层使用。
    pub fn map<U>(&self, f: impl FnMut(&T) -> U) -> TerrainGrid<U> {
        TerrainGrid {
            scale: self.scale,
            patches: self.patches.clone(),
            data: self.data.iter().map(f).collect(),
        }
    }

    /// 批量覆盖半开矩形内的采样列。至多裁剪九段，额外工作量正比于命中列数。
    pub fn edit_rect(
        &mut self,
        [x, z]: [i32; 2],
        [end_x, end_z]: [i32; 2],
        mut edit: impl FnMut(&mut T),
    ) {
        for &p in &self.patches {
            let xs = p.clip(x, end_x, p.x, p.width);
            if xs.is_empty() {
                continue;
            }
            for j in p.clip(z, end_z, p.z, p.height) {
                let range = p.index(xs.start, j)..p.index(xs.end, j);
                for v in &mut self.data[range] {
                    edit(v);
                }
            }
        }
    }

    fn index(&self, x: i32, z: i32) -> usize {
        let n = 64 * self.scale;
        let edge = |a, b| {
            if a < 0 {
                Some((1, b))
            } else if a >= n {
                Some((2, b))
            } else {
                None
            }
        };
        let (p, t) = if let Some(pair) = edge(x, z) {
            pair
        } else if let Some((p, t)) = edge(z, x) {
            (p + 2, t)
        } else if self.scale > 1 && x == 0 {
            (5, z)
        } else if self.scale > 1 && x == n - 1 {
            (6, z)
        } else if self.scale > 1 && z == 0 {
            (7, x - 1)
        } else if self.scale > 1 && z == n - 1 {
            (8, x - 1)
        } else {
            return self.patches[0].index(x / self.scale, z / self.scale);
        };
        self.patches[p].offset + t as usize
    }
}

impl TerrainGrid<[u8; 66]> {
    /// 对相同高度的 64 格切片建网。每列首尾各一格仅用于邻层遮挡。
    /// 输出为切片局部坐标，调用方负责加回 Y 原点。各层需使用相同的 XZ 采样模板。
    pub fn mesh(&self, kinds: &[Kind; 256], emit: impl FnMut(Quad)) {
        let column = |k, idx: usize| {
            let a = &self.data[idx];
            let mut col = Column::new(k, a[1..65].try_into().unwrap(), kinds);
            col.below = a[0];
            col.above = a[65];
            col
        };
        let mut chunk = Chunk::empty(kinds);
        let s = self.scale;
        let pad = i32::from(s == 1);
        chunk.cols.reserve_exact(66 * 66);
        for z in -pad..64 + pad {
            for x in -pad..64 + pad {
                if !(0..64).contains(&x) && !(0..64).contains(&z) {
                    continue;
                }
                let k = ((z + 1) * 66 + x + 1) as usize;
                let idx = self.index(x * s + s / 2, z * s + s / 2);
                chunk.index[k] = chunk.cols.len() as u16;
                chunk.cols.push(column(k, idx));
            }
        }
        if s == 1 {
            chunk.mesh(emit);
        } else {
            let base = self.patches[1].offset;
            let rim: Vec<_> = (base..self.data.len()).map(|i| column(0, i)).collect();
            chunk.build(s as usize, |x, z| &rim[self.index(x, z) - base], emit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_layer_matches_closed_floor_reference() {
        let mut kinds = [Kind::Solid; 256];
        kinds[0] = Kind::Empty;
        kinds[2] = Kind::Medium;
        kinds[3] = Kind::Cross;
        kinds[4] = Kind::Cutout;
        let source = |x: i32, z: i32| {
            let mut a = [0; 64];
            let h = (x + 3 * z).rem_euclid(6) as usize + 1;
            a[..h].fill(1);
            a[h] = (x + z).rem_euclid(5) as u8;
            a
        };
        for lod in 0..=3 {
            let mut reference = Vec::new();
            crate::mesh_terrain(&kinds, lod, source, |q| reference.push(q));
            let mut actual = Vec::new();
            TerrainGrid::new(lod, |x, z| {
                let mut col = [0; 66];
                col[0] = 1;
                col[1..65].copy_from_slice(&source(x, z));
                col
            })
            .mesh(&kinds, |q| actual.push(q));
            assert!(actual == reference, "lod {lod}");
        }
    }

    #[test]
    fn unique_samples_and_clipped_writes() {
        for lod in 0..=4 {
            let n = 64 << lod;
            let mut grid = TerrainGrid::new(lod, |x, z| (x, z, false));
            grid.edit_rect([-2, 17], [n - 1, n + 2], |p| {
                assert!(!p.2);
                p.2 = true;
            });
            for (i, &(x, z, marked)) in grid.data.iter().enumerate() {
                assert_eq!(grid.index(x, z), i);
                assert_eq!(marked, x < n - 1 && z >= 17);
            }
            let mut kinds = [Kind::Solid; 256];
            kinds[0] = Kind::Empty;
            kinds[2] = Kind::Medium;
            let mut count = 0;
            grid.map(|_| [2; 66]).mesh(&kinds, |_| count += 1);
            assert_eq!(count, 0);
            let mut layer = grid.map(|_| [1; 66]);
            layer.edit_rect([0, 0], [1, 1], |a| a[65] = 0);
            layer.mesh(&kinds, |q| {
                assert_eq!(q.face, Some(3));
                assert_eq!(q.tiles, [1, 1]);
                count += 1;
            });
            assert_eq!(count, 1);
        }
    }
}
