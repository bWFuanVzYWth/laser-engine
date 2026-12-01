use crate::{Context, Error, ImageFormat};
/// 单层线性浮点图像与其视图，供同一设备上的渲染及后处理共享。
#[derive(Clone)]
pub struct Image {
    texture: wgpu::Texture,
    pub(crate) view: wgpu::TextureView,
}
impl Image {
    /// 为计算和宿主传输分配二维浮点图像。
    pub fn new(
        ctx: &Context,
        [width, height, depth]: [u32; 3],
        format: ImageFormat,
    ) -> Result<Self, Error> {
        if depth != 1 {
            return Err(Error::InvalidArgument("expected one image layer"));
        }
        let texture = ctx.checked(|| {
            ctx.device.create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::STORAGE_BINDING
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        })?;
        Self::from_texture(texture)
    }
    /// 接管宿主提供的单层、单 mip 线性浮点纹理。作为泛光输入时须有 TEXTURE_BINDING 用途。
    pub fn from_texture(texture: wgpu::Texture) -> Result<Self, Error> {
        if texture.dimension() != wgpu::TextureDimension::D2
            || texture.depth_or_array_layers() != 1
            || texture.mip_level_count() != 1
            || texture.sample_count() != 1
            || !matches!(
                texture.format(),
                ImageFormat::Rgba32Float | ImageFormat::Rgba16Float | ImageFormat::Rg32Float
            )
        {
            return Err(Error::InvalidArgument(
                "expected a single-level floating point 2D texture",
            ));
        }
        let view = texture.create_view(&Default::default());
        Ok(Self { texture, view })
    }
    /// 借用底层纹理，例如绑定给后续色调映射阶段。
    pub fn texture(&self) -> &wgpu::Texture {
        &self.texture
    }
    /// 返回像素尺寸和层数。
    pub fn extent(&self) -> [u32; 3] {
        [self.texture.width(), self.texture.height(), 1]
    }
    fn row_bytes(&self) -> u32 {
        self.texture.width() * self.texture.format().block_copy_size(None).unwrap()
    }
    /// 上传连续行，每个像素按纹理原生格式编码。
    pub fn upload(&self, ctx: &Context, bytes: &[u8]) -> Result<(), Error> {
        let row = self.row_bytes();
        if bytes.len() != row as usize * self.texture.height() as usize {
            return Err(Error::InvalidArgument("image upload length mismatch"));
        }
        ctx.checked(|| {
            ctx.queue.write_texture(
                self.texture.as_image_copy(),
                bytes,
                wgpu::TexelCopyBufferLayout {
                    bytes_per_row: Some(row),
                    ..Default::default()
                },
                self.texture.size(),
            )
        })
    }
    /// 等待复制完成并返回紧密排列的像素字节。
    pub fn download(&self, ctx: &Context) -> Result<Vec<u8>, Error> {
        let row = self.row_bytes();
        let stride = row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let target = ctx.readback(u64::from(stride) * u64::from(self.texture.height()))?;
        let mut commands = ctx.encoder();
        commands.copy_texture_to_buffer(
            self.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &target,
                layout: wgpu::TexelCopyBufferLayout {
                    bytes_per_row: Some(stride),
                    ..Default::default()
                },
            },
            self.texture.size(),
        );
        ctx.queue.submit([commands.finish()]);
        let mut data = ctx.map(&target)?;
        if stride != row {
            for y in 1..self.texture.height() as usize {
                let from = y * stride as usize;
                data.copy_within(from..from + row as usize, y * row as usize);
            }
            data.truncate(row as usize * self.texture.height() as usize);
        }
        Ok(data)
    }
}
