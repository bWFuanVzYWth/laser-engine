//! RGB 光谱重建纹理的显式设备资源所有者。
use crate::rgb_spectrum::{TEXTURE_EXTENT, d65_texture_bytes, texture_texels};

/// 每设备由调用方创建并保活一份；不含全局 cache，上传由 queue 排序。
/// GPU 命令仍在途时不得显式销毁纹理；通过借用访问 view/sampler。
pub struct GpuRgbSpectrum {
    _coefficients: wgpu::Texture,
    _d65: wgpu::Texture,
    coefficients_view: wgpu::TextureView,
    d65_view: wgpu::TextureView,
    sampler: wgpu::Sampler,
}
impl GpuRgbSpectrum {
    /// 上传原精度系数和 D65；设备须启用 FLOAT32_FILTERABLE，支持 192x64x64 的 3D 纹理。
    /// 返回前不等待 GPU；同一 queue 的后续命令可直接读取。
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Result<Self, &'static str> {
        if !device
            .features()
            .contains(wgpu::Features::FLOAT32_FILTERABLE)
        {
            return Err("RGB spectrum requires FLOAT32_FILTERABLE");
        }
        if device.limits().max_texture_dimension_3d < TEXTURE_EXTENT[0] {
            return Err("RGB spectrum texture extent exceeds device limit");
        }
        let [width, height, depth] = TEXTURE_EXTENT;
        let coefficients = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Rec2020 spectrum coefficients"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: depth,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::Rgba32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let texels = texture_texels();
        let bytes = texels
            .iter()
            .flatten()
            .flat_map(|v| v.to_le_bytes())
            .collect::<Vec<_>>();
        queue.write_texture(
            coefficients.as_image_copy(),
            &bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width * 16),
                rows_per_image: Some(height),
            },
            coefficients.size(),
        );
        let d65 = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Normalized D65 spectrum"),
            size: wgpu::Extent3d {
                width: 48,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            d65.as_image_copy(),
            d65_texture_bytes(),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(48 * 4),
                rows_per_image: Some(1),
            },
            d65.size(),
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("RGB spectrum linear clamp LOD0"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });
        let coefficients_view = coefficients.create_view(&Default::default());
        let d65_view = d65.create_view(&Default::default());
        Ok(Self {
            _coefficients: coefficients,
            _d65: d65,
            coefficients_view,
            d65_view,
            sampler,
        })
    }
    /// 借用 3D 系数图集的默认 view。
    pub fn coefficients_view(&self) -> &wgpu::TextureView {
        &self.coefficients_view
    }
    /// 借用 48x1 D65 的默认 2D view。
    pub fn d65_view(&self) -> &wgpu::TextureView {
        &self.d65_view
    }
    /// 借用 normalized linear clamp sampler。
    pub fn sampler(&self) -> &wgpu::Sampler {
        &self.sampler
    }
}
