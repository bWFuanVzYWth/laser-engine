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

/// 两个场景共用 Cornell 房间、面积灯与四波长路径追踪器。
#[derive(Clone, Copy)]
pub enum Demo {
    /// 原始漫反射方块。
    Blocks,
    /// 玻璃材质的斯坦福兔和龙。
    Glass,
}

impl Demo {
    fn title(self) -> &'static str {
        match self {
            Self::Blocks => "光谱 Cornell Box",
            Self::Glass => "Cornell Box | 玻璃兔与龙",
        }
    }

    fn renderer_kind(self) -> &'static str {
        match self {
            Self::Blocks => "spectral",
            Self::Glass => "cornell_box_glass",
        }
    }
}

#[derive(Parser)]
#[command(
    about = "Cornell Box 渐进式路径追踪",
    after_help = "窗口按 R 重置累积，Esc 退出。"
)]
struct Options {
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
    /// 保存显示图像（.png）或线性 HDR（.exr）
    #[arg(long, value_name = "PATH")]
    output: Option<PathBuf>,
    /// 32 位十进制采样种子
    #[arg(long, default_value_t = 0xC6C9_DC26)]
    seed: u32,
    /// 玻璃使用几何法线，可与 BDPT 示例采用相同的介质边界。
    #[arg(long)]
    geometric_normals: bool,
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
    demo: Demo,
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
                .with_title(format!("{} | R: reset", self.demo.title()))
                .with_inner_size(PhysicalSize::new(self.options.width, self.options.height)),
        )?;
        let size = window.inner_size();
        window.request_redraw();
        let renderer = Renderer::new(self.demo, &self.options, Some(window), size)?;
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
                        "{} | {} spp | R: reset",
                        self.demo.title(),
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
pub fn run(demo: Demo) -> Result<()> {
    let options = Options::parse();
    if options.geometric_normals && matches!(demo, Demo::Blocks) {
        return Err("--geometric-normals requires cornell_box_glass".into());
    }
    if options.headless {
        println!("renderer_kind {}", demo.renderer_kind());
        let mut renderer = Renderer::new(
            demo,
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
            for _ in 0..frames {
                renderer.render()?;
            }
        }
        options.finish(&mut renderer)?;
        renderer.backend.close()?;
    } else {
        let mut app = App {
            demo,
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
