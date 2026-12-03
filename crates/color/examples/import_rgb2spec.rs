//! 将固定版本 rgb2spec_opt 的 SPEC 文件打包成 color 使用的系数，并生成 CIE D65 样本。
use std::{error::Error, path::PathBuf};
fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args_os().skip(1);
    let input = PathBuf::from(args.next().ok_or("expected input SPEC file")?);
    let output = PathBuf::from(args.next().ok_or("expected output directory")?);
    if args.next().is_some() {
        return Err("expected exactly two arguments".into());
    }
    let data = std::fs::read(input)?;
    if data.get(..8) != Some(b"SPEC\x40\0\0\0") {
        return Err("expected little-endian SPEC resolution 64".into());
    }
    let coefficients = data
        .get(264..264 + 9_437_184)
        .ok_or("SPEC coefficient payload truncated")?;
    if coefficients
        .as_chunks::<4>()
        .0
        .iter()
        .any(|v| !f32::from_le_bytes(*v).is_finite())
    {
        return Err("nonfinite SPEC coefficient".into());
    }
    let mut y = 0.;
    let mut dy = 0.;
    for i in 0..=470 {
        let [_, response, _, d65] = color::spectrum::cie_sample(360. + i as f64);
        let w = if i == 0 || i == 470 { 0.5 } else { 1. };
        y += w * response;
        dy += w * response * d65;
    }
    let d65 = (0..48)
        .flat_map(|i| {
            ((color::spectrum::cie_sample(360. + 10. * i as f64)[3] / (dy / y)) as f32)
                .to_le_bytes()
        })
        .collect::<Vec<_>>();
    if output.exists() && (!output.is_dir() || std::fs::read_dir(&output)?.next().is_some()) {
        return Err("output directory must be new or empty".into());
    }
    std::fs::create_dir_all(&output)?;
    // 生成器只创建新文件，不覆盖已冻结的资源。
    use std::io::Write;
    for (name, bytes) in [
        ("rec2020.f32le", coefficients),
        ("d65_normalized.f32le", d65.as_slice()),
    ] {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(output.join(name))?
            .write_all(bytes)?;
    }
    Ok(())
}
