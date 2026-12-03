mod renderer;

use clap::Parser;
use laser_window::winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::{ElementState, WindowEvent},
    event_loop::ActiveEventLoop,
    keyboard::{KeyCode, PhysicalKey},
    window::{Window, WindowId},
};
use renderer::Renderer;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Clone, Copy, clap::ValueEnum)]
enum RgbParameters {
    Legacy,
    LampOnly,
    Calibrated,
    Independent,
}

#[derive(Parser)]
#[command(
    about = "Cornell Box 渐进式路径追踪",
    after_help = "窗口按 R 重置累积，Esc 退出。"
)]
struct Options {
    /// RGB 消融参数，旧参数、仅校准灯谱、场景灯联合校准或独立等能白光标定
    #[arg(long, value_enum, default_value = "calibrated")]
    rgb_parameters: RgbParameters,
    /// 固定中心针孔，匹配 ReSTIR 的逐像素积分域以生成参考图。
    #[arg(long)]
    pixel_center: bool,
    /// 使用 ReSTIR demo 的确定性行走轨迹上的第几个移动位置。
    #[arg(long,default_value_t=0,value_parser=clap::value_parser!(u32).range(0..=2))]
    walk_pose: u32,
    /// 冻结相机在连续运动测试中的精确姿态，以生成逐姿态参考图。
    #[arg(long, conflicts_with = "walk_pose")]
    walk_fraction: Option<f32>,
    /// 离屏渲染
    #[arg(long)]
    headless: bool,
    /// 预热后按实际时间累积离屏图像（毫秒）
    #[arg(long, requires = "headless", conflicts_with = "frames", value_parser = clap::value_parser!(u64).range(1..))]
    budget_ms: Option<u64>,
    /// 启用 Vulkan 验证层
    #[arg(long)]
    validate: bool,
    /// 渲染帧数，0 表示窗口持续渲染或离屏渲染 64 帧
    #[arg(long, default_value_t = 0)]
    frames: u64,
    /// 图像宽度
    #[arg(long, default_value_t = 640, value_parser = clap::value_parser!(u32).range(1..))]
    width: u32,
    /// 图像高度
    #[arg(long, default_value_t = 640, value_parser = clap::value_parser!(u32).range(1..))]
    height: u32,
    /// 最大反弹数
    #[arg(long, default_value_t = 64, value_parser = clap::value_parser!(u32).range(1..))]
    bounces: u32,
    /// 保存显示图像（.png）或线性 HDR（.exr，兼容 .pfm）
    #[arg(long, value_name = "PATH")]
    output: Option<PathBuf>,
    /// 将累积前的线性 RGB 帧写入新目录。
    #[arg(long, requires = "headless", conflicts_with_all = ["output", "budget_ms"])]
    frames_dir: Option<PathBuf>,
    /// 32 位十进制采样种子
    #[arg(long, default_value_t = 0xC6C9_DC26)]
    seed: u32,
}

enum State {
    WaitingForResume,
    Running {
        renderer: Box<Renderer>,
        rendered_frames: u64,
        last_title: Instant,
    },
    Failed(Box<dyn std::error::Error + Send + Sync>),
}

struct App {
    options: Options,
    state: State,
}

impl Options {
    fn finish(&self, renderer: &mut Renderer) -> Result<()> {
        if renderer.samples.get() == 0 {
            return Ok(());
        }
        renderer.finish(self.output.as_deref())?;
        Ok(())
    }
}

impl App {
    fn start(&self, event_loop: &ActiveEventLoop) -> Result<State> {
        let window = laser_window::create(
            event_loop,
            Window::default_attributes()
                .with_title("Cornell Box | R: reset")
                .with_inner_size(PhysicalSize::new(self.options.width, self.options.height)),
        )?;
        let size = window.inner_size();
        window.request_redraw();
        let renderer = Renderer::new(&self.options, Some(window), size)?;
        Ok(State::Running {
            renderer: Box::new(renderer),
            rendered_frames: 0,
            last_title: Instant::now(),
        })
    }

    fn exit(&mut self, event_loop: &ActiveEventLoop, result: Result<()>) {
        if let Err(error) = result {
            self.state = State::Failed(error);
        }
        event_loop.exit();
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if !matches!(self.state, State::WaitingForResume) {
            return;
        }
        match self.start(event_loop) {
            Ok(state) => self.state = state,
            Err(error) => self.exit(event_loop, Err(error)),
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let State::Running {
            renderer,
            rendered_frames,
            last_title,
        } = &mut self.state
        else {
            return;
        };
        if renderer.backend.window().unwrap().id() != id {
            return;
        }
        let result = match event {
            WindowEvent::CloseRequested => {
                let result = self.options.finish(renderer);
                self.exit(event_loop, result);
                return;
            }
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                match event.physical_key {
                    PhysicalKey::Code(KeyCode::Escape) => {
                        let result = self.options.finish(renderer);
                        self.exit(event_loop, result);
                        return;
                    }
                    PhysicalKey::Code(KeyCode::KeyR) => renderer.samples = Default::default(),
                    _ => return,
                }
                Ok(())
            }
            WindowEvent::Resized(size) => renderer.resize(size),
            WindowEvent::RedrawRequested => renderer.render().map(|rendered| {
                if rendered {
                    *rendered_frames += 1;
                }
                if last_title.elapsed().as_millis() >= 250 {
                    renderer.backend.window().unwrap().set_title(&format!(
                        "Cornell Box | {} spp | R: reset",
                        renderer.samples.get()
                    ));
                    *last_title = Instant::now();
                }
            }),
            _ => return,
        };
        if let Err(error) = result {
            self.exit(event_loop, Err(error));
            return;
        }
        if self.options.frames != 0 && *rendered_frames >= self.options.frames {
            let result = self.options.finish(renderer);
            self.exit(event_loop, result);
            return;
        }
        if !renderer.backend.is_minimized() {
            renderer.backend.window().unwrap().request_redraw();
        }
    }
}

/// 按命令行选项运行 Cornell 示例的窗口渲染或离屏渲染。
fn main() -> Result<()> {
    let options = Options::parse();
    if let Some(dir) = &options.frames_dir {
        std::fs::create_dir(dir)?;
    }
    if options.headless {
        println!("renderer_kind rgb");
        let mut renderer = Renderer::new(
            &options,
            None,
            PhysicalSize::new(options.width, options.height),
        )?;
        let frames = if options.frames == 0 {
            64
        } else {
            options.frames
        };
        if let Some(ms) = options.budget_ms {
            for _ in 0..16 {
                renderer.render()?;
            }
            renderer.backend.wait_for_frame()?;
            renderer.samples = Default::default();
            let start = Instant::now();
            let budget = Duration::from_millis(ms);
            let mut previous_frame_end = start;
            let mut max_frame_time = Duration::ZERO;
            loop {
                renderer.render()?;
                renderer.backend.wait_for_frame()?;
                let frame_end = Instant::now();
                max_frame_time = max_frame_time.max(frame_end.duration_since(previous_frame_end));
                previous_frame_end = frame_end;
                let elapsed = frame_end.duration_since(start);
                if elapsed >= budget {
                    println!(
                        "budget_result {} {:.3}",
                        renderer.samples.get(),
                        elapsed.as_secs_f64() * 1000.0
                    );
                    println!(
                        "budget_max_frame_ms {:.3}",
                        max_frame_time.as_secs_f64() * 1000.0
                    );
                    break;
                }
            }
        } else {
            let mut steady_start = None;
            for n in 0..frames {
                if n == 8 && options.frames_dir.is_none() {
                    renderer.backend.wait_for_frame()?;
                    steady_start = Some(Instant::now());
                }
                if !renderer.render()? {
                    return Err("headless frame was skipped".into());
                }
                if let Some(dir) = &options.frames_dir {
                    let (width, height) = renderer.backend.extent();
                    laser_capture::Image::from_rgba32f(
                        width,
                        height,
                        &renderer.backend.read_hdr()?,
                    )?
                    .write(&dir.join(format!("{n:06}.pfm")))?;
                }
            }
            if let Some(start) = steady_start {
                renderer.backend.wait_for_frame()?;
                println!(
                    "steady frame mean {:.6} ms ({} frames)",
                    start.elapsed().as_secs_f64() * 1000. / (frames - 8) as f64,
                    frames - 8
                );
            }
        }
        if options.frames_dir.is_none() {
            options.finish(&mut renderer)?;
        }
        renderer.backend.close()?;
    } else {
        let mut app = App {
            options,
            state: State::WaitingForResume,
        };
        laser_window::run(&mut app)?;
        match app.state {
            State::Running { renderer, .. } => renderer.backend.close()?,
            State::Failed(error) => return Err(error),
            State::WaitingForResume => {}
        }
    }
    Ok(())
}
