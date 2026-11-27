use crate::{Image, Result, analysis::Analyzer};
use clap::Args;
use std::{
    fs::File,
    io::{BufWriter, Write},
    num::{NonZeroU32, NonZeroU64, NonZeroUsize},
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Args)]
pub struct Bench {
    /// Cornell Box 可执行文件
    renderer: PathBuf,
    /// 宽x高，可用逗号分隔多个分辨率
    #[arg(long,value_delimiter=',',default_value="1920x1080,3840x2160",value_parser=parse_size)]
    sizes: Vec<(NonZeroU32, NonZeroU32)>,
    #[arg(long, default_value = "4096")]
    reference_spp: NonZeroU64,
    #[arg(long, value_delimiter = ',', default_value = "42,197,313,577,853,1327")]
    seeds: Vec<u32>,
    /// 测量光谱示例在等时间和固定 64 spp 下的色差与帧耗时
    #[arg(long, conflicts_with = "spp")]
    spectral_suite: bool,
    /// 导出径向频段的功率及相对等总功率白噪声的谱密度
    #[arg(long)]
    spectrum_csv: Option<PathBuf>,
    /// 每次测量的渲染预算
    #[arg(long, default_value = "500")]
    budget_ms: NonZeroU64,
    /// 改用固定 spp 比较
    #[arg(long, conflicts_with = "budget_ms")]
    spp: Option<NonZeroU64>,
    #[arg(long, default_value = "32")]
    tile: NonZeroUsize,
}

struct BudgetTiming {
    elapsed_ms: f64,
    max_frame_ms: Option<f64>,
}

fn parse_size(s: &str) -> Result<(NonZeroU32, NonZeroU32)> {
    let (w, h) = s
        .split_once('x')
        .ok_or("expected resolution as WIDTHxHEIGHT")?;
    Ok((w.parse()?, h.parse()?))
}

impl Bench {
    fn render(
        &self,
        size: (NonZeroU32, NonZeroU32),
        seed: u32,
        frames: Option<NonZeroU64>,
        path: &Path,
    ) -> Result<(Image, u64, Option<BudgetTiming>)> {
        let output = Command::new(&self.renderer)
            .args([
                "--headless",
                "--width",
                &size.0.to_string(),
                "--height",
                &size.1.to_string(),
                "--seed",
                &seed.to_string(),
            ])
            .arg(if frames.is_some() {
                "--frames"
            } else {
                "--budget-ms"
            })
            .arg(frames.unwrap_or(self.budget_ms).to_string())
            .arg("--output")
            .arg(path)
            .output()?;
        if !output.status.success() {
            return Err(format!(
                "render failed ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            )
            .into());
        }
        let log = std::str::from_utf8(&output.stdout)?;
        if self.spectral_suite && !log.lines().any(|line| line == "renderer_kind spectral") {
            return Err("--spectral-suite requires the spectral renderer".into());
        }
        let (spp, timing) = if let Some(frames) = frames {
            (frames.get(), None)
        } else {
            let line = log
                .lines()
                .find_map(|l| l.strip_prefix("budget_result "))
                .ok_or("missing budget_result")?;
            let (spp, ms) = line.split_once(' ').ok_or("invalid budget_result")?;
            let max_frame_ms = log
                .lines()
                .find_map(|l| l.strip_prefix("budget_max_frame_ms "))
                .map(str::parse)
                .transpose()?;
            let timing = BudgetTiming {
                elapsed_ms: ms.parse()?,
                max_frame_ms,
            };
            (spp.parse()?, Some(timing))
        };
        let image = Image::read(path)?;
        if (image.width, image.height) != (size.0.get() as usize, size.1.get() as usize) {
            return Err("render output dimensions differ from requested size".into());
        }
        Ok((image, spp, timing))
    }

    /// 运行基准渲染，并对照独立参考图报告误差和耗时。
    pub fn run(self) -> Result<()> {
        const REFERENCE_SEED: u32 = 10101;
        if self.seeds.contains(&REFERENCE_SEED) {
            return Err("seed 10101 is reserved for the independent reference".into());
        }
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("frame.exr");
        let mut analyzer = Analyzer::default();
        let mut spectrum = self
            .spectrum_csv
            .as_ref()
            .map(File::create_new)
            .transpose()?
            .map(BufWriter::new);
        if let Some(out) = &mut spectrum {
            writeln!(
                out,
                "width,height,mode,seed,spp,upper_cycles_per_pixel,bins,y_power,relative_to_white"
            )?;
        }
        let cases = if self.spectral_suite {
            println!(
                "width,height,mode,seed,spp,ms,rmse,low_power,tile_p95,tile_p99,dark_rmse,bias,y_ac_power,ry_rmse,by_rmse,ry_low_power,by_low_power,max_frame_ms"
            );
            vec![None, NonZeroU64::new(64)]
        } else {
            println!(
                "width,height,seed,spp,budget_elapsed_ms,rgb_rmse,rgb_bias,y_low_power,tile_p95_rmse"
            );
            vec![self.spp]
        };
        for &size in &self.sizes {
            let (reference, _, _) =
                self.render(size, REFERENCE_SEED, Some(self.reference_spp), &path)?;
            // 同一参考图定义暗部掩码，排除纯黑背景。
            let dark = if self.spectral_suite {
                reference
                    .pixels
                    .iter()
                    .enumerate()
                    .filter_map(|(i, &[r, g, b])| {
                        let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                        (0.01..0.1).contains(&y).then_some(i)
                    })
                    .collect()
            } else {
                Vec::new()
            };
            let mut mse_sum = 0.0;
            for &seed in &self.seeds {
                for &frames in &cases {
                    let mode = if frames.is_some() { "fixed" } else { "budget" };
                    let (image, spp, timing) = self.render(size, seed, frames, &path)?;
                    let r = analyzer.compare(&reference, &image, self.tile, self.spectral_suite)?;
                    let ac: f64 = r.bands.iter().map(|b| b.power).sum();
                    if let Some(out) = &mut spectrum {
                        for b in &r.bands {
                            let relative = if ac > 0.0 && b.bins > 0 {
                                (b.power / ac * (image.pixels.len() - 1) as f64 / b.bins as f64)
                                    .to_string()
                            } else {
                                String::new()
                            };
                            writeln!(
                                out,
                                "{},{},{mode},{seed},{spp},{},{},{},{relative}",
                                size.0, size.1, b.upper, b.bins, b.power
                            )?;
                        }
                    }
                    let elapsed_ms = timing
                        .as_ref()
                        .map(|t| t.elapsed_ms.to_string())
                        .unwrap_or_default();
                    let Some([red, blue]) = &r.chroma else {
                        mse_sum += r.mse;
                        println!(
                            "{},{},{seed},{spp},{elapsed_ms},{},{},{},{}",
                            size.0,
                            size.1,
                            r.mse.sqrt(),
                            r.rgb_bias,
                            r.low_power(),
                            r.percentile(95).rgb_mse.sqrt()
                        );
                        continue;
                    };
                    let mut dark_error = 0.0;
                    for &i in &dark {
                        for c in 0..3 {
                            let d =
                                f64::from(reference.pixels[i][c]) - f64::from(image.pixels[i][c]);
                            dark_error += d * d;
                        }
                    }
                    let dark_rmse = if dark.is_empty() {
                        String::new()
                    } else {
                        (dark_error / (3 * dark.len()) as f64).sqrt().to_string()
                    };
                    let max_frame_ms = timing
                        .as_ref()
                        .and_then(|t| t.max_frame_ms)
                        .map(|ms| ms.to_string())
                        .unwrap_or_default();
                    println!(
                        "{},{},{mode},{seed},{spp},{elapsed_ms},{},{},{},{},{dark_rmse},{},{},{},{},{},{},{max_frame_ms}",
                        size.0,
                        size.1,
                        r.mse.sqrt(),
                        r.low_power(),
                        r.percentile(95).rgb_mse.sqrt(),
                        r.percentile(99).rgb_mse.sqrt(),
                        r.rgb_bias,
                        ac,
                        red.rmse,
                        blue.rmse,
                        red.low_power,
                        blue.low_power
                    );
                }
            }
            if !self.spectral_suite {
                eprintln!(
                    "{}x{} pooled_rgb_rmse={}",
                    size.0,
                    size.1,
                    (mse_sum / self.seeds.len() as f64).sqrt()
                );
            }
        }
        if let Some(mut out) = spectrum {
            out.flush()?;
        }
        Ok(())
    }
}
