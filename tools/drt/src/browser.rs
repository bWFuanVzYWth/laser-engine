use anyhow::{Context, Result};
use image::DynamicImage;
use std::path::Path;
const THUMBNAIL_WIDTH: u32 = 144;
const THUMBNAIL_HEIGHT: u32 = 80;
/// 检查文件扩展名是否在解码器支持范围内。
pub fn is_supported_image(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "exr" | "hdr" | "png" | "jpg" | "jpeg" | "webp"
            )
        })
}

/// 生成仅用于浏览的 sRGB 缩略图。
pub fn load_thumbnail(path: &Path) -> Result<image::RgbaImage> {
    let image = image::ImageReader::open(path)
        .with_context(|| format!("cannot open {}", path.display()))?
        .with_guessed_format()
        .context("cannot infer thumbnail format")?
        .decode()
        .with_context(|| format!("cannot decode thumbnail {}", path.display()))?;
    let is_hdr = matches!(
        image,
        DynamicImage::ImageRgb32F(_) | DynamicImage::ImageRgba32F(_)
    );
    let thumbnail = image.thumbnail(THUMBNAIL_WIDTH, THUMBNAIL_HEIGHT);
    if is_hdr {
        hdr_thumbnail(thumbnail)
    } else {
        let rgba = thumbnail.to_rgba8();
        Ok(rgba)
    }
}

fn hdr_thumbnail(image: DynamicImage) -> Result<image::RgbaImage> {
    let rgba = image.to_rgba32f();
    let mut colors = Vec::with_capacity(rgba.width() as usize * rgba.height() as usize);
    let mut log_luminance = 0.0_f32;
    let mut measured = 0_u32;
    for pixel in rgba.pixels() {
        let rgb = ap0_to_rec709([pixel[0], pixel[1], pixel[2]]);
        let luminance = (0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]).max(1.0e-6);
        if luminance.is_finite() {
            log_luminance += luminance.ln();
            measured += 1;
        }
        colors.push((rgb, pixel[3]));
    }
    let average = if measured == 0 {
        0.18
    } else {
        (log_luminance / measured as f32).exp()
    };
    let exposure = (0.18 / average.max(1.0e-6)).clamp(1.0 / 1024.0, 1024.0);
    let mut bytes = Vec::with_capacity(colors.len() * 4);
    for (rgb, alpha) in colors {
        for channel in rgb {
            let mapped = (channel * exposure).max(0.0);
            let mapped = mapped / (1.0 + mapped);
            bytes.push((linear_to_srgb(mapped).clamp(0.0, 1.0) * 255.0).round() as u8);
        }
        bytes.push((alpha.clamp(0.0, 1.0) * 255.0).round() as u8);
    }
    image::RgbaImage::from_raw(rgba.width(), rgba.height(), bytes).context("invalid thumbnail")
}

fn ap0_to_rec709(rgb: [f32; 3]) -> [f32; 3] {
    [
        2.521_649 * rgb[0] - 1.136_888 * rgb[1] - 0.384_761 * rgb[2],
        -0.275_213 * rgb[0] + 1.369_705 * rgb[1] - 0.094_492 * rgb[2],
        -0.015_925 * rgb[0] - 0.147_806 * rgb[1] + 1.163_731 * rgb[2],
    ]
}

fn linear_to_srgb(value: f32) -> f32 {
    if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}

use crate::{gpu::RenderState, image_io, layout::Layout, model::Model, renderer::Renderer};
use std::{path::PathBuf, thread::JoinHandle};
type Request = (PathBuf, Option<usize>);

/// 单独解码大图和当前可见缩略图。连续切图只保留最后一个排队请求。
#[derive(Default)]
pub struct Loads {
    image: Option<(Request, JoinHandle<Result<image_io::LinearImage>>)>,
    pending: Option<Request>,
    small: Option<(usize, JoinHandle<Result<image::RgbaImage>>)>,
}
impl Loads {
    /// 丢弃未发布的解码任务，已启动的工作线程自行结束。
    pub fn cancel(&mut self) {
        self.image = None;
        self.pending = None;
    }
    /// 返回是否需要轮询解码结果。
    pub fn busy(&self) -> bool {
        self.image.is_some() || self.small.is_some()
    }
    /// 返回最后请求的文件序号。
    pub fn selection(&self) -> Option<usize> {
        self.pending
            .as_ref()
            .or_else(|| self.image.as_ref().map(|v| &v.0))
            .and_then(|v| v.1)
    }
    /// 请求解码源图，覆盖尚未开始的旧请求。
    pub fn request(&mut self, m: &mut Model, path: PathBuf, index: Option<usize>) {
        m.status = format!("Loading {}", crate::name(&path));
        m.error = false;
        if self.image.is_some() {
            self.pending = Some((path, index));
            return;
        }
        let p = path.clone();
        self.image = Some((
            (path, index),
            std::thread::spawn(move || image_io::load(&p)),
        ));
    }
    /// 只保留可见缩略图，并启动下一项缺失的解码。
    pub fn visible(&mut self, l: &Layout, m: &Model, r: &mut Renderer) {
        r.thumbs
            .retain(|(id, _)| l.thumbs.iter().any(|(i, _)| id == i));
        if self.small.is_some() {
            return;
        }
        if let Some(&(id, _)) = l
            .thumbs
            .iter()
            .find(|(id, _)| !r.thumbs.iter().any(|(i, _)| id == i))
        {
            let path = m.files[id].clone();
            self.small = Some((id, std::thread::spawn(move || load_thumbnail(&path))));
        }
    }
    /// 在窗口线程接收完成的结果，返回是否需要重绘。
    pub fn poll(&mut self, st: &RenderState, m: &mut Model, r: &mut Renderer) -> bool {
        let mut changed = false;
        if self.image.as_ref().is_some_and(|v| v.1.is_finished()) {
            let ((path, id), job) = self.image.take().unwrap();
            if let Some((p, i)) = self.pending.take() {
                self.request(m, p, i);
            } else {
                let result = job
                    .join()
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("image decoder failed")))
                    .and_then(|im| m.replace(crate::name(&path), im, id));
                match result {
                    Ok(()) => r.source_changed(&st.device, &m.gpu),
                    Err(e) => m.report(e),
                }
                changed = true;
            }
        }
        if self.small.as_ref().is_some_and(|v| v.1.is_finished()) {
            let (id, job) = self.small.take().unwrap();
            r.upload(st, id, job.join().ok().and_then(Result::ok));
            changed = true;
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_supported_extensions_case_insensitively() {
        assert!(is_supported_image(Path::new("frame.EXR")));
        assert!(is_supported_image(Path::new("frame.jpeg")));
        assert!(!is_supported_image(Path::new("notes.txt")));
    }
}
