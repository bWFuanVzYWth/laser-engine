use crate::Result;
use std::{fs, path::Path};

pub struct Image {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<[f32; 3]>,
}

impl Image {
    pub fn read(path: &Path) -> Result<Self> {
        let bytes = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        Self::decode(&bytes).map_err(|e| format!("{}: {e}", path.display()).into())
    }

    fn decode(mut bytes: &[u8]) -> Result<Self> {
        fn line<'a>(bytes: &mut &'a [u8]) -> Result<&'a str> {
            loop {
                let end = bytes
                    .iter()
                    .position(|&b| b == b'\n')
                    .ok_or("PFM 文件头不完整")?;
                let line = std::str::from_utf8(&bytes[..end])?.trim();
                *bytes = &bytes[end + 1..];
                if !line.is_empty() && !line.starts_with('#') {
                    return Ok(line);
                }
            }
        }
        if line(&mut bytes)? != "PF" {
            return Err("需要线性 RGB PFM".into());
        }
        let mut size = line(&mut bytes)?.split_whitespace();
        let width: usize = size.next().ok_or("缺少宽度")?.parse()?;
        let height: usize = size.next().ok_or("缺少高度")?.parse()?;
        let scale: f32 = line(&mut bytes)?.parse()?;
        if size.next().is_some() || width == 0 || height == 0 || !scale.is_finite() || scale == 0.0
        {
            return Err("PFM 尺寸或比例无效".into());
        }
        if width.checked_mul(height).and_then(|n| n.checked_mul(12)) != Some(bytes.len()) {
            return Err("PFM 数据长度与尺寸不符".into());
        }
        let mut pixels = Vec::with_capacity(width * height);
        // PFM 从底行开始，报告坐标以左上角为原点。
        for row in bytes.chunks_exact(width * 12).rev() {
            for pixel in row.chunks_exact(12) {
                let mut rgb = [0.0; 3];
                for (value, raw) in rgb.iter_mut().zip(pixel.chunks_exact(4)) {
                    let word = raw.try_into()?;
                    *value = scale.abs()
                        * if scale < 0.0 {
                            f32::from_le_bytes(word)
                        } else {
                            f32::from_be_bytes(word)
                        };
                    if !value.is_finite() {
                        return Err("PFM 含非有限像素".into());
                    }
                }
                pixels.push(rgb);
            }
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }
}
