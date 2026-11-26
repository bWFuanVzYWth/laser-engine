//! 演示窗口中的三角形绘制，涵盖设备初始化、窗口事件和帧呈现。

use std::sync::Arc;

use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop},
    window::{Window, WindowId},
};

mod error;
mod renderer;

use error::{Error, Result};
use renderer::{TriangleRenderer, Vertex};

enum App {
    WaitingForResume,
    Running(TriangleRenderer),
    Exited,
    Failed(Error),
}

impl App {
    fn create_renderer(event_loop: &ActiveEventLoop) -> Result<TriangleRenderer> {
        // 待办：确认默认窗口尺寸。
        let attributes = Window::default_attributes()
            .with_title("wgpu + Slang triangle")
            .with_inner_size(LogicalSize::new(720.0, 480.0));

        let window = Arc::new(
            event_loop
                .create_window(attributes)
                .map_err(Error::CreateWindow)?,
        );

        let vertices = [
            Vertex {
                position: [-0.6, 0.6],
                color: [1.0, 0.0, 0.0, 1.0],
            },
            Vertex {
                position: [0.6, 0.6],
                color: [0.0, 1.0, 0.0, 1.0],
            },
            Vertex {
                position: [0.0, -0.6],
                color: [0.0, 0.0, 1.0, 1.0],
            },
        ];

        let indices: [u32; 3] = [0, 1, 2];

        pollster::block_on(TriangleRenderer::new(window, &vertices, &indices))
    }

    fn exit_with_error(&mut self, event_loop: &ActiveEventLoop, error: Error) {
        *self = Self::Failed(error);
        event_loop.exit();
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if !matches!(self, Self::WaitingForResume) {
            return;
        }

        match Self::create_renderer(event_loop) {
            Ok(renderer) => {
                renderer.request_redraw();
                *self = Self::Running(renderer);
            }
            Err(error) => self.exit_with_error(event_loop, error),
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        let Self::Running(renderer) = self else {
            return;
        };

        if renderer.window().id() != window_id {
            return;
        }

        let result = match event {
            WindowEvent::CloseRequested => {
                event_loop.exit();
                return;
            }
            WindowEvent::Resized(size) => pollster::block_on(renderer.resize(size)),
            WindowEvent::RedrawRequested => pollster::block_on(renderer.render()),
            _ => return,
        };

        match result {
            Ok(()) => renderer.request_redraw(),
            Err(error) => self.exit_with_error(event_loop, error),
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        // 在事件循环结束前释放渲染器。
        if !matches!(self, Self::Failed(_)) {
            *self = Self::Exited;
        }
    }
}

fn main() -> Result<()> {
    let event_loop = EventLoop::new().map_err(Error::CreateEventLoop)?;
    let mut app = App::WaitingForResume;

    let result = event_loop.run_app(&mut app).map_err(Error::RunEventLoop);
    match app {
        App::Failed(error) => Err(error),
        _ => result,
    }
}
