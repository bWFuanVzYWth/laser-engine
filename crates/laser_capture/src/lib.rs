//! 供 HDR 分析使用的线性 RGB 图像，以及显示截图的 PNG 导出。
#![forbid(unsafe_code)]

use std::{
    fs,
    io::{BufReader, BufWriter},
    path::Path,
};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub struct Image {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<[f32; 3]>,
}

impl Image {
    /// 读取线性 EXR 或按 sRGB 解码的 PNG；忽略 alpha。
    pub fn read(path: &Path) -> Result<Self> {
        if extension_is(path, "png") {
            return Self::read_srgb_png(path);
        }
        if extension_is(path, "exr") {
            let image = exr::prelude::read_first_rgba_layer_from_file(
                path,
                |size, _| Self {
                    width: size.width(),
                    height: size.height(),
                    pixels: vec![[0.0; 3]; size.area()],
                },
                |image, pos, (r, g, b, _): (f32, f32, f32, f32)| {
                    image.pixels[pos.y() * image.width + pos.x()] = [r, g, b];
                },
            )?
            .layer_data
            .channel_data
            .pixels;
            image.validate()?;
            return Ok(image);
        }
        Err("Image input uses .exr or .png".into())
    }

    fn read_srgb_png(path: &Path) -> Result<Self> {
        let file = BufReader::new(fs::File::open(path)?);
        let mut decoder = png::Decoder::new(file);
        decoder.set_transformations(png::Transformations::EXPAND);
        let mut reader = decoder.read_info()?;
        let mut bytes = vec![0; reader.output_buffer_size().ok_or("PNG frame too large")?];
        let info = reader.next_frame(&mut bytes)?;
        let channels = info.color_type.samples();
        let wide = info.bit_depth == png::BitDepth::Sixteen;
        let stride = if wide { 2 } else { 1 };
        let pixels = bytes[..info.buffer_size()]
            .chunks_exact(channels * stride)
            .map(|px| {
                std::array::from_fn(|c| {
                    let offset = if channels < 3 { 0 } else { c * stride };
                    let encoded = if wide {
                        f32::from(u16::from_be_bytes([px[offset], px[offset + 1]])) / 65535.0
                    } else {
                        f32::from(px[offset]) / 255.0
                    };
                    if encoded <= 0.04045 {
                        encoded / 12.92
                    } else {
                        ((encoded + 0.055) / 1.055).powf(2.4)
                    }
                })
            })
            .collect();
        Ok(Self {
            width: info.width as usize,
            height: info.height as usize,
            pixels,
        })
    }

    /// 从紧密排列的 Vulkan RGBA32F 回读数据提取线性 RGB。
    pub fn from_rgba32f(width: usize, height: usize, bytes: &[u8]) -> Result<Self> {
        if width.checked_mul(height).and_then(|n| n.checked_mul(16)) != Some(bytes.len()) {
            return Err("RGBA32F buffer size does not match the extent".into());
        }
        let pixels = bytes
            .as_chunks::<16>()
            .0
            .iter()
            .map(|p| {
                let channels = p.as_chunks::<4>().0;
                std::array::from_fn(|i| f32::from_le_bytes(channels[i]))
            })
            .collect();
        let image = Self {
            width,
            height,
            pixels,
        };
        image.validate()?;
        Ok(image)
    }

    fn validate(&self) -> Result<()> {
        if self.width == 0
            || self.height == 0
            || self.width.checked_mul(self.height) != Some(self.pixels.len())
        {
            return Err("Invalid image extent".into());
        }
        if self.pixels.iter().flatten().any(|x| !x.is_finite()) {
            return Err("Non-finite HDR sample".into());
        }
        Ok(())
    }

    /// 以 EXR 保存线性 RGB 像素；显示编码后的 PNG 使用 [`write_png`]。
    pub fn write(&self, path: &Path) -> Result<()> {
        self.validate()?;
        if extension_is(path, "exr") {
            exr::prelude::write_rgb_file(path, self.width, self.height, |x, y| {
                let [r, g, b] = self.pixels[y * self.width + x];
                (r, g, b)
            })?;
        } else {
            return Err("HDR screenshots use .exr".into());
        }
        Ok(())
    }
}

/// 按 ASCII 大小写无关规则匹配文件扩展名。
pub fn extension_is(path: &Path, expected: &str) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case(expected))
}

/// 将显示编码后的 RGBA8 回读数据保存为不透明 sRGB 截图。
pub fn write_png(path: &Path, width: usize, height: usize, rgba: &[u8]) -> Result<()> {
    if width == 0
        || height == 0
        || width.checked_mul(height).and_then(|n| n.checked_mul(4)) != Some(rgba.len())
    {
        return Err("Invalid RGBA8 extent".into());
    }
    let (width, height) = (u32::try_from(width)?, u32::try_from(height)?);
    let mut encoder = png::Encoder::new(BufWriter::new(fs::File::create(path)?), width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    let mut writer = encoder.write_header()?;
    let rgb: Vec<u8> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|&[r, g, b, _]| [r, g, b])
        .collect();
    writer.write_image_data(&rgb)?;
    writer.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear_screenshots_preserve_f32_channels_and_orientation() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let rgba = [
            [-0.125_f32, 0.125_012_3, 1024.125, 1.0],
            [7.0, 8.0, 9.0, 0.0],
            [0.0, 0.0, 0.0, 0.5],
            [-1.5, -0.25, 10.0, 1.0],
            [1.0, 0.0, -0.25, 1.0],
            [3.0, 2.0, 1.0, 1.0],
        ];
        let bytes = rgba
            .iter()
            .flatten()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>();
        let image = Image::from_rgba32f(3, 2, &bytes)?;
        let expected = rgba.map(|[r, g, b, _]| [r, g, b]);
        for name in ["image.exr", "image.EXR"] {
            let path = dir.path().join(name);
            image.write(&path)?;
            let decoded = Image::read(&path)?;
            assert_eq!((decoded.width, decoded.height), (3, 2));
            assert_eq!(decoded.pixels, expected);
        }
        Ok(())
    }
}
