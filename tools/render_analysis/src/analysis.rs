use crate::{Result, image::Image};
use rustfft::{FftPlanner, num_complex::Complex64};
use std::{io::Write, num::NonZeroUsize};

#[derive(Default)]
pub struct Tile {
    pub x: usize,
    pub y: usize,
    pub count: usize,
    pub rgb_mse: f64,
    pub y_bias: f64,
}

pub struct Band {
    pub upper: f64,
    pub bins: usize,
    pub power: f64,
}

pub struct Report {
    pub mse: f64,
    pub rgb_bias: f64,
    pub y_bias: f64,
    pub bands: Vec<Band>,
    // 按均方误差升序排列，保留原始坐标。
    pub tiles: Vec<Tile>,
}

impl Report {
    pub fn low_power(&self) -> f64 {
        self.bands
            .iter()
            .filter(|b| b.upper <= 1.0 / 32.0)
            .map(|b| b.power)
            .sum()
    }

    pub fn percentile(&self, p: usize) -> &Tile {
        &self.tiles[(self.tiles.len() * p).div_ceil(100) - 1]
    }
}

pub fn compare(reference: &Image, candidate: &Image, tile: NonZeroUsize) -> Result<Report> {
    let (w, h) = (reference.width, reference.height);
    if (w, h) != (candidate.width, candidate.height) {
        return Err("候选图和参考图尺寸不同".into());
    }
    let n = reference.pixels.len();
    let side = tile.get();
    let cols = w.div_ceil(side);
    let mut tiles: Vec<_> = (0..cols * h.div_ceil(side))
        .map(|i| Tile {
            x: (i % cols) * side,
            y: (i / cols) * side,
            ..Tile::default()
        })
        .collect();
    let mut signal = Vec::with_capacity(n);
    let mut squared = 0.0;
    let mut bias = 0.0;
    let mut luminance_sum = 0.0;
    for (i, (a, b)) in reference.pixels.iter().zip(&candidate.pixels).enumerate() {
        let d: [f64; 3] = std::array::from_fn(|j| f64::from(b[j]) - f64::from(a[j]));
        let y = 0.2126 * d[0] + 0.7152 * d[1] + 0.0722 * d[2];
        let energy = d.iter().map(|x| x * x).sum::<f64>() / 3.0;
        squared += energy;
        bias += d.iter().sum::<f64>() / 3.0;
        luminance_sum += y;
        signal.push(Complex64::new(y, 0.0));
        let block = &mut tiles[(i / w / side) * cols + (i % w / side)];
        block.count += 1;
        block.rgb_mse += energy;
        block.y_bias += y;
    }
    for block in &mut tiles {
        block.rgb_mse /= block.count as f64;
        block.y_bias /= block.count as f64;
    }
    tiles.sort_by(|a, b| a.rgb_mse.total_cmp(&b.rgb_mse));
    let y_bias = luminance_sum / n as f64;
    for v in &mut signal {
        v.re -= y_bias;
    }
    Ok(Report {
        mse: squared / n as f64,
        rgb_bias: bias / n as f64,
        y_bias,
        tiles,
        bands: spectrum(signal, w, h),
    })
}

// 全帧矩形窗，按 cycles/pixel 的径向倍频程分箱。DC 独立报告。
fn spectrum(mut signal: Vec<Complex64>, w: usize, h: usize) -> Vec<Band> {
    let mut planner = FftPlanner::new();
    let rows = planner.plan_fft_forward(w);
    let cols = planner.plan_fft_forward(h);
    rows.process(&mut signal);
    let mut column = vec![Complex64::default(); h];
    let mut scratch = vec![Complex64::default(); cols.get_inplace_scratch_len()];
    let mut upper = 1.0;
    let mut bands = Vec::new();
    while upper >= 1.0 / w.max(h) as f64 {
        bands.push(Band {
            upper,
            bins: 0,
            power: 0.0,
        });
        upper *= 0.5;
    }
    // 即使图像很小也有一个覆盖最低非零频率的分箱。
    let norm = (signal.len() as f64).powi(2);
    for x in 0..w {
        for (y, v) in column.iter_mut().enumerate() {
            *v = signal[y * w + x];
        }
        cols.process_with_scratch(&mut column, &mut scratch);
        let fx = x.min(w - x) as f64 / w as f64;
        for (y, v) in column.iter().enumerate() {
            if x == 0 && y == 0 {
                continue;
            }
            let fy = y.min(h - y) as f64 / h as f64;
            let radius = fx.hypot(fy);
            let index = bands.partition_point(|b| b.upper >= radius) - 1;
            bands[index].bins += 1;
            bands[index].power += v.norm_sqr() / norm;
        }
    }
    bands.reverse();
    bands
}

pub fn write_tiles(r: &Report, mut out: impl Write) -> Result<()> {
    writeln!(out, "x,y,pixels,rgb_rmse,y_bias")?;
    for t in &r.tiles {
        writeln!(
            out,
            "{},{},{},{},{}",
            t.x,
            t.y,
            t.count,
            t.rgb_mse.sqrt(),
            t.y_bias
        )?;
    }
    out.flush()?;
    Ok(())
}
