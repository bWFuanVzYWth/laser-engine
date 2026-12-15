//! 像素只属于一个块。先计数再顺序填表，保持跨裁剪的透明顺序。
use super::{Batch, Error, Instance, ReconstructionFilter};

pub(super) const SIDE: u32 = 16;

#[derive(Default)]
pub(super) struct Tiles {
    pub(super) data: Vec<u32>,
    pub(super) count: u32,
    offsets: Vec<u32>,
}

fn visit(
    instances: &[Instance],
    batches: &[Batch],
    scale: f32,
    extent: [u32; 2],
    halo: f32,
    mut add: impl FnMut(usize, u32, u32),
) {
    let columns = extent[0].div_ceil(SIDE);
    for (clip, batch) in batches.iter().enumerate() {
        let [l, t, r, b] = batch.bounds;
        for index in batch.range.clone() {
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
            for row in top..bottom {
                for col in left..right {
                    add((row * columns + col) as usize, index, clip as u32);
                }
            }
        }
    }
}

impl Tiles {
    pub(super) fn build(
        &mut self,
        instances: &[Instance],
        batches: &[Batch],
        scale: f32,
        extent: [u32; 2],
        filter: ReconstructionFilter,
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
        visit(instances, batches, scale, extent, halo, |tile, _, _| {
            offsets[tile] += 1;
            references += 1;
        });
        self.count = offsets.iter().filter(|&&n| n != 0).count() as u32;
        // 紧凑块头 [左, 上, 开始, 结束]，其后为裁剪框和 [实例, 裁剪地址]。
        let clips = self.count as usize * 4;
        let mut cursor = clips + 4 * batches.len();
        let size = cursor + 2 * references;
        if size > u32::MAX as usize {
            return Err(Error::Capacity);
        }
        self.data.try_reserve(size).map_err(|_| Error::Capacity)?;
        for (id, offset) in offsets.iter_mut().enumerate() {
            if *offset == 0 {
                continue;
            }
            let start = cursor;
            cursor += 2 * (*offset as usize);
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
        visit(
            instances,
            batches,
            scale,
            extent,
            halo,
            |tile, index, clip| {
                let dst = offsets[tile] as usize;
                self.data[dst] = index;
                self.data[dst + 1] = clips as u32 + 4 * clip;
                offsets[tile] += 2;
            },
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
        assert_eq!(&t.data[..12], &[0, 0, 20, 22, 16, 0, 22, 24, 32, 0, 24, 28]);
        assert_eq!(&t.data[20..], &[0, 12, 0, 12, 0, 12, 2, 16]);
        t.build(&[], &[], 1., [1, 1], ReconstructionFilter::Box)
            .unwrap();
        assert!(t.data.is_empty() && t.count == 0);
    }
}
