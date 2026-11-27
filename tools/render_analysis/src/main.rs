//! 比较线性 HDR 渲染输出并运行 Cornell Box 等时间或等采样数基准。

mod analysis;
mod bench;
use laser_capture::Image;

use clap::{Parser, Subcommand};
use std::{fs::File, io::BufWriter, num::NonZeroUsize, path::PathBuf};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Parser)]
#[command(about = "线性 HDR 图像误差分析")]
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
    /// 用独立种子的高 spp 参考图测量 Cornell Box 的渲染误差
    Bench(bench::Bench),
}

fn main() -> Result<()> {
    match Cli::parse().command {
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
