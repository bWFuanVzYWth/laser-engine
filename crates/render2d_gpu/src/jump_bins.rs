//! 按块行限制单调边。自右向左累加完全饱和的 ∫w dy，避免长边向左复制整行。
use crate::{
    Batch, Error, Frame2d, Instance, ReconstructionFilter,
    jump_curve::{Curve, SCALE},
    jump_sweep::{Rgba, Span},
};
// 一条完全位于单个积分格内的直线，对同行的所有格只贡献两个矩。
// 以左右格壁上整高的等效跳变表示，保持 ∫dy 和 ∫x dy，共用原积分器。
#[derive(Default)]
struct Moments {
    count: usize,
    left: Rgba,
    right: Rgba,
}
fn cell(s: &Span, step: i64) -> Option<(i64, i64)> {
    if s.hi - s.lo > step {
        return None;
    }
    let Curve::Bezier(p) = s.curve else {
        return None;
    };
    if p.degree != 1 {
        return None;
    }
    let y = s.lo / step;
    if s.hi > (y + 1) * step {
        return None;
    }
    let q = SCALE / step as f64;
    let a = s.curve.x(s.lo as f64 / SCALE) * q;
    let b = s.curve.x(s.hi as f64 / SCALE) * q;
    let x = a.min(b).floor() as i64;
    (a.max(b) <= x as f64 + 1.).then_some((x, y))
}
fn fold(spans: &mut Vec<Span>, step: i64) {
    if spans.len() < 64 {
        return;
    }
    let mut bins = std::collections::BTreeMap::<(i64, i64), Moments>::new();
    let q = SCALE / step as f64;
    for s in spans.iter() {
        let Some((x, y)) = cell(s, step) else {
            continue;
        };
        let m = bins.entry((x, y)).or_default();
        let h = (s.hi - s.lo) as f64 / step as f64;
        let a = s.curve.x(s.lo as f64 / SCALE) * q - x as f64;
        let b = s.curve.x(s.hi as f64 / SCALE) * q - x as f64;
        let t = 0.5 * (a + b);
        m.count += 1;
        for k in 0..4 {
            let v = s.jump[k] * h;
            m.left[k] += v * (1. - t);
            m.right[k] += v * t;
        }
    }
    bins.retain(|_, m| m.count > 2);
    if bins.is_empty() {
        return;
    }
    spans.retain(|s| !cell(s, step).is_some_and(|key| bins.contains_key(&key)));
    for ((x, y), m) in bins {
        let lo = y * step;
        let hi = lo + step;
        for (wall, jump) in [(x, m.left), (x + 1, m.right)] {
            if jump == [0.; 4] {
                continue;
            }
            let u = wall as f64 / q;
            spans.push(Span {
                curve: Curve::line([u, lo as f64 / SCALE], [u, hi as f64 / SCALE]),
                lo,
                hi,
                jump,
            });
        }
    }
}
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
pub(super) fn build(f: &mut Frame2d, extent: [u32; 2], spans: &mut Vec<Span>) -> Result<(), Error> {
    let [cols, rows] = extent.map(|d| d.div_ceil(16) as usize);
    if cols.saturating_mul(rows) > 1 << 20 {
        return Err(Error::Capacity);
    }
    let (halo, q) = if f.filter == ReconstructionFilter::Box {
        (0., 1)
    } else {
        (1.5, 4)
    };
    fold(spans, SCALE as i64 / q);
    f.jump_stats.reduced = spans.len();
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
            if lo >= hi {
                continue;
            }
            // 切段已反解两个端点参数。按切段端点取单调范围，避免再次求根。
            let curve = s.curve.section(lo, hi);
            let (left, right) = match curve {
                Curve::Bezier(p) => p.bounds(0),
                Curve::Arc(..) => {
                    let a = curve.x(lo);
                    let b = curve.x(hi);
                    (a.min(b), a.max(b))
                }
            };
            let col = (((right + halo) / 16.) as usize).min(cols - 1);
            row.push((
                col,
                Row {
                    curve,
                    lo,
                    hi,
                    left,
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
        // 整行边界以外为透明。避免累加尾差使视口左侧生成空块。
        let mut left = cols;
        let mut right = 0;
        for (i, r) in row {
            left = left.min(((r.left - halo) / 16.) as usize);
            right = right.max(i);
            if r.left > 0. || r.curve.x(r.lo).max(r.curve.x(r.hi)) > 0. {
                columns[i].push(r)
            }
        }
        let y = (j * 16) as f64;
        let mut bg = [[0.; 4]; 76];
        // 只遇到贯穿块行的边时保留一个背景值。首次部分覆盖时再展开。
        let mut uniform = true;
        active.clear();
        for i in (left..=right).rev() {
            let x = (i * 16) as f64;
            active.append(&mut columns[i]);
            active.retain(|e| {
                if e.left < x + 16. + halo {
                    return true;
                }
                if uniform {
                    if e.lo <= y - halo && e.hi >= y + 16. + halo {
                        for (v, d) in bg[0].iter_mut().zip(e.jump) {
                            *v += d;
                        }
                        return false;
                    }
                    let c = bg[0];
                    bg[1..height].fill(c);
                    uniform = false;
                }
                let first = ((e.lo - y + halo) * q as f64) as usize;
                let end = (((e.hi - y + halo) * q as f64).ceil() as usize).min(height);
                for (k, c) in bg.iter_mut().enumerate().take(end).skip(first) {
                    let a = y - halo + k as f64 / q as f64;
                    let dy = (e.hi.min(a + 1. / q as f64) - e.lo.max(a)).max(0.) * q as f64;
                    for (v, d) in c.iter_mut().zip(e.jump) {
                        *v += d * dy;
                    }
                }
                false
            });
            let constant = uniform || bg[..height].iter().all(|v| *v == bg[0]);
            if active.is_empty() && constant && bg[0] == [0.; 4] {
                continue;
            }
            let words = &mut f.words;
            if words.len() + height * 4 + 13 * active.len() + 2 > 1 << 24 {
                return Err(Error::Capacity);
            }
            let table = words.len();
            // 常量背景最常见，整块共享一个值。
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
            let flat_y = constant && active.iter().all(|e| {
                matches!(e.curve,Curve::Bezier(p) if p.degree==1 && p.points[0][0]==p.points[1][0])
                    && e.lo <= y - halo
                    && e.hi >= y + 16. + halo
            });
            f.instances.push(Instance {
                rect: [x as f32, y as f32, 16., 16.],
                color: bg[0].map(|v| v as f32),
                params: [
                    4.,
                    table as f32,
                    u8::from(active.is_empty()) as f32,
                    u8::from(flat_y) as f32,
                ],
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wall_moments_preserve_all_columns_including_saturated_ones() {
        for step in [SCALE as i64, SCALE as i64 / 4] {
            let mut spans = Vec::new();
            for i in 0..96 {
                let q = step as f64 / SCALE;
                let lo = step * (i % 2) + step * (i % 8) / 16;
                let hi = lo + step / 2;
                let x = (i % 3) as f64;
                let u = (i % 16) as f64 / 16.;
                let a = [(x + u) * q, lo as f64 / SCALE];
                let b = [(x + 1. - u) * q, hi as f64 / SCALE];
                spans.push(Span {
                    curve: Curve::line(a, b),
                    lo,
                    hi,
                    jump: [0.5, -0.25, (i % 5) as f64, -0.75],
                });
            }
            let sample = |s: &[Span], x: i64, y: i64, k: usize| -> f64 {
                s.iter()
                    .filter(|p| p.lo / step == y)
                    .map(|p| {
                        let a = p.curve.x(p.lo as f64 / SCALE);
                        let b = p.curve.x(p.hi as f64 / SCALE);
                        let fraction =
                            ((a + b) * 0.5 * SCALE / step as f64 - x as f64).clamp(0., 1.);
                        fraction * (p.hi - p.lo) as f64 / step as f64 * p.jump[k]
                    })
                    .sum()
            };
            let original = spans.clone();
            fold(&mut spans, step);
            assert_eq!(spans.len(), 12);
            for y in 0..2 {
                for x in -1..4 {
                    for k in 0..4 {
                        assert_eq!(sample(&original, x, y, k), sample(&spans, x, y, k));
                    }
                }
            }
        }
    }
}
