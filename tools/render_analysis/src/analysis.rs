use crate::{Image, Result};
use rustfft::{Fft, FftPlanner, num_complex::Complex64};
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
    pub chroma: Option<[ChromaError; 2]>,
    // 按均方误差升序排列，保留原始坐标。
    pub tiles: Vec<Tile>,
}

impl Report {
    /// 返回半径不超过 1/32 cycles/pixel 的亮度误差总功率。
    pub fn low_power(&self) -> f64 {
        self.bands
            .iter()
            .filter(|b| b.upper <= 1.0 / 32.0)
            .map(|b| b.power)
            .sum()
    }

    /// 按均方误差返回第 p 百分位的图块，p 的范围为 1 到 100。
    pub fn percentile(&self, p: usize) -> &Tile {
        &self.tiles[(self.tiles.len() * p).div_ceil(100) - 1]
    }
}

pub struct Analyzer {
    planner: FftPlanner<f64>,
}

impl Default for Analyzer {
    fn default() -> Self {
        Self {
            planner: FftPlanner::new(),
        }
    }
}

impl Analyzer {
    /// 比较同尺寸线性 RGB 图像，按图块统计误差，可选算色度频谱。
    pub fn compare(
        &mut self,
        reference: &Image,
        candidate: &Image,
        tile: NonZeroUsize,
        with_chroma: bool,
    ) -> Result<Report> {
        crate::validate(reference)?;
        crate::validate(candidate)?;
        let (w, h) = (reference.width, reference.height);
        if (w, h) != (candidate.width, candidate.height) {
            return Err("candidate and reference image dimensions differ".into());
        }
        let rows = self.planner.plan_fft_forward(w);
        let columns = self.planner.plan_fft_forward(h);
        let mut chroma = with_chroma.then(|| ChromaRows::new(w, h, rows.as_ref()));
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
            if let Some(chroma) = &mut chroma {
                let x = i % w;
                chroma.add(x, [d[0] - y, d[2] - y]);
                if x + 1 == w {
                    chroma.finish_row(i / w, h, rows.as_ref());
                }
            }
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
            bands: spectrum(signal, w, h, rows.as_ref(), columns.as_ref()),
            chroma: chroma.map(|s| s.finish(w, h, columns.as_ref())),
        })
    }
}

pub struct ChromaError {
    pub rmse: f64,
    pub low_power: f64,
}

// 行变换后仅保留 0 ≤ fx ≤ 1/32 的列。实数信号的负频率由共轭对称性补全。
struct ChromaRows {
    rows: [Vec<Complex64>; 2],
    columns: [Vec<Complex64>; 2],
    scratch: Vec<Complex64>,
    squared: [f64; 2],
}

impl ChromaRows {
    fn new(w: usize, h: usize, fft: &dyn Fft<f64>) -> Self {
        Self {
            rows: std::array::from_fn(|_| vec![Complex64::default(); w]),
            columns: std::array::from_fn(|_| vec![Complex64::default(); (w / 32 + 1) * h]),
            scratch: vec![Complex64::default(); fft.get_inplace_scratch_len()],
            squared: [0.0; 2],
        }
    }

    fn add(&mut self, x: usize, residual: [f64; 2]) {
        for (i, d) in residual.into_iter().enumerate() {
            self.squared[i] += d * d;
            self.rows[i][x] = Complex64::new(d, 0.0);
        }
    }

    fn finish_row(&mut self, y: usize, h: usize, fft: &dyn Fft<f64>) {
        for (row, columns) in self.rows.iter_mut().zip(&mut self.columns) {
            fft.process_with_scratch(row, &mut self.scratch);
            for (sample, column) in row.iter().zip(columns.chunks_exact_mut(h)) {
                column[y] = *sample;
            }
        }
    }

    fn finish(mut self, w: usize, h: usize, fft: &dyn Fft<f64>) -> [ChromaError; 2] {
        let n = (w * h) as f64;
        self.scratch
            .resize(fft.get_inplace_scratch_len(), Complex64::default());
        std::array::from_fn(|i| {
            let mut power = 0.0;
            let columns = &mut self.columns[i];
            fft.process_with_scratch(columns, &mut self.scratch);
            for (x, column) in columns.chunks_exact(h).enumerate() {
                let fx = x as f64 / w as f64;
                let multiplicity = if x == 0 { 1.0 } else { 2.0 };
                for (y, coefficient) in column.iter().enumerate() {
                    let fy = y.min(h - y) as f64 / h as f64;
                    if (x != 0 || y != 0) && fx.hypot(fy) <= 1.0 / 32.0 {
                        power += multiplicity * coefficient.norm_sqr();
                    }
                }
            }
            ChromaError {
                rmse: (self.squared[i] / n).sqrt(),
                low_power: power / (n * n),
            }
        })
    }
}

// 全帧矩形窗，按 cycles/pixel 的径向倍频程分箱。DC 独立报告。
fn spectrum(
    mut signal: Vec<Complex64>,
    w: usize,
    h: usize,
    rows: &dyn Fft<f64>,
    cols: &dyn Fft<f64>,
) -> Vec<Band> {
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
    // 未归一化二维 DFT 的 Parseval 恒等式给出 Σ|F|²/N² = 空间均方，N 为像素数。
    // DC 的归一化功率为均值平方，跳过 DC 后各频带之和对应去均值后的功率。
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

/// 将按均方误差排序的图块统计写入 CSV。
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::TAU;

    #[test]
    fn chroma_matches_full_spectrum_with_dc_and_cutoff_bins() {
        let mut analyzer = Analyzer::default();
        for (w, h) in [(1, 1), (17, 63), (65, 37), (64, 96), (128, 1)] {
            let pixels = (0..w * h)
                .map(|i| {
                    let x = TAU * (i % w) as f64 / w as f64;
                    let y = TAU * (i / w) as f64 / h as f64;
                    [
                        (2.5 + (2.0 * x).cos() + (x - y).sin()) as f32,
                        0.0,
                        (-1.0 + (3.0 * y).cos() + (3.0 * x).sin()) as f32,
                    ]
                })
                .collect();
            let reference = Image {
                width: w,
                height: h,
                pixels: vec![[0.0; 3]; w * h],
            };
            let candidate = Image {
                width: w,
                height: h,
                pixels,
            };
            let report = analyzer
                .compare(&reference, &candidate, NonZeroUsize::new(32).unwrap(), true)
                .unwrap();
            let rows = analyzer.planner.plan_fft_forward(w);
            let cols = analyzer.planner.plan_fft_forward(h);
            for (channel, actual) in [0, 2].into_iter().zip(report.chroma.unwrap()) {
                let signal: Vec<_> = candidate
                    .pixels
                    .iter()
                    .map(|rgb| {
                        let [r, g, b] = rgb.map(f64::from);
                        f64::from(rgb[channel]) - (0.2126 * r + 0.7152 * g + 0.0722 * b)
                    })
                    .collect();
                let n = signal.len() as f64;
                let rmse = (signal.iter().map(|v| v * v).sum::<f64>() / n).sqrt();
                let mean = signal.iter().sum::<f64>() / n;
                let full = spectrum(
                    signal
                        .into_iter()
                        .map(|v| Complex64::new(v - mean, 0.0))
                        .collect(),
                    w,
                    h,
                    rows.as_ref(),
                    cols.as_ref(),
                );
                let low: f64 = full
                    .iter()
                    .filter(|b| b.upper <= 1.0 / 32.0)
                    .map(|b| b.power)
                    .sum();
                assert!(
                    (low - actual.low_power).abs() < 1e-12,
                    "{w}x{h} channel {channel}: {low} vs {}",
                    actual.low_power
                );
                assert!((rmse - actual.rmse).abs() < 1e-12);
            }
        }
    }
}
