//! 按块行限制单调边。自右向左累加完全饱和的 ∫w dy，避免长边向左复制整行。
use crate::{
    Batch, Error, Frame2d, Instance, ReconstructionFilter,
    jump_curve::{Curve, SCALE},
    jump_sweep::{Rgba, Span},
};
struct Row {
    curve: Curve,
    lo: f64,
    hi: f64,
    left: f64,
    jump: Rgba,
}
fn pack(words: &mut Vec<u32>, e: &Row, x: f64, y: f64) {
    let mut data = [0f32; 8];
    let kind = match e.curve {
        Curve::Bezier(p) => {
            for j in 0..=p.degree {
                data[j * 2] = (p.points[j][0] - x) as f32;
                data[j * 2 + 1] = (p.points[j][1] - y) as f32;
            }
            p.degree as u32
        }
        Curve::Arc([cx, cy], radius, sign) => {
            data = [
                (cx - x) as f32,
                (cy - y) as f32,
                radius as f32,
                sign as f32,
                (e.lo - y) as f32,
                (e.hi - y) as f32,
                0.,
                0.,
            ];
            0
        }
    };
    words.push(kind);
    words.extend(data.map(f32::to_bits));
    words.extend(e.jump.map(|v| (v as f32).to_bits()));
}
pub(super) fn build(f: &mut Frame2d, extent: [u32; 2], spans: &[Span]) -> Result<(), Error> {
    let [cols, rows] = extent.map(|d| d.div_ceil(16) as usize);
    if cols.saturating_mul(rows) > 1 << 20 {
        return Err(Error::Capacity);
    }
    let (halo, q) = if f.filter == ReconstructionFilter::Box {
        (0., 1)
    } else {
        (1.5, 4)
    };
    let height = if q == 1 { 16 } else { 76 };
    let mut by_row: Vec<Vec<_>> = (0..rows).map(|_| Vec::new()).collect();
    let mut count = 0;
    for s in spans {
        let a = s.lo as f64 / SCALE;
        let b = s.hi as f64 / SCALE;
        let first = ((a - halo) / 16.) as usize;
        let end = (((b + halo) / 16.).ceil() as usize).min(rows);
        for (j, row) in by_row.iter_mut().enumerate().take(end).skip(first) {
            count += 1;
            if count > 1 << 20 {
                return Err(Error::Capacity);
            }
            let y = (j * 16) as f64;
            let lo = a.max(y - halo);
            let hi = b.min(y + 16. + halo);
            let x = s.curve.x(lo);
            let z = s.curve.x(hi);
            if lo >= hi || x.max(z) <= 0. {
                continue;
            }
            let col = (((x.max(z) + halo) / 16.) as usize).min(cols - 1);
            row.push((
                col,
                Row {
                    curve: s.curve.section(lo, hi),
                    lo,
                    hi,
                    left: x.min(z),
                    jump: s.jump,
                },
            ));
        }
    }
    let mut columns: Vec<Vec<Row>> = (0..cols).map(|_| Vec::new()).collect();
    let mut active = Vec::new();
    let mut lists: [Vec<u32>; 76] = std::array::from_fn(|_| Vec::new());
    for (j, row) in by_row.into_iter().enumerate() {
        if row.is_empty() {
            continue;
        }
        for (i, r) in row {
            columns[i].push(r)
        }
        let y = (j * 16) as f64;
        let mut bg = [[0.; 4]; 76];
        active.clear();
        for i in (0..cols).rev() {
            let x = (i * 16) as f64;
            active.append(&mut columns[i]);
            active.retain(|e| {
                if e.left < x + 16. + halo {
                    return true;
                }
                for (k, c) in bg.iter_mut().take(height).enumerate() {
                    let a = y - halo + k as f64 / q as f64;
                    let dy = (e.hi.min(a + 1. / q as f64) - e.lo.max(a)).max(0.) * q as f64;
                    for (v, d) in c.iter_mut().zip(e.jump) {
                        *v += d * dy;
                    }
                }
                false
            });
            if active.is_empty()
                && bg[..height]
                    .iter()
                    .all(|p| p.iter().all(|v: &f64| *v == 0.))
            {
                continue;
            }
            let words = &mut f.words;
            if words.len() + height * 4 + 13 * active.len() + 2 > 1 << 24 {
                return Err(Error::Capacity);
            }
            let table = words.len();
            // 常量背景最常见，整块共享一个值。
            let constant = bg[..height].iter().all(|v| *v == bg[0]);
            let n = if constant { 1 } else { height };
            words.extend([active.len() as u32, n as u32]);
            for rgba in &bg[..n] {
                words.extend(rgba.map(|v| (v as f32).to_bits()));
            }
            let base = words.len();
            for e in &active {
                pack(words, e, x, y)
            }
            // 高密度短片段只发给相交子行。限制额外表长，整高长边仍用连续布局。
            if active.len() >= 16 {
                let mut extra = height + 1;
                for list in &mut lists[..height] {
                    list.clear()
                }
                for (id, e) in active.iter().enumerate() {
                    let a = ((e.lo - y + halo) * q as f64) as usize;
                    let b = (((e.hi - y + halo) * q as f64).ceil() as usize).min(height);
                    extra += b - a;
                    if extra > active.len() * 6 {
                        break;
                    }
                    for list in &mut lists[a..b] {
                        list.push((base + 13 * id) as u32)
                    }
                }
                if extra <= active.len() * 6 && words.len() + extra <= 1 << 24 {
                    let index = words.len();
                    words[table] = 0x8000_0000 | index as u32;
                    words.resize(index + height + 1, 0);
                    for (k, list) in lists[..height].iter().enumerate() {
                        words[index + k] = words.len() as u32;
                        words.extend_from_slice(list);
                    }
                    words[index + height] = words.len() as u32;
                }
            }
            f.jump_stats.references += active.len();
            f.instances.push(Instance {
                rect: [x as f32, y as f32, 16., 16.],
                color: [1.; 4],
                params: [4., table as f32, 0., 0.],
            });
            f.tiles.data.extend([x as u32, y as u32, 0, 0]);
        }
    }
    let n = f.instances.len() as u32;
    f.tiles.count = n;
    let bounds = [0., 0., extent[0] as f32, extent[1] as f32];
    for (i, h) in f.tiles.data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        h[2] = 4 * n + 4 + i as u32;
        h[3] = h[2] + 1;
    }
    if n != 0 {
        f.batches.push(Batch {
            clip: [0, 0, extent[0], extent[1]],
            bounds,
            range: 0..n,
        });
        f.tiles.data.extend(bounds.map(f32::to_bits));
        f.tiles.data.extend(0..n);
    }
    Ok(())
}
