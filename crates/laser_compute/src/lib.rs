//! wgpu 计算设备、线性浮点图像及预绑定的计算序列。视图持有逐帧所需的资源。
mod image;
mod pipeline;
pub use image::Image;
pub use pipeline::{
    Binding, Bindings, ComputePipeline, DeviceBuffer, Dispatch, ImagePasses, Shader,
};
use wgpu::util::DeviceExt;
pub use wgpu::{self, CommandEncoder, TextureFormat as ImageFormat};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    InvalidArgument(&'static str),
    #[error("{0}")]
    Unsupported(&'static str),
    #[error(transparent)]
    Adapter(#[from] wgpu::RequestAdapterError),
    #[error(transparent)]
    Device(#[from] wgpu::RequestDeviceError),
    #[error(transparent)]
    Wgpu(#[from] wgpu::Error),
    #[error(transparent)]
    Poll(#[from] wgpu::PollError),
    #[error(transparent)]
    Map(#[from] wgpu::BufferAsyncError),
    #[error(transparent)]
    Range(#[from] wgpu::MapRangeError),
    #[error(transparent)]
    Allocation(#[from] std::collections::TryReserveError),
}

/// 设备及同设备队列。可直接使用渲染宿主的设备、队列和命令编码器。
pub struct Context {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
}
impl Context {
    /// 创建无窗口 Vulkan 设备，并返回所选适配器的信息。
    pub async fn headless(extra: wgpu::Features) -> Result<(Self, wgpu::AdapterInfo), Error> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                ..Default::default()
            })
            .await?;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                required_features: Self::FEATURES | extra,
                required_limits: adapter.limits(),
                ..Default::default()
            })
            .await?;
        Ok((Self { device, queue }, adapter.get_info()))
    }
    /// 宿主须选择 Vulkan，并在请求设备时启用原生 SPIR-V 与可读写浮点存储纹理。
    pub const FEATURES: wgpu::Features = wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES
        .union(wgpu::Features::PASSTHROUGH_SHADERS);
    /// 最多可用的一维工作组线程数。
    pub fn max_compute_group_width(&self) -> u32 {
        let limits = self.device.limits();
        limits
            .max_compute_workgroup_size_x
            .min(limits.max_compute_invocations_per_workgroup)
    }
    /// 二维图像每轴的设备上限。
    pub fn max_image_dimension_2d(&self) -> u32 {
        self.device.limits().max_texture_dimension_2d
    }
    /// 单个存储缓冲的绑定上限。
    pub fn max_storage_buffer_range(&self) -> u64 {
        self.device.limits().max_storage_buffer_binding_size
    }
    /// 创建供本设备录制的命令编码器。
    pub fn encoder(&self) -> CommandEncoder {
        self.device.create_command_encoder(&Default::default())
    }
    /// 提交并等待这批命令完成。
    pub fn submit_and_wait(&self, encoder: CommandEncoder) -> Result<(), Error> {
        let index = self.queue.submit([encoder.finish()]);
        self.device.poll(wgpu::PollType::Wait {
            submission_index: Some(index),
            timeout: None,
        })?;
        Ok(())
    }
    /// 上传不变的计算参数或空间核。
    pub fn upload(&self, bytes: &[u8]) -> Result<wgpu::Buffer, Error> {
        self.checked(|| {
            self.device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: None,
                    contents: bytes,
                    usage: wgpu::BufferUsages::STORAGE,
                })
        })
    }
    /// 分配可由计算管线写入的间接命令表。每条命令为三个 u32，独立于其他着色器绑定。
    pub fn indirect(&self, count: u32) -> Result<laser_gpu::Buffer<[u32; 3], DeviceBuffer>, Error> {
        if count == 0 {
            return Err(Error::InvalidArgument("empty indirect command table"));
        }
        let raw = self.checked(|| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: u64::from(count) * 12,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::INDIRECT,
                mapped_at_creation: false,
            })
        })?;
        laser_gpu::Buffer::new(DeviceBuffer(raw), count)
            .map_err(|_| Error::InvalidArgument("short indirect buffer"))
    }

    /// 分配计算工作缓冲。
    pub fn storage(&self, size: u64) -> Result<wgpu::Buffer, Error> {
        self.checked(|| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size,
                usage: wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_DST
                    | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            })
        })
    }
    /// 将整个源缓冲复制回 CPU。源须包含 COPY_SRC 用途。
    pub fn download(&self, buffer: &wgpu::Buffer) -> Result<Vec<u8>, Error> {
        let target = self.readback(buffer.size())?;
        let mut commands = self.encoder();
        commands.copy_buffer_to_buffer(buffer, 0, &target, 0, buffer.size());
        self.queue.submit([commands.finish()]);
        self.map(&target)
    }
    fn readback(&self, size: u64) -> Result<wgpu::Buffer, Error> {
        self.checked(|| {
            self.device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            })
        })
    }
    fn map(&self, buffer: &wgpu::Buffer) -> Result<Vec<u8>, Error> {
        let (tx, rx) = std::sync::mpsc::channel();
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = tx.send(result);
            });
        self.device.poll(wgpu::PollType::wait_indefinitely())?;
        rx.recv()
            .map_err(|_| Error::InvalidArgument("map callback dropped"))??;
        let bytes = buffer.slice(..).get_mapped_range()?.to_vec();
        buffer.unmap();
        Ok(bytes)
    }
    /// 在本设备的验证和显存错误作用域内创建资源，返回驱动报告的错误。
    pub fn checked<T>(&self, f: impl FnOnce() -> T) -> Result<T, Error> {
        let oom = self.device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = self.device.push_error_scope(wgpu::ErrorFilter::Validation);
        let value = f();
        let validation = pollster::block_on(validation.pop());
        let oom = pollster::block_on(oom.pop());
        match validation.or(oom) {
            Some(e) => Err(e.into()),
            None => Ok(value),
        }
    }
}
