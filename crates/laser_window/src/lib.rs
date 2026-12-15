//! 引擎应用共用的窗口创建和原生事件循环。
#![forbid(unsafe_code)]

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
) -> Result<Window, OsError> {
    event_loop.create_window(attributes)
}

/// 驱动应用的原生事件循环直到退出。
pub fn run(app: &mut impl ApplicationHandler) -> Result<(), EventLoopError> {
    EventLoop::new()?.run_app(app)
}
/// 记录窗口主指针，按当前布局缩放转换物理坐标。
#[cfg(feature = "input")]
#[derive(Default)]
pub struct PrimaryPointer {
    position: Option<winit::dpi::PhysicalPosition<f64>>,
}
#[cfg(feature = "input")]
impl PrimaryPointer {
    /// 只转换鼠标移动和主键按下、释放；失焦或离开后等待新坐标。
    pub fn command(
        &mut self,
        event: &winit::event::WindowEvent,
        view: input::ViewId,
        space: input::SpaceEpoch,
        scale: f32,
        elapsed: std::time::Duration,
    ) -> Option<input::Incoming<'static>> {
        use input::*;
        use winit::event::{MouseButton, WindowEvent};
        let state = match event {
            WindowEvent::CursorMoved { position, .. } => {
                self.position = Some(*position);
                None
            }
            WindowEvent::CursorLeft { .. } | WindowEvent::Focused(false) => {
                self.position = None;
                return None;
            }
            WindowEvent::MouseInput {
                button: MouseButton::Left,
                state,
                ..
            } => Some(state.is_pressed()),
            _ => return None,
        };
        let pos = self.position?;
        let point = Point::new(pos.x as f32 / scale, pos.y as f32 / scale);
        if !point.x.is_finite() || !point.y.is_finite() {
            return None;
        }
        let at = PointerPosition {
            view,
            space,
            expected_snapshot: None,
            point,
        };
        let id = PointerId::new(1);
        let pointer = match state {
            Some(true) => PointerCommand::Down {
                id,
                at,
                contact: Contact::Primary,
            },
            Some(false) => PointerCommand::Up {
                id,
                at,
                contact: Contact::Primary,
            },
            None => PointerCommand::Move {
                id,
                at,
                pressure: None,
            },
        };
        Some(Incoming {
            source: SourceId::new(1),
            received: MonoTime::new(elapsed.as_nanos() as u64),
            sampled: None,
            kind: CommandKind::Pointer(pointer),
        })
    }
}
