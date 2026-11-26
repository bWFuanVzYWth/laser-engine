pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("创建事件循环失败（{0}）")]
    CreateEventLoop(#[source] winit::error::EventLoopError),
    #[error("运行事件循环失败（{0}）")]
    RunEventLoop(#[source] winit::error::EventLoopError),
    #[error("创建窗口失败（{0}）")]
    CreateWindow(#[source] winit::error::OsError),
    #[error("创建 surface 失败（{0}）")]
    CreateSurface(#[source] wgpu::CreateSurfaceError),
    #[error("重新创建 surface 失败（{0}）")]
    RecreateSurface(#[source] wgpu::CreateSurfaceError),
    #[error("请求 GPU 适配器失败（{0}）")]
    RequestAdapter(#[from] wgpu::RequestAdapterError),
    #[error("请求 GPU 设备失败（{0}）")]
    RequestDevice(#[from] wgpu::RequestDeviceError),
    #[error("GPU 适配器不支持当前 surface")]
    UnsupportedSurface,
    #[error("配置 {width}×{height} 的 surface 失败（{source}）")]
    ConfigureSurface {
        width: u32,
        height: u32,
        #[source]
        source: wgpu::Error,
    },
    #[error("{stage} SPIR-V 字节码无效（{byte_len} 字节）")]
    InvalidShaderBinary {
        stage: &'static str,
        byte_len: usize,
    },
    #[error("创建着色器或渲染管线失败（{0}）")]
    CreatePipeline(#[source] wgpu::Error),
    #[error("创建或上传几何缓冲区失败（{0}）")]
    CreateGeometryBuffers(#[source] wgpu::Error),
    #[error("获取 surface texture 失败（{0}）")]
    AcquireSurfaceTexture(#[source] wgpu::Error),
    #[error("获取 surface texture 时发生验证错误")]
    SurfaceTextureValidation,
    #[error("渲染或呈现帧失败（{0}）")]
    RenderFrame(#[source] wgpu::Error),
}
