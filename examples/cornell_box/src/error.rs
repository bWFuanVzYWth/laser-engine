pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Vulkan 调用失败（{0}）")]
    Vulkan(#[from] ash::vk::Result),
    #[error("创建呈现表面失败（{0}）")]
    Surface(#[from] wgpu::CreateSurfaceError),
    #[error("窗口系统错误（{0}）")]
    Window(#[from] winit::error::OsError),
    #[error("事件循环错误（{0}）")]
    EventLoop(#[from] winit::error::EventLoopError),
    #[error("读写失败（{0}）")]
    Io(#[from] std::io::Error),
    #[error("Vulkan 验证发现 {0} 个错误")]
    Validation(usize),
    #[error("Vulkan HAL 不可用")]
    NoHal,
    #[error("--validate 需要安装 VK_LAYER_KHRONOS_validation（Vulkan SDK）")]
    NoLayer,
    #[error("需要原生 Vulkan surface")]
    NoSurface,
    #[error(
        "需要 Vulkan 1.2 + bufferDeviceAddress + accelerationStructure + rayTracingPipeline 的 GPU"
    )]
    NoDevice,
    #[error("--validate 需要 VK_EXT_debug_utils")]
    NoDebugUtils,
    #[error("swapchain 不支持 TRANSFER_DST")]
    NoTransfer,
    #[error("本参考需要 SRGB_NONLINEAR + RGBA8/BGRA8 UNORM surface")]
    NoSurfaceFormat,
    #[error("swapchain 格式不支持 blit destination")]
    NoBlit,
    #[error("64 位 spp 已用完")]
    SampleOverflow,
    #[error("HDR 出现 NaN/Inf/负辐射值")]
    InvalidRadiance,
    #[error("HDR 全黑，请检查场景/管线绑定")]
    BlackImage,
    #[error("交换链没有可用的透明度模式")]
    NoAlpha,
    #[error("呈现交换链缺少窗口")]
    MissingWindow,
    #[error("找不到内存类型（{0:?}）")]
    MemoryType(ash::vk::MemoryPropertyFlags),
    #[error("GPU 不支持所需图像格式功能（{0:?}）")]
    ImageFormat(ash::vk::Format),
    #[error("写入长度 {bytes} 超过缓冲区容量 {capacity}")]
    BufferWrite { bytes: usize, capacity: u64 },
}
