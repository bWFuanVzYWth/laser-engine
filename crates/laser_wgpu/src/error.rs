pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("failed to create surface ({0})")]
    CreateSurface(#[source] wgpu::CreateSurfaceError),
    #[error("failed to recreate surface ({0})")]
    RecreateSurface(#[source] wgpu::CreateSurfaceError),
    #[error("failed to request GPU adapter ({0})")]
    RequestAdapter(#[from] wgpu::RequestAdapterError),
    #[error("failed to request GPU device ({0})")]
    RequestDevice(#[from] wgpu::RequestDeviceError),
    #[error("GPU adapter does not support the current surface")]
    UnsupportedSurface,
    #[error("failed to configure {width}x{height} surface ({source})")]
    ConfigureSurface {
        width: u32,
        height: u32,
        #[source]
        source: wgpu::Error,
    },
    #[error("invalid {stage} SPIR-V bytecode ({byte_len} bytes)")]
    InvalidShaderBinary {
        stage: &'static str,
        byte_len: usize,
    },
    #[error("failed to create or upload buffer ({0})")]
    UploadBuffer(#[source] wgpu::Error),
    #[error("failed to acquire surface texture ({0})")]
    AcquireSurfaceTexture(#[source] wgpu::Error),
    #[error("validation error while acquiring surface texture")]
    SurfaceTextureValidation,
}
