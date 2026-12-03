//! 比较线性 HDR 渲染输出并运行 Cornell Box 等时间或等采样数基准。

use render_analysis::{Image, Result, analysis, covariance, noise};
mod bench;

use clap::{Parser, Subcommand};
use std::{fs::File, io::BufWriter, num::NonZeroUsize, path::PathBuf};

fn field(x: Option<f64>) -> String {
    x.map(|v| v.to_string()).unwrap_or_default()
}

#[derive(Parser)]
#[command(about = "图像对比与帧序列噪声分析")]
struct Cli {
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// 分析候选图减参考图的线性 RGB 误差与 BT.709 亮度误差
    Analyze {
        reference: PathBuf,
        candidate: PathBuf,
        /// 局部统计的方块边长（像素）
        #[arg(long, default_value = "32")]
        tile: NonZeroUsize,
        /// 写出每块的左上角、像素数、RGB RMSE 和有符号亮度偏差
        #[arg(long)]
        tiles_csv: Option<PathBuf>,
    },
    /// 用同一图像序列的两个独立重复实验估计逐像素时间协方差
    Covariance { first: PathBuf, second: PathBuf },
    /// 区分低频相关和高亮正残差的同像素复现、邻域传播。
    Noise {
        first: PathBuf,
        second: PathBuf,
        reference: PathBuf,
        #[arg(long)]
        threshold: f64,
        #[arg(long, default_value_t = 32.0)]
        wavelength: f64,
        #[arg(long, default_value = "1,4,16,32", value_delimiter = ',')]
        lags: Vec<usize>,
    },
    /// 用独立种子的高 spp 参考图测量 Cornell Box 的渲染误差
    Bench(bench::Bench),
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Action::Covariance { first, second } => {
            let rows = covariance::analyze(covariance::paired_frames(&first, &second)?)?;
            println!(
                "frames,y_frame_variance,y_lag1_covariance,y_mean_pair_covariance,y_accum_variance"
            );
            for r in rows {
                println!(
                    "{},{},{},{},{}",
                    r.frames,
                    r.variance,
                    field(r.adjacent),
                    field(r.all_pairs),
                    r.accumulated
                );
            }
            Ok(())
        }
        Action::Noise {
            first,
            second,
            reference,
            threshold,
            wavelength,
            lags,
        } => {
            let report = noise::analyze(
                &Image::read(&reference)?,
                covariance::paired_frames(&first, &second)?,
                &noise::NoiseOptions {
                    threshold,
                    wavelength,
                    lags,
                },
            )?;
            println!(
                "lag,low_variance,low_accum_variance,low_rho,clipped_low_rho,event_count,event_ppm,event_mse_share,eligible_events,repeat_probability,independent_probability,neighbor_excess"
            );
            for l in report.lags {
                println!(
                    "{},{},{},{},{},{},{},{},{},{},{},{}",
                    l.lag,
                    report.low_variance,
                    report.low_accum_variance,
                    field(l.low_rho),
                    field(l.clipped_low_rho),
                    report.event_count,
                    report.event_ppm,
                    field(report.event_mse_share),
                    l.eligible_events,
                    field(l.repeat_probability),
                    field(l.independent_probability),
                    field(l.neighbor_excess)
                );
            }
            Ok(())
        }
        Action::Bench(bench) => bench.run(),
        Action::Analyze {
            reference,
            candidate,
            tile,
            tiles_csv,
        } => {
            let r = analysis::Analyzer::default().compare(
                &Image::read(&reference)?,
                &Image::read(&candidate)?,
                tile,
                false,
            )?;
            println!(
                "rgb_rmse={} rgb_bias={} y_bias={} y_dc_power={} y_low_power={}",
                r.mse.sqrt(),
                r.rgb_bias,
                r.y_bias,
                r.y_bias.powi(2),
                r.low_power()
            );
            for p in [95, 99, 100] {
                let t = r.percentile(p);
                println!(
                    "tile_p{p}_rmse={} x={} y={} y_bias={}",
                    t.rgb_mse.sqrt(),
                    t.x,
                    t.y,
                    t.y_bias
                );
            }
            println!("upper_cycles_per_pixel,bins,y_power");
            for b in &r.bands {
                println!("{},{},{}", b.upper, b.bins, b.power);
            }
            if let Some(path) = tiles_csv {
                analysis::write_tiles(&r, BufWriter::new(File::create_new(path)?))?;
            }
            Ok(())
        }
    }
}
