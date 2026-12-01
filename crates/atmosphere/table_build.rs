use std::{error::Error, fs, path::Path};

/// 将每行一个四通道采样的十进制表打包为 GPU 使用的小端格式。
pub fn pack(
    name: &str,
    width: usize,
    height: usize,
    bits: usize,
    out: &Path,
) -> Result<(), Box<dyn Error>> {
    let path = format!("data/{name}.txt");
    println!("cargo:rerun-if-changed={path}");
    let text = fs::read_to_string(&path)?;
    let mut rows = text.lines();
    if rows.next() != Some(&format!("# {width} {height} RGBA{bits}F")) {
        return Err(format!("{path}: invalid table header").into());
    }
    let mut bytes = Vec::with_capacity(width * height * 4 * bits / 8);
    for (y, row) in rows.enumerate() {
        let mut columns = row.split_ascii_whitespace();
        let invalid = || format!("{path}: invalid sample on line {}", y + 2);
        for _ in 0..4 {
            let v: f32 = columns
                .next()
                .ok_or_else(invalid)?
                .parse()
                .map_err(|_| invalid())?;
            if !v.is_finite() {
                return Err(invalid().into());
            }
            if bits == 16 {
                let v = half::f16::from_f32(v);
                if !v.is_finite() {
                    return Err(invalid().into());
                }
                bytes.extend(v.to_le_bytes());
            } else {
                bytes.extend(v.to_le_bytes());
            }
        }
        if columns.next().is_some() {
            return Err(invalid().into());
        }
    }
    if bytes.len() != width * height * 4 * bits / 8 {
        return Err(format!("{path}: invalid row count").into());
    }
    fs::write(out.join(format!("{name}.le")), bytes)?;
    Ok(())
}
