//! 引擎应用共用的窗口创建和原生事件循环。
#![forbid(unsafe_code)]

use std::sync::Arc;
pub use winit;
use winit::{
    application::ApplicationHandler,
    error::{EventLoopError, OsError},
    event_loop::{ActiveEventLoop, EventLoop},
    window::{Window, WindowAttributes},
};

/// 在活动事件循环上创建可共享的窗口。
pub fn create(
    event_loop: &ActiveEventLoop,
    attributes: WindowAttributes,
) -> Result<Arc<Window>, OsError> {
    event_loop.create_window(attributes).map(Arc::new)
}

/// 驱动应用的原生事件循环直到退出。
pub fn run(app: &mut impl ApplicationHandler) -> Result<(), EventLoopError> {
    EventLoop::new()?.run_app(app)
}
