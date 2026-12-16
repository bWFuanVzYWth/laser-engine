//! 像素只属于一个块。先计数再顺序填表，保持跨裁剪的透明顺序。
use super::{Batch, Error, Instance, ReconstructionFilter};

pub(super) const SIDE: u32 = 16;

#[derive(Default)]
pub(super) struct Tiles {
    pub(super) data: Vec<u32>,
    pub(super) count: u32,
    offsets: Vec<u32>,
    pub(super) stride: u32,
}

// 平行四边形上 x - slope*y 沿一条基向量保持常数，另一条基向量给出区间。
// 取纵向跨度较大的基向量，按块行与滤波支撑的并集保守收紧列范围。
struct Slab {
    slope: f64,
    lo: f64,
    hi: f64,
}

impl Slab {
    fn new(item: Instance, scale: f32, halo: f32) -> Option<Self> {
        let [x, y, mut dx, mut dy] = item.rect.map(|v| f64::from(v * scale));
        let [mut ux, mut uy] = [item.params[1], item.params[2]].map(|v| f64::from(v * scale));
        if dy.abs() < uy.abs() {
            std::mem::swap(&mut dx, &mut ux);
            std::mem::swap(&mut dy, &mut uy);
        }
        if dy.abs() < 1. {
            return None;
        }
        let slope = dx / dy;
        let a = x - slope * y;
        let b = a + ux - slope * uy;
        // 覆盖 FP32 实例缩放、平移及格壁的舍入，无法表示时保留原包围盒。
        let magnitude = x.abs() + y.abs() + dx.abs() + dy.abs() + ux.abs() + uy.abs() + 1.;
        let pad =
            (f64::from(halo) + 16. * f64::from(f32::EPSILON) * magnitude) * (1. + slope.abs());
        if !pad.is_finite() {
            return None;
        }
        Some(Self {
            slope,
            lo: a.min(b) - pad,
            hi: a.max(b) + pad,
        })
    }
    fn columns(&self, row: u32) -> std::ops::Range<u32> {
        let y = f64::from(row) * f64::from(SIDE);
        let a = self.slope * y;
        let b = self.slope * (y + f64::from(SIDE));
        let left = ((self.lo + a.min(b)) as u32) / SIDE;
        let right = ((self.hi + a.max(b)).ceil() as u32).div_ceil(SIDE);
        left..right
    }
}

fn visit(
    instances: &[Instance],
    batches: &[Batch],
    scale: f32,
    extent: [u32; 2],
    halo: f32,
    skip: u32,
    mut add: impl FnMut(usize, u32, u32),
) {
    let columns = extent[0].div_ceil(SIDE);
    for (clip, batch) in batches.iter().enumerate() {
        let [l, t, r, b] = batch.bounds;
        for index in batch.range.start.max(skip)..batch.range.end {
            let item = instances[index as usize];
            let [mut x, mut y, mut w, mut h] = item.rect.map(|c| c * scale);
            if item.params[0] == 2. {
                let u = item.params[1] * scale;
                let v = item.params[2] * scale;
                x += w.min(0.) + u.min(0.);
                y += h.min(0.) + v.min(0.);
                w = w.abs() + u.abs();
                h = h.abs() + v.abs();
            }
            if w <= 0.
                || h <= 0.
                || item.color[3] == 0.
                || x.max(l) >= (x + w).min(r)
                || y.max(t) >= (y + h).min(b)
            {
                continue;
            }
            let left = ((x.max(l) - halo) as u32) / SIDE;
            let top = ((y.max(t) - halo) as u32) / SIDE;
            let right = ((((x + w).min(r) + halo).ceil() as u32).min(extent[0])).div_ceil(SIDE);
            let bottom = ((((y + h).min(b) + halo).ceil() as u32).min(extent[1])).div_ceil(SIDE);
            if item.params[0] == 2.
                && right > left + 2
                && bottom > top + 2
                && let Some(slab) = Slab::new(item, scale, halo)
            {
                for row in top..bottom {
                    let span = slab.columns(row);
                    for col in left.max(span.start)..right.min(span.end) {
                        add((row * columns + col) as usize, index, clip as u32);
                    }
                }
                continue;
            }
            for row in top..bottom {
                for col in left..right {
                    add((row * columns + col) as usize, index, clip as u32);
                }
            }
        }
    }
}

impl Tiles {
    // 两份块表交替写入，屏幕计数临时区始终只有一份。
    pub(super) fn exchange(&mut self, other: &mut Tiles) {
        std::mem::swap(&mut self.data, &mut other.data);
        std::mem::swap(&mut self.count, &mut other.count);
        std::mem::swap(&mut self.stride, &mut other.stride);
    }

    pub(super) fn build(
        &mut self,
        instances: &[Instance],
        batches: &[Batch],
        scale: f32,
        extent: [u32; 2],
        filter: ReconstructionFilter,
    ) -> Result<(), Error> {
        self.rebuild(instances, batches, scale, extent, filter, None)
    }

    // 仅单字引用含相对批次号。双字中的裁剪地址随块数变化，直接重新分块。
    pub(super) fn rebuild(
        &mut self,
        instances: &[Instance],
        batches: &[Batch],
        scale: f32,
        extent: [u32; 2],
        filter: ReconstructionFilter,
        previous: Option<(&mut Tiles, u32)>,
    ) -> Result<(), Error> {
        // 块端的像素中心距块边缘半个像素。
        let halo = match filter {
            ReconstructionFilter::Box => 0.,
            ReconstructionFilter::Mitchell => 1.5,
        };
        self.count = 0;
        self.data.clear();
        if batches.is_empty() {
            return Ok(());
        }
        let columns = extent[0].div_ceil(SIDE);
        let n = columns
            .checked_mul(extent[1].div_ceil(SIDE))
            .ok_or(Error::Capacity)? as usize;
        let offsets = &mut self.offsets;
        offsets.clear();
        offsets.try_reserve(n).map_err(|_| Error::Capacity)?;
        offsets.resize(n, 0);
        let mut references = 0usize;
        let mut skip = 0;
        let mut headers = &mut [][..];
        let mut old_refs = &[][..];
        if let Some((old, keep)) = previous
            && keep > 0
            && old.stride == 1
            && instances.len() <= 1 << 20
            && batches.len() <= 1 << 12
        {
            skip = keep;
            let base = 4 * old.count as usize;
            let (head, body) = old.data.split_at_mut(base);
            // 旧块头临时改存相对引用起点及保留条数。尾部变化不会打乱前缀顺序。
            for h in head.chunks_exact_mut(4) {
                let start = h[2] as usize - base;
                let src = &body[start..h[3] as usize - base];
                let len = if src[src.len() - 1] & 0xfffff < keep {
                    src.len()
                } else {
                    src.partition_point(|word| word & 0xfffff < keep)
                };
                offsets[((h[1] / SIDE) * columns + h[0] / SIDE) as usize] = len as u32;
                references += len;
                h[2] = start as u32;
                h[3] = len as u32;
            }
            headers = head;
            old_refs = body;
        }
        visit(
            instances,
            batches,
            scale,
            extent,
            halo,
            skip,
            |tile, _, _| {
                offsets[tile] += 1;
                references += 1;
            },
        );
        self.count = offsets.iter().filter(|&&n| n != 0).count() as u32;
        // 紧凑块头 [左, 上, 开始, 结束] 后为裁剪框。引用低 20 位实例、高 12 位批次。
        // 超出任一范围则整帧切换为 [实例, 裁剪地址]，着色器分支在帧内一致。
        let stride = if instances.len() <= 1 << 20 && batches.len() <= 1 << 12 {
            1usize
        } else {
            2
        };
        self.stride = stride as u32;
        let clips = self.count as usize * 4;
        let mut cursor = clips + 4 * batches.len();
        let size = cursor + stride * references;
        if size > u32::MAX as usize {
            return Err(Error::Capacity);
        }
        self.data.try_reserve(size).map_err(|_| Error::Capacity)?;
        for (id, offset) in offsets.iter_mut().enumerate() {
            if *offset == 0 {
                continue;
            }
            let start = cursor;
            cursor += stride * (*offset as usize);
            *offset = start as u32;
            self.data.extend([
                id as u32 % columns * SIDE,
                id as u32 / columns * SIDE,
                start as u32,
                cursor as u32,
            ]);
        }
        for batch in batches {
            self.data.extend(batch.bounds.map(f32::to_bits));
        }
        self.data.resize(size, 0);
        for h in headers.chunks_exact(4) {
            let offset = &mut offsets[((h[1] / SIDE) * columns + h[0] / SIDE) as usize];
            let src = h[2] as usize;
            let dst = *offset as usize;
            let len = h[3] as usize;
            self.data[dst..dst + len].copy_from_slice(&old_refs[src..src + len]);
            *offset += h[3];
        }
        visit(
            instances,
            batches,
            scale,
            extent,
            halo,
            skip,
            |tile, index, clip| {
                let dst = offsets[tile] as usize;
                if stride == 1 {
                    self.data[dst] = index | (clip << 20);
                } else {
                    self.data[dst] = index;
                    self.data[dst + 1] = clips as u32 + 4 * clip;
                }
                offsets[tile] += stride as u32;
            },
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn diagonal_slab_keeps_all_support_and_both_orientations() {
        let extent = [1024, 1024];
        let batch = Batch {
            clip: [0, 0, 1024, 1024],
            bounds: [0., 0., 1024., 1024.],
            range: 0..1,
        };
        for (x, y, dx, dy, ux, uy) in [
            (8., 3., 1000., 990., -6., 4.),
            (1008., 993., -1000., -990., -6., 4.),
            (1010., 8., 3., 5., -1000., 980.),
        ] {
            let item = Instance {
                rect: [x, y, dx, dy],
                params: [2., ux, uy, 0.],
                color: [1.; 4],
            };
            for halo in [0., 1.5] {
                let mut hit = [false; 4096];
                visit(
                    &[item],
                    std::slice::from_ref(&batch),
                    1.,
                    extent,
                    halo,
                    0,
                    |i, _, _| hit[i] = true,
                );
                assert!(hit.iter().filter(|&&v| v).count() < 256);
                for k in 0..=2048 {
                    let t = k as f32 / 2048.;
                    // 只检查有正面积的交集，外接框右、下边界是半开的。
                    for a in [0.001, 0.5, 0.999] {
                        for i in [-halo, halo] {
                            for j in [-halo, halo] {
                                let px = x + dx * t + ux * a + i;
                                let py = y + dy * t + uy * a + j;
                                assert!(
                                    hit[(py as usize / 16) * 64 + px as usize / 16],
                                    "{px} {py} {halo} {t} {a}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn sparse_tiles_keep_order_and_clip_addresses() {
        let item = |rect| Instance {
            rect,
            color: [1.; 4],
            params: [0.; 4],
        };
        let instances = [
            item([0., 0., 33., 1.]),
            item([0., 0., 3., 1.]),
            item([31., 0., 3., 1.]),
        ];
        let batches = [
            Batch {
                clip: [0, 0, 33, 4],
                bounds: [0., 0., 33., 4.],
                range: 0..1,
            },
            Batch {
                clip: [32, 0, 1, 1],
                bounds: [32.25, 0., 33., 1.],
                range: 1..3,
            },
        ];
        let mut t = Tiles::default();
        t.build(&instances, &batches, 1., [33, 4], ReconstructionFilter::Box)
            .unwrap();
        assert_eq!(t.count, 3);
        assert_eq!(&t.data[..12], &[0, 0, 20, 21, 16, 0, 21, 22, 32, 0, 22, 24]);
        assert_eq!(&t.data[20..], &[0, 0, 0, 2 | (1 << 20)]);
        let mut wide = batches.to_vec();
        wide.resize(
            4097,
            Batch {
                range: 0..0,
                ..batches[0].clone()
            },
        );
        t.build(&instances, &wide, 1., [33, 4], ReconstructionFilter::Box)
            .unwrap();
        assert_eq!(t.stride, 2);
        assert_eq!(&t.data[12 + 4097 * 4..], &[0, 12, 0, 12, 0, 12, 2, 16]);
        t.build(&[], &[], 1., [1, 1], ReconstructionFilter::Box)
            .unwrap();
        assert!(t.data.is_empty() && t.count == 0);
    }
}
