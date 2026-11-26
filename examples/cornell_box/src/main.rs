//! 运行 Cornell Box 路径追踪示例，负责场景、积分循环以及窗口和离屏输出。

mod bench;
mod error;
mod gpu;
mod raytracing;
mod renderer;
mod scene;

use clap::Parser;
use error::{Error, Result};
use renderer::Renderer;
use std::{
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
    time::Instant,
};
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::{ElementState, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{KeyCode, PhysicalKey},
    window::{Window, WindowId},
};

#[derive(Clone, Copy, clap::ValueEnum)]
enum Sampler {
    CyclesPure,
    #[value(name = "pcg4d")]
    Pcg4d,
}

#[derive(Clone, Copy, clap::ValueEnum)]
#[repr(u32)]
enum Ablation {
    Baseline,
    CameraPcg,
    LightPcg,
    BsdfPcg,
    LightBsdfPcg,
    RoulettePcg,
    NeeHalf,
    NeeQuarter,
    Uniform,
    PcgAfter0,
    PcgAfter1,
    PcgAfter2,
    PcgAfter3,
    PcgAfter4,
    /// 仅显式采样灯面，用于对照双侧 MIS
    NeeOnly,
}

#[derive(Clone, Copy, clap::Args)]
struct Integrator {
    /// Cycles Pure 每个样本组的排布长度
    #[arg(long,default_value_t=64,value_parser=clap::value_parser!(u32).range(1..))]
    cycles_spp: u32,
    /// 从第几次散射开始轮盘赌（从 1 计数）
    #[arg(long, default_value_t = 5, value_parser = clap::value_parser!(u32).range(1..))]
    roulette_start: u32,
    /// 消融实验的积分器变体
    #[arg(long, value_enum, default_value = "baseline")]
    ablation: Ablation,
    /// 将每个样本实际发出的阴影射线数写入 HDR，仅用于独立计数
    #[arg(long)]
    count_shadow_rays: bool,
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
    #[arg(long, default_value_t = 640, default_value_if("bench", "true", "3840"), value_parser = clap::value_parser!(u32).range(1..))]
    width: u32,
    /// 图像高度
    #[arg(long, default_value_t = 640, default_value_if("bench", "true", "2160"), value_parser = clap::value_parser!(u32).range(1..))]
    height: u32,
    /// 最大反弹数
    #[arg(long, default_value_t = 64, value_parser = clap::value_parser!(u32).range(1..))]
    bounces: u32,
    #[command(flatten)]
    integrator: Integrator,
    /// 保存显示图像（PPM）或线性 HDR（.pfm）
    #[arg(long, value_name = "PATH")]
    output: Option<PathBuf>,
    /// 32 位十进制采样种子
    #[arg(long, default_value_t = 0xC6C9_DC26)]
    seed: u32,
    /// 每像素采样序列
    #[arg(long, value_enum, default_value = "cycles-pure")]
    sampler: Sampler,
    /// 离屏比较采样器吞吐，默认 4K，每轮各渲染 4 帧
    #[arg(long, conflicts_with_all = ["sampler", "output", "headless"])]
    bench: bool,
}

enum State {
    WaitingForResume,
    Running {
        renderer: Box<Renderer>,
        window: Arc<Window>,
        rendered_frames: u64,
        last_title: Instant,
    },
    Exited,
    Failed(Error),
}

struct App {
    options: Options,
    state: State,
}

impl Options {
    fn create_renderer(
        &self,
        window: Option<Arc<Window>>,
        size: PhysicalSize<u32>,
    ) -> Result<Renderer> {
        Renderer::new(
            window,
            size,
            self.bounces,
            self.validate,
            self.seed,
            self.sampler,
            self.integrator,
        )
    }

    fn finish(&self, renderer: &Renderer) -> Result<()> {
        if renderer.spp == 0 {
            return Ok(());
        }
        renderer.report()?;
        if let Some(path) = &self.output {
            renderer.save(path)?;
        }
        Ok(())
    }
}

impl App {
    fn start(&self, event_loop: &ActiveEventLoop) -> Result<State> {
        let window = Arc::new(
            event_loop.create_window(
                Window::default_attributes()
                    .with_title("Cornell Box | R: reset")
                    .with_inner_size(PhysicalSize::new(self.options.width, self.options.height)),
            )?,
        );
        let renderer = self
            .options
            .create_renderer(Some(window.clone()), window.inner_size())?;
        window.request_redraw();
        Ok(State::Running {
            renderer: Box::new(renderer),
            window,
            rendered_frames: 0,
            last_title: Instant::now(),
        })
    }

    fn exit(&mut self, event_loop: &ActiveEventLoop, result: Result<()>) {
        self.state = match result {
            Ok(()) => State::Exited,
            Err(error) => State::Failed(error),
        };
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
            window,
            rendered_frames,
            last_title,
        } = &mut self.state
        else {
            return;
        };
        if window.id() != id {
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
                    PhysicalKey::Code(KeyCode::KeyR) => renderer.reset(),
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
                    window.set_title(&format!("Cornell Box | {} spp | R: reset", renderer.spp));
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
        if !renderer.is_minimized() {
            window.request_redraw();
        }
    }
}

fn main() -> Result<()> {
    let options = Options::parse();
    if options.bench {
        bench::run(&options)?;
    } else if options.headless {
        let mut renderer =
            options.create_renderer(None, PhysicalSize::new(options.width, options.height))?;
        let frames = if options.frames == 0 {
            64
        } else {
            options.frames
        };
        if let Some(ms) = options.budget_ms {
            for _ in 0..16 {
                renderer.render()?;
            }
            renderer.wait_for_frame()?;
            renderer.reset();
            let start = Instant::now();
            let budget = std::time::Duration::from_millis(ms);
            loop {
                renderer.render()?;
                renderer.wait_for_frame()?;
                let elapsed = start.elapsed();
                if elapsed >= budget {
                    println!(
                        "budget_result {} {:.3}",
                        renderer.spp,
                        elapsed.as_secs_f64() * 1000.0
                    );
                    break;
                }
            }
        } else {
            for _ in 0..frames {
                renderer.render()?;
            }
        }
        options.finish(&renderer)?;
    } else {
        let event_loop = EventLoop::new()?;
        let mut app = App {
            options,
            state: State::WaitingForResume,
        };
        event_loop.run_app(&mut app)?;
        if let State::Failed(error) = app.state {
            return Err(error);
        }
    }
    let errors = gpu::VALIDATION_ERRORS.load(Ordering::Relaxed);
    if errors != 0 {
        return Err(Error::Validation(errors));
    }
    Ok(())
}
