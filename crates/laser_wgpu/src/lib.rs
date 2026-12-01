//! 封装 wgpu 设备、呈现表面生命周期和缓冲区上传。
#![forbid(unsafe_code)]

mod error;
pub use error::{Error, Result};

use wgpu::ErrorFilter::{OutOfMemory, Validation};
use wgpu::util::{BufferInitDescriptor, DeviceExt};
use winit::{dpi::PhysicalSize, window::Window};

type Surface<'a> = wgpu::Surface<'a>;
self_cell::self_cell! {
    struct WindowSurface {
        owner: Window,
        #[covariant]
        dependent: Surface,
    }
}
pub struct SurfaceContext {
    pub queue: wgpu::Queue,
    instance: wgpu::Instance,
    pub device: wgpu::Device,
    surface: WindowSurface,
    config: wgpu::SurfaceConfiguration,
}
impl SurfaceContext {
    /// 为窗口选择适配器、请求设备并配置呈现表面。
    pub async fn new(window: Window) -> Result<Self> {
        let limits = if cfg!(target_arch = "wasm32") {
            wgpu::Limits::downlevel_webgl2_defaults()
        } else {
            wgpu::Limits::default()
        };
        Self::with_device_options(
            window,
            wgpu::Backends::all(),
            wgpu::Features::empty(),
            limits,
        )
        .await
    }

    /// 为窗口请求指定后端、设备特性和上限。原生泛光使用 Vulkan 和计算模块声明的设备特性。
    pub async fn with_device_options(
        window: Window,
        backends: wgpu::Backends,
        required_features: wgpu::Features,
        required_limits: wgpu::Limits,
    ) -> Result<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let owned = WindowSurface::try_new(window, |w| instance.create_surface(w))
            .map_err(Error::CreateSurface)?;
        let surface = owned.borrow_dependent();
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::default(),
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            })
            .await?;
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                required_features,
                required_limits,
                experimental_features: wgpu::ExperimentalFeatures::disabled(),
                label: None,
                memory_hints: wgpu::MemoryHints::Performance,
                trace: wgpu::Trace::Off,
            })
            .await?;

        let size = owned.borrow_owner().inner_size();

        let mut config = surface
            .get_default_config(&adapter, size.width, size.height)
            .ok_or(Error::UnsupportedSurface)?;
        if let Some(format) = surface
            .get_capabilities(&adapter)
            .formats
            .into_iter()
            .find(|format| format.is_srgb())
        {
            config.format = format;
        }
        if size.width != 0 && size.height != 0 {
            configure_surface(&surface, &device, &config).await?;
        }

        Ok(Self {
            queue,
            instance,
            device,
            surface: owned,
            config,
        })
    }

    /// 返回当前呈现表面使用的纹理格式。
    pub fn format(&self) -> wgpu::TextureFormat {
        self.config.format
    }
    /// 借用与呈现表面关联的窗口。
    pub fn window(&self) -> &Window {
        self.surface.borrow_owner()
    }

    /// 仅在窗口尺寸非零时请求下一次重绘。
    pub fn request_redraw(&self) {
        if self.config.width != 0 && self.config.height != 0 {
            self.window().request_redraw();
        }
    }

    /// 按新窗口尺寸更新表面配置。
    pub async fn resize(&mut self, size: PhysicalSize<u32>) -> Result<()> {
        if (size.width, size.height) == (self.config.width, self.config.height) {
            return Ok(());
        }
        let config = wgpu::SurfaceConfiguration {
            width: size.width,
            height: size.height,
            ..self.config.clone()
        };
        if size.width != 0 && size.height != 0 {
            configure_surface(self.surface.borrow_dependent(), &self.device, &config).await?;
        }
        self.config = config;
        Ok(())
    }

    /// 将当前配置重新应用到呈现表面。
    pub async fn reconfigure(&self) -> Result<()> {
        configure_surface(self.surface.borrow_dependent(), &self.device, &self.config).await
    }

    /// 返回值中的布尔标记表示当前帧仍可呈现，但呈现后需重新配置表面。
    pub async fn acquire(&mut self) -> Result<Option<(wgpu::SurfaceTexture, bool)>> {
        if self.config.width == 0 || self.config.height == 0 {
            return Ok(None);
        }
        match acquire_surface_texture(self.surface.borrow_dependent(), &self.device).await? {
            wgpu::CurrentSurfaceTexture::Success(frame) => return Ok(Some((frame, false))),
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => return Ok(Some((frame, true))),
            wgpu::CurrentSurfaceTexture::Outdated => {}
            wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.with_dependent_mut(|window, surface| {
                    *surface = self
                        .instance
                        .create_surface(window)
                        .map_err(Error::RecreateSurface)?;
                    Ok::<_, Error>(())
                })?;
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                return Ok(None);
            }
            wgpu::CurrentSurfaceTexture::Validation => return Err(Error::SurfaceTextureValidation),
        }
        self.reconfigure().await?;
        Ok(None)
    }
}

async fn acquire_surface_texture(
    surface: &wgpu::Surface<'_>,
    device: &wgpu::Device,
) -> Result<wgpu::CurrentSurfaceTexture> {
    let memory = device.push_error_scope(OutOfMemory);
    let validation = device.push_error_scope(Validation);
    let texture = surface.get_current_texture();
    let validation = validation.pop();
    let memory = memory.pop();
    match memory.await.or(validation.await) {
        Some(source) => Err(Error::AcquireSurfaceTexture(source)),
        None => Ok(texture),
    }
}

async fn configure_surface(
    surface: &wgpu::Surface<'_>,
    device: &wgpu::Device,
    config: &wgpu::SurfaceConfiguration,
) -> Result<()> {
    let memory = device.push_error_scope(OutOfMemory);
    let validation = device.push_error_scope(Validation);
    surface.configure(device, config);
    let validation = validation.pop();
    let memory = memory.pop();
    match memory.await.or(validation.await) {
        Some(source) => Err(Error::ConfigureSurface {
            width: config.width,
            height: config.height,
            source,
        }),
        None => Ok(()),
    }
}

/// 校验 SPIR-V 字节并构造 wgpu 着色器源。
pub fn spirv_source(
    stage: &'static str,
    bytes: &'static [u8],
) -> Result<wgpu::ShaderSource<'static>> {
    let (words, remainder) = bytes.as_chunks::<4>();
    let has_magic = matches!(words.first(), Some([3, 2, 0x23, 7] | [7, 0x23, 2, 3]));
    if words.len() < 5 || !remainder.is_empty() || !has_magic {
        return Err(Error::InvalidShaderBinary {
            stage,
            byte_len: bytes.len(),
        });
    }
    Ok(wgpu::util::make_spirv(bytes))
}

/// 创建指定用途的 GPU 缓冲区并以上传数据初始化。
pub async fn upload_buffer(
    device: &wgpu::Device,
    label: &str,
    usage: wgpu::BufferUsages,
    data: &[u8],
) -> Result<wgpu::Buffer> {
    let memory = device.push_error_scope(OutOfMemory);
    let validation = device.push_error_scope(Validation);
    let buffer = device.create_buffer_init(&BufferInitDescriptor {
        label: Some(label),
        contents: data,
        usage: usage | wgpu::BufferUsages::COPY_DST,
    });
    let validation = validation.pop();
    let memory = memory.pop();
    match memory.await.or(validation.await) {
        Some(source) => Err(Error::UploadBuffer(source)),
        None => Ok(buffer),
    }
}
