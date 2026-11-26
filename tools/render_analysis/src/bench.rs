use crate::{Result, analysis::compare, image::Image};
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
    #[arg(long, value_delimiter = ',', default_value = "1,2,3,4,5,6,7,8,12")]
    starts: Vec<NonZeroU32>,
    #[arg(long, value_delimiter = ',', default_value = "42,197,313,577,853,1327")]
    seeds: Vec<u32>,
    /// 测量三个消融实验，包含等时间、采样组边界、无轮盘赌的等 spp 对照
    #[arg(long, conflicts_with_all = ["starts", "spp"])]
    ablation_suite: bool,
    /// 按已完成的散射次数切换采样器，分别比较 128 spp 和等时间误差
    #[arg(long, conflicts_with_all = ["starts", "spp", "ablation_suite"])]
    depth_suite: bool,
    /// 比较 Cycles Pure 和 PCG4D，包括 1、32、48、64 spp 和等时间对照
    #[arg(long, conflicts_with_all=["starts","spp","ablation_suite","depth_suite"])]
    cycles_suite: bool,
    /// 比较双侧 MIS 与仅采灯面，报告等时间和 64 spp 误差
    #[arg(long, conflicts_with_all=["starts","spp","ablation_suite","depth_suite","cycles_suite"])]
    mis_suite: bool,
    /// 深度对照中用于等样本数比较的 spp
    #[arg(long, requires = "depth_suite", value_delimiter = ',')]
    depth_spp: Vec<NonZeroU64>,
    /// 导出各变体的径向功率及相对等总功率白噪声的谱密度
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

fn parse_size(s: &str) -> Result<(NonZeroU32, NonZeroU32)> {
    let (w, h) = s.split_once('x').ok_or("分辨率应写作 宽x高")?;
    Ok((w.parse()?, h.parse()?))
}

impl Bench {
    fn render(
        &self,
        size: (NonZeroU32, NonZeroU32),
        start: u32,
        variant: &str,
        seed: u32,
        frames: Option<NonZeroU64>,
        path: &Path,
    ) -> Result<(Image, u64, Option<f64>)> {
        let (sampler, ablation) = if variant == "pcg4d" {
            ("pcg4d", "baseline")
        } else {
            ("cycles-pure", variant)
        };
        let output = Command::new(&self.renderer)
            .args([
                "--headless",
                "--sampler",
                sampler,
                "--ablation",
                ablation,
                "--width",
                &size.0.to_string(),
                "--height",
                &size.1.to_string(),
                "--roulette-start",
                &start.to_string(),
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
                "渲染失败 ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            )
            .into());
        }
        let (spp, ms) = if let Some(frames) = frames {
            (frames.get(), None)
        } else {
            let log = std::str::from_utf8(&output.stdout)?;
            let line = log
                .lines()
                .find_map(|l| l.strip_prefix("budget_result "))
                .ok_or("缺少 budget_result")?;
            let (spp, ms) = line.split_once(' ').ok_or("无效的 budget_result")?;
            (spp.parse()?, Some(ms.parse()?))
        };
        let image = Image::read(path)?;
        if (image.width, image.height) != (size.0.get() as usize, size.1.get() as usize) {
            return Err("渲染输出尺寸与请求不符".into());
        }
        Ok((image, spp, ms))
    }

    fn ablate(&self, path: &Path, reference_seed: u32) -> Result<()> {
        let mut spectrum = self
            .spectrum_csv
            .as_ref()
            .map(File::create_new)
            .transpose()?
            .map(BufWriter::new);
        if let Some(out) = &mut spectrum {
            writeln!(
                out,
                "width,height,mode,variant,seed,spp,upper_cycles_per_pixel,bins,y_power,relative_to_white"
            )?;
        }
        let variants: &[&str] = if self.mis_suite {
            &["nee-only", "baseline"]
        } else if self.cycles_suite {
            &["baseline", "pcg4d"]
        } else if self.depth_suite {
            &[
                "baseline",
                "pcg-after0",
                "pcg-after1",
                "pcg-after2",
                "pcg-after3",
                "pcg-after4",
            ]
        } else {
            &[
                "baseline",
                "camera-pcg",
                "light-pcg",
                "bsdf-pcg",
                "light-bsdf-pcg",
                "roulette-pcg",
                "nee-half",
                "nee-quarter",
                "uniform",
            ]
        };
        println!(
            "width,height,mode,variant,seed,spp,ms,rmse,low_power,tile_p95,tile_p99,dark_rmse,bias,y_ac_power"
        );
        for &size in &self.sizes {
            let (reference, _, _) = self.render(
                size,
                5,
                if self.mis_suite {
                    "nee-only"
                } else {
                    "baseline"
                },
                reference_seed,
                Some(self.reference_spp),
                path,
            )?;
            // 同一参考图定义暗部掩码，排除纯黑背景。
            let dark: Vec<_> = reference
                .pixels
                .iter()
                .enumerate()
                .filter_map(|(i, &[r, g, b])| {
                    let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                    (0.01..0.1).contains(&y).then_some(i)
                })
                .collect();
            for (round, &seed) in self.seeds.iter().enumerate() {
                let mut cases: Vec<_> = (0..variants.len())
                    .map(|offset| {
                        (
                            "budget",
                            variants[(offset + round) % variants.len()],
                            5,
                            None,
                        )
                    })
                    .collect();
                if self.mis_suite {
                    for &name in variants {
                        cases.push(("fixed", name, 5, NonZeroU64::new(64)));
                    }
                } else if self.cycles_suite {
                    for &name in variants {
                        for n in [1, 32, 48, 64] {
                            cases.push(("fixed", name, 5, NonZeroU64::new(n)));
                        }
                    }
                } else if self.depth_suite {
                    for &name in variants {
                        if self.depth_spp.is_empty() {
                            cases.push(("fixed", name, 5, NonZeroU64::new(128)));
                        } else {
                            for &frames in &self.depth_spp {
                                cases.push(("fixed", name, 5, Some(frames)));
                            }
                        }
                    }
                } else {
                    for name in ["baseline", "uniform"] {
                        cases.push(("no_rr", name, 65, NonZeroU64::new(128)));
                    }
                    for frames in [32, 63, 64, 65, 128] {
                        cases.push(("net", "baseline", 5, NonZeroU64::new(frames)));
                    }
                }
                for (mode, variant, start, frames) in cases {
                    let (image, spp, ms) = self.render(size, start, variant, seed, frames, path)?;
                    let r = compare(&reference, &image, self.tile)?;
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
                                "{},{},{mode},{variant},{seed},{spp},{},{},{},{relative}",
                                size.0, size.1, b.upper, b.bins, b.power
                            )?;
                        }
                    }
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
                    println!(
                        "{},{},{mode},{variant},{seed},{spp},{},{},{},{},{},{dark_rmse},{},{}",
                        size.0,
                        size.1,
                        ms.map(|m| m.to_string()).unwrap_or_default(),
                        r.mse.sqrt(),
                        r.low_power(),
                        r.percentile(95).rgb_mse.sqrt(),
                        r.percentile(99).rgb_mse.sqrt(),
                        r.rgb_bias,
                        ac
                    );
                }
            }
        }
        if let Some(mut out) = spectrum {
            out.flush()?;
        }
        Ok(())
    }

    pub fn run(self) -> Result<()> {
        const REFERENCE_SEED: u32 = 10101;
        if self.seeds.contains(&REFERENCE_SEED) {
            return Err("10101 保留给独立参考图".into());
        }
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("frame.pfm");
        if self.ablation_suite || self.depth_suite || self.cycles_suite || self.mis_suite {
            return self.ablate(&path, REFERENCE_SEED);
        }
        println!(
            "width,height,start,seed,spp,budget_elapsed_ms,rgb_rmse,rgb_bias,y_low_power,tile_p95_rmse"
        );
        for &size in &self.sizes {
            let (reference, _, _) = self.render(
                size,
                5,
                "baseline",
                REFERENCE_SEED,
                Some(self.reference_spp),
                &path,
            )?;
            let mut sums = vec![0.0; self.starts.len()];
            for (round, &seed) in self.seeds.iter().enumerate() {
                // 轮换起始项，避免某个策略总在每轮最先运行。
                for offset in 0..self.starts.len() {
                    let i = (round + offset) % self.starts.len();
                    let start = self.starts[i].get();
                    let (image, spp, ms) =
                        self.render(size, start, "baseline", seed, self.spp, &path)?;
                    let r = compare(&reference, &image, self.tile)?;
                    sums[i] += r.mse;
                    println!(
                        "{},{},{start},{seed},{spp},{},{},{},{},{}",
                        size.0,
                        size.1,
                        ms.map(|v| v.to_string()).unwrap_or_default(),
                        r.mse.sqrt(),
                        r.rgb_bias,
                        r.low_power(),
                        r.percentile(95).rgb_mse.sqrt()
                    );
                }
            }
            for (start, sum) in self.starts.iter().zip(sums) {
                eprintln!(
                    "{}x{} start={start} pooled_rgb_rmse={}",
                    size.0,
                    size.1,
                    (sum / self.seeds.len() as f64).sqrt()
                );
            }
        }
        Ok(())
    }
}
