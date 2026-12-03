use crate::Result;
use laser_capture::Image;
use rustfft::{FftPlanner, num_complex::Complex64};
use std::collections::VecDeque;

/// 波长以像素计，阈值以线性亮度计，每个时间间隔必须小于输入帧数。
pub struct NoiseOptions {
    pub wavelength: f64,
    pub threshold: f64,
    pub lags: Vec<usize>,
}
/// 两个种子共同估计的全图统计；分母为零的比例返回 None。
pub struct NoiseReport {
    pub low_variance: f64,
    pub low_accum_variance: f64,
    pub event_count: u64,
    pub event_ppm: f64,
    pub event_mse_share: Option<f64>,
    pub lags: Vec<LagReport>,
}
/// 指定帧间隔上的复现率与归一化频带协方差。
pub struct LagReport {
    pub lag: usize,
    pub low_rho: Option<f64>,
    pub clipped_low_rho: Option<f64>,
    pub eligible_events: u64,
    pub repeat_probability: Option<f64>,
    pub independent_probability: Option<f64>,
    pub neighbor_excess: Option<f64>,
}
fn y(c: [f32; 3]) -> f64 {
    let [r, g, b] = c.map(f64::from);
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

struct Band {
    raw: Vec<Complex64>,
    clipped: Vec<Complex64>,
    events: Vec<[bool; 2]>,
}

#[derive(Default)]
struct Lag {
    raw: f64,
    clipped: f64,
    events: u64,
    hits: u64,
    cross: u64,
    neighbors: u64,
    neighbor_hits: i64,
}

fn dot(a: &[Complex64], b: &[Complex64]) -> f64 {
    a.iter().zip(b).map(|(a, b)| (a * b.conj()).re).sum()
}

/// 低频统计使用两个独立序列的亮度差；两侧独立标记正残差事件。
pub fn analyze(
    reference: &Image,
    frames: impl ExactSizeIterator<Item = Result<(Image, Image)>>,
    o: &NoiseOptions,
) -> Result<NoiseReport> {
    crate::validate(reference)?;
    if !o.threshold.is_finite()
        || o.threshold <= 0.0
        || !o.wavelength.is_finite()
        || o.wavelength < 2.0
    {
        return Err("expected positive threshold and wavelength >= 2".into());
    }
    let n = frames.len();
    if o.lags.is_empty() || o.lags.iter().any(|&k| k == 0 || k >= n) {
        return Err("lags must be in 1..frame_count".into());
    }
    let (w, h) = (reference.width, reference.height);
    let pixels = w * h;
    let indices: Vec<_> = (1..pixels)
        .filter(|i| {
            let (x, y) = (i % w, i / w);
            (x.min(w - x) as f64 / w as f64).hypot(y.min(h - y) as f64 / h as f64)
                <= 1.0 / o.wavelength
        })
        .collect();
    if indices.is_empty() {
        return Err("no bins for requested wavelength".into());
    }
    let mut planner = FftPlanner::new();
    let row = planner.plan_fft_forward(w);
    let col = planner.plan_fft_forward(h);
    let mut column = vec![Complex64::default(); h];
    let mut scratch = vec![
        Complex64::default();
        row.get_inplace_scratch_len()
            .max(col.get_inplace_scratch_len())
    ];
    let mut spectrum = |mut data: Vec<Complex64>| {
        for line in data.chunks_exact_mut(w) {
            row.process_with_scratch(line, &mut scratch);
        }
        for x in 0..w {
            for j in 0..h {
                column[j] = data[j * w + x];
            }
            col.process_with_scratch(&mut column, &mut scratch);
            for j in 0..h {
                data[j * w + x] = column[j];
            }
        }
        indices
            .iter()
            .map(|&i| data[i] / (pixels as f64 * 2f64.sqrt()))
            .collect::<Vec<_>>()
    };
    let mut history: VecDeque<Band> = VecDeque::new();
    let mut lag: Vec<Lag> = o.lags.iter().map(|_| Lag::default()).collect();
    let mut totals = vec![Complex64::default(); indices.len()];
    let (mut power, mut clip_power, mut tail, mut total, mut count) = (0., 0., 0., 0., 0u64);
    for pair in frames {
        let (left, right) = pair?;
        crate::validate(&left)?;
        crate::validate(&right)?;
        if [(&left), (&right)]
            .iter()
            .any(|im| (im.width, im.height) != (w, h))
        {
            return Err("frame size differs from reference".into());
        }
        let mut raw = Vec::with_capacity(pixels);
        let mut clipped = Vec::with_capacity(pixels);
        let mut events = Vec::with_capacity(pixels);
        for p in 0..pixels {
            let r = y(reference.pixels[p]);
            let d = [y(left.pixels[p]) - r, y(right.pixels[p]) - r];
            let flag = d.map(|x| x > o.threshold);
            for j in 0..2 {
                total += d[j] * d[j];
                if flag[j] {
                    count += 1;
                    tail += d[j] * d[j];
                }
            }
            raw.push(Complex64::from(d[0] - d[1]));
            clipped.push(Complex64::from(
                d[0].min(o.threshold) - d[1].min(o.threshold),
            ));
            events.push(flag);
        }
        let frame = Band {
            raw: spectrum(raw),
            clipped: spectrum(clipped),
            events,
        };
        power += dot(&frame.raw, &frame.raw);
        clip_power += dot(&frame.clipped, &frame.clipped);
        for (t, v) in totals.iter_mut().zip(&frame.raw) {
            *t += v;
        }
        for (&k, l) in o.lags.iter().zip(&mut lag) {
            if history.len() < k {
                continue;
            }
            let old = &history[history.len() - k];
            l.raw += dot(&frame.raw, &old.raw);
            l.clipped += dot(&frame.clipped, &old.clipped);
            for (p, flags) in old.events.iter().enumerate() {
                for j in 0..2 {
                    if !flags[j] {
                        continue;
                    }
                    l.events += 1;
                    l.hits += u64::from(frame.events[p][j]);
                    l.cross += u64::from(frame.events[p][1 - j]);
                    let (x, y) = (p % w, p / w);
                    for yy in y.saturating_sub(1)..=(y + 1).min(h - 1) {
                        for xx in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                            if xx == x && yy == y {
                                continue;
                            }
                            let e = frame.events[yy * w + xx];
                            l.neighbors += 1;
                            l.neighbor_hits += i64::from(e[j]) - i64::from(e[1 - j]);
                        }
                    }
                }
            }
        }
        history.push_back(frame);
        if history.len() > *o.lags.iter().max().unwrap() {
            history.pop_front();
        }
    }
    let ratio = |a: f64, b: f64| (b != 0.0).then(|| a / b);
    let lags = o
        .lags
        .iter()
        .zip(lag)
        .map(|(&k, l)| {
            let pairs = (n - k) as f64;
            LagReport {
                lag: k,
                low_rho: ratio(l.raw / pairs, power / n as f64),
                clipped_low_rho: ratio(l.clipped / pairs, clip_power / n as f64),
                eligible_events: l.events,
                repeat_probability: ratio(l.hits as f64, l.events as f64),
                independent_probability: ratio(l.cross as f64, l.events as f64),
                neighbor_excess: ratio(l.neighbor_hits as f64, l.neighbors as f64),
            }
        })
        .collect();
    Ok(NoiseReport {
        low_variance: power / n as f64,
        low_accum_variance: dot(&totals, &totals) / (n as f64).powi(2),
        event_count: count,
        event_ppm: count as f64 * 1e6 / (2.0 * n as f64 * pixels as f64),
        event_mse_share: ratio(tail, total),
        lags,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn image(v: f32) -> Image {
        Image {
            width: 4,
            height: 1,
            pixels: vec![[v; 3], [0.; 3], [0.; 3], [0.; 3]],
        }
    }
    #[test]
    fn persistent_impulse_has_unit_recurrence_and_no_cross_run_hits() -> Result<()> {
        let pairs = (0..4).map(|_| Ok((image(2.), image(0.))));
        let r = analyze(
            &image(0.),
            pairs,
            &NoiseOptions {
                threshold: 1.,
                wavelength: 4.,
                lags: vec![1, 2],
            },
        )?;
        assert_eq!(r.event_count, 4);
        assert!((r.low_variance - 0.25).abs() < 1e-12);
        assert!((r.low_accum_variance - r.low_variance).abs() < 1e-12);
        for l in r.lags {
            assert_eq!(l.repeat_probability, Some(1.));
            assert_eq!(l.independent_probability, Some(0.));
            assert_eq!(l.neighbor_excess, Some(0.));
            assert!((l.low_rho.unwrap() - 1.).abs() < 1e-12);
        }
        Ok(())
    }
}
