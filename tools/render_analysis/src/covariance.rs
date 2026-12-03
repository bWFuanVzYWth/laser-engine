use crate::Result;
use laser_capture::{Image, extension_is};
use std::{
    fs,
    path::{Path, PathBuf},
};

fn sequence(dir: &Path) -> Result<Vec<(u64, PathBuf)>> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if ["exr", "pfm", "png"]
            .iter()
            .any(|ext| extension_is(&path, ext))
        {
            let index = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| s.parse::<u64>().ok())
                .ok_or_else(|| format!("expected numeric frame name: {}", path.display()))?;
            paths.push((index, path));
        }
    }
    paths.sort_unstable_by_key(|(index, _)| *index);
    if paths.len() < 2
        || paths
            .windows(2)
            .any(|w| w[0].0.checked_add(1) != Some(w[1].0))
    {
        return Err(format!("expected consecutive, unique frames in {}", dir.display()).into());
    }
    Ok(paths)
}

/// 按连续编号对齐两个目录，返回惰性图像读取器；读取错误交给调用方。
pub fn paired_frames(
    first: &Path,
    second: &Path,
) -> Result<impl ExactSizeIterator<Item = Result<(Image, Image)>> + use<>> {
    if first.canonicalize()? == second.canonicalize()? {
        return Err("independent runs require distinct directories".into());
    }
    let a = sequence(first)?;
    let b = sequence(second)?;
    if a.iter().map(|f| f.0).ne(b.iter().map(|f| f.0)) {
        return Err("frame indices differ between runs".into());
    }
    Ok(a.into_iter()
        .zip(b)
        .map(|((_, a), (_, b))| Ok((Image::read(&a)?, Image::read(&b)?))))
}

pub struct Covariance {
    pub frames: usize,
    pub variance: f64,
    pub adjacent: Option<f64>,
    pub all_pairs: Option<f64>,
    pub accumulated: f64,
}

/// 从同配置、独立种子的图像对估计每个前缀的时间协方差。
pub fn analyze(
    frames: impl IntoIterator<Item = Result<(Image, Image)>>,
) -> Result<Vec<Covariance>> {
    let mut result = Vec::new();
    let mut extent = None;
    let mut sums = Vec::new();
    let mut previous = Vec::new();
    let mut squares = 0.0;
    let mut adjacent = 0.0;
    for (i, pair) in frames.into_iter().enumerate() {
        let (left, right) = pair?;
        crate::validate(&left)?;
        crate::validate(&right)?;
        let size = (left.width, left.height);
        if (right.width, right.height) != size || *extent.get_or_insert(size) != size {
            return Err(format!("image extent mismatch at frame {}", i).into());
        }
        let pixels = left.pixels.len();
        if i == 0 {
            sums.resize(pixels, 0.0);
            previous.resize(pixels, 0.0);
        }
        let mut summed_squares = 0.0;
        for (p, (a, b)) in left.pixels.iter().zip(&right.pixels).enumerate() {
            let [r, g, b] = std::array::from_fn(|c| f64::from(a[c]) - f64::from(b[c]));
            let d = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            sums[p] += d;
            summed_squares += sums[p] * sums[p];
            squares += d * d;
            adjacent += d * previous[p];
            previous[p] = d;
        }
        let n = (i + 1) as f64;
        // 独立重复的差分二阶矩为单次运行协方差的两倍。
        let scale = 0.5 / pixels as f64;
        let single = scale * squares / n;
        let mean = scale * summed_squares / (n * n);
        result.push(Covariance {
            frames: i + 1,
            variance: single,
            adjacent: (i > 0).then(|| scale * adjacent / (n - 1.0)),
            all_pairs: (i > 0).then(|| scale * (summed_squares - squares) / (n * (n - 1.0))),
            accumulated: mean,
        });
    }
    if result.is_empty() {
        return Err("empty frame sequence".into());
    }
    Ok(result)
}
