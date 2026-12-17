//! Nsight 抓帧入口。与离屏基准共用场景和底图，每帧交给交换链呈现。
#[path = "../test_support/display.rs"]
pub mod fixture;
#[path = "../test_support/overlay.rs"]
mod overlay;

use laser_vulkan::{FrameStatus, RayDispatch};
use overlay::{Result, SCENES, SIZE, Sequence, fonts};
use render2d::text::TextSystem;
use render2d_gpu::{Frame2d, ReconstructionFilter};
use winit::{
    application::ApplicationHandler,
    dpi::{PhysicalPosition, PhysicalSize},
    event::{ElementState, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::{Key, NamedKey},
    window::{Window, WindowId},
};

const HELP: &str =
    "overlay [--scene hud|layers|cards|bars|text|large|tiny|overdraw|crossing|dense|deep|curves|shuffled|diagonal|comb|bezier] [--filter mitchell|box] [--frames N] [--grid-bytes N] [--cache] [--motion static|blink|cursor|edit|tint|scroll|phase|mixed|recolor]
Defaults: text, mitchell, continuous. Keys: 1-9 scene, Space filter, Esc exit.";

struct App {
    gpu: Option<RayDispatch>,
    text: TextSystem,
    sequence: Sequence,
    motion: String,
    tick: usize,
    frame: Frame2d,
    options: render2d_gpu::Options,
    index: usize,
    remaining: Option<usize>,
    result: Result<()>,
}

impl App {
    fn describe(&self) {
        let title = format!(
            "Laser 4K | {} | {:?} | {} | cache={}",
            SCENES[self.index],
            self.frame.filter(),
            self.motion,
            self.frame.cache_enabled()
        );
        println!("{title}");
        if let Some(window) = self.gpu.as_ref().and_then(RayDispatch::window) {
            window.set_title(&title);
        }
    }

    fn start(&mut self, events: &ActiveEventLoop) -> Result<()> {
        let window = events.create_window(
            Window::default_attributes()
                .with_decorations(false)
                .with_resizable(false)
                .with_position(PhysicalPosition::new(0, 0))
                .with_inner_size(PhysicalSize::new(SIZE[0], SIZE[1])),
        )?;
        let mut gpu = fixture::renderer_with_window(
            Some(window),
            SIZE,
            drt::DisplayTransform::Clamp,
            true,
            false,
        )?;
        gpu.set_exposure(drt::PrimeDrtSettings::DEFAULT, 0.)?;
        self.gpu = Some(gpu);
        self.describe();
        Ok(())
    }

    fn handle(&mut self, events: &ActiveEventLoop, event: WindowEvent) -> Result<()> {
        let Some(gpu) = self.gpu.as_mut() else {
            return Ok(());
        };
        match event {
            WindowEvent::CloseRequested => events.exit(),
            WindowEvent::Resized(size) => {
                if size.width == 0
                    || size.height == 0
                    || gpu.is_minimized()
                    || gpu.extent() != (size.width as usize, size.height as usize)
                {
                    gpu.resize(size)?;
                }
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed && !event.repeat =>
            {
                match event.logical_key {
                    Key::Named(NamedKey::Escape) => return Ok(events.exit()),
                    Key::Named(NamedKey::Space) => {
                        self.frame.set_filter(match self.frame.filter() {
                            ReconstructionFilter::Box => ReconstructionFilter::Mitchell,
                            ReconstructionFilter::Mitchell => ReconstructionFilter::Box,
                        })
                    }
                    Key::Character(key) => {
                        let Ok(n @ 1..=9) = key.parse::<usize>() else {
                            return Ok(());
                        };
                        self.index = n - 1;
                        if self.index != 4
                            && matches!(
                                self.motion.as_str(),
                                "edit" | "tint" | "scroll" | "phase" | "mixed" | "recolor"
                            )
                        {
                            self.motion = "static".into();
                        }
                        self.sequence =
                            Sequence::new(SCENES[self.index], &self.motion, &mut self.text)?;
                        self.tick = 0;
                    }
                    _ => return Ok(()),
                }
                self.describe();
            }
            WindowEvent::RedrawRequested if !gpu.is_minimized() => {
                if gpu.extent() != (SIZE[0] as usize, SIZE[1] as usize) {
                    return Err(format!("Expected 3840x2160, got {:?}", gpu.extent()).into());
                }
                self.frame
                    .prepare(self.sequence.frame(self.tick), &mut self.text, SIZE, 1.)?;
                gpu.set_overlay_with_options(&self.frame, self.options)?;
                let input = fixture::frame(3, 1.);
                if matches!(
                    gpu.submit(bytemuck::cast_slice(&input))?,
                    FrameStatus::Submitted
                ) {
                    self.tick = self.tick.wrapping_add(1);
                    let Some(left) = self.remaining.as_mut() else {
                        return Ok(());
                    };
                    *left -= 1;
                    if *left == 0 {
                        events.exit();
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.gpu.is_none()
            && let Err(e) = self.start(events)
        {
            self.result = Err(e);
            events.exit();
        }
    }
    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        if !events.exiting()
            && let Err(e) = self.handle(events, event)
        {
            self.result = Err(e);
            events.exit();
        }
    }
    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        if !events.exiting()
            && let Some(gpu) = &self.gpu
            && !gpu.is_minimized()
        {
            gpu.window().unwrap().request_redraw();
        }
    }
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let mut index = 4;
    let mut filter = ReconstructionFilter::Mitchell;
    let mut remaining = None;
    let mut cache = false;
    let mut motion = String::from("static");
    let mut budget = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{HELP}");
                return Ok(());
            }
            "--scene" => {
                let name = args.next().ok_or(HELP)?;
                index = SCENES.iter().position(|&s| s == name).ok_or(HELP)?;
            }
            "--filter" => {
                filter = match args.next().as_deref() {
                    Some("box") => ReconstructionFilter::Box,
                    Some("mitchell") => ReconstructionFilter::Mitchell,
                    _ => return Err(HELP.into()),
                }
            }
            "--motion" => motion = args.next().ok_or(HELP)?,
            "--cache" => cache = true,
            "--grid-bytes" => budget = Some(args.next().ok_or(HELP)?.parse::<u64>()?),
            "--frames" => {
                remaining = Some(
                    args.next()
                        .ok_or(HELP)?
                        .parse::<std::num::NonZeroUsize>()?
                        .get(),
                )
            }
            _ => return Err(HELP.into()),
        }
    }
    let mut text = fonts()?;
    let sequence = Sequence::new(SCENES[index], &motion, &mut text)?;
    let mut frame = if std::env::var("LASER_SPATIAL").as_deref() == Ok("1") {
        Frame2d::with_spatial_index()
    } else {
        Frame2d::default()
    };
    frame.set_axis_mode(overlay::axis_mode());
    frame.set_device_bins(std::env::var("LASER_DEVICE_BINS").as_deref() != Ok("0"));
    frame.set_rect_bins(std::env::var("LASER_RECT_BINS").as_deref() != Ok("0"));
    frame.set_cache_enabled(cache);
    frame.set_filter(filter);
    if let Some(bytes) = budget {
        frame.set_grid_budget(bytes);
    }
    let mut app = App {
        gpu: None,
        text,
        sequence,
        motion,
        tick: 0,
        frame,
        options: overlay::options(),
        index,
        remaining,
        result: Ok(()),
    };
    let events = EventLoop::new()?;
    events.set_control_flow(ControlFlow::Wait);
    events.run_app(&mut app)?;
    app.result
}
