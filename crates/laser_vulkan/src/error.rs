pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[cfg(feature = "egui")]
    #[error(transparent)]
    Overlay(#[from] egui_ash_renderer::RendererError),
    #[cfg(all(windows, feature = "streamline"))]
    #[error(transparent)]
    Streamline(#[from] streamline::Error),
    #[error(transparent)]
    Exposure(#[from] drt::exposure::Error),
    #[error("Vulkan call failed ({0})")]
    Vulkan(#[from] ash::vk::Result),
    #[cfg(feature = "standalone")]
    #[error("failed to create presentation surface ({0})")]
    Surface(#[from] wgpu::CreateSurfaceError),
    #[error("I/O error ({0})")]
    Io(#[from] std::io::Error),
    #[error("Vulkan validation reported {0} errors")]
    Validation(usize),
    #[error("Vulkan HAL unavailable")]
    NoHal,
    #[error("--validate requires VK_LAYER_KHRONOS_validation (Vulkan SDK)")]
    NoLayer,
    #[error("expected a native Vulkan surface")]
    NoSurface,
    #[error(
        "requires a Vulkan 1.2 GPU with bufferDeviceAddress, accelerationStructure and rayTracingPipeline"
    )]
    NoDevice,
    #[error("--validate requires VK_EXT_debug_utils")]
    NoDebugUtils,
    #[error("swapchain does not support TRANSFER_DST")]
    NoTransfer,
    #[error("presentation requires an SRGB_NONLINEAR surface with RGBA8/BGRA8 UNORM")]
    NoSurfaceFormat,
    #[error("swapchain format does not support blit destination")]
    NoBlit,
    #[error("invalid ray tracing input: {0}")]
    InvalidInput(&'static str),
    #[error("no supported swapchain alpha mode")]
    NoAlpha,
    #[error("presentation swapchain requires a window")]
    MissingWindow,
    #[error("no compatible memory type ({0:?})")]
    MemoryType(ash::vk::MemoryPropertyFlags),
    #[error("GPU lacks required image format features ({0:?})")]
    ImageFormat(ash::vk::Format),
    #[error("write length {bytes} exceeds buffer capacity {capacity}")]
    BufferWrite { bytes: usize, capacity: u64 },
}
