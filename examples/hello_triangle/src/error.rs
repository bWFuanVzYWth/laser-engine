pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("event loop failed ({0})")]
    RunEventLoop(#[source] laser_window::winit::error::EventLoopError),
    #[error("failed to create window ({0})")]
    CreateWindow(#[source] laser_window::winit::error::OsError),
    #[error(transparent)]
    Context(#[from] laser_wgpu::Error),
    #[error("failed to create shader or render pipeline ({0})")]
    CreatePipeline(#[source] wgpu::Error),
    #[error("failed to render or present frame ({0})")]
    RenderFrame(#[source] wgpu::Error),
}
