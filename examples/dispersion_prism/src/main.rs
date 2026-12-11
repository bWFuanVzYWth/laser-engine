mod prism_scene;
mod renderer;
mod sppm;
mod vcm_boundary;
mod water_scene;

use clap::{Parser, ValueEnum};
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
const VCM_MAX_BOUNCES: u32 = 256;

#[derive(Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
enum Scene {
    #[default]
    Prism,
    CornellGlass,
    WaterCaustic,
}

#[derive(Clone, Copy, Default, ValueEnum)]
enum Technique {
    #[default]
    Bdpt,
    Pt,
    Connections,
    Sppm,
    Vcm,
    Sms,
    PhotonGuidedSms,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
enum VcmIndex {
    Hash,
    #[default]
    Rtnn,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
enum View {
    #[default]
    Overview,
    Direct,
    Screen,
}

#[derive(Parser)]
#[command(
    about = "渐进式光谱路径追踪",
    after_help = "窗口按 R 重置累积，Esc 退出。"
)]
struct Options {
    /// 选择三棱镜、玻璃兔与龙或 Water Caustic。
    #[arg(long, value_enum, default_value = "prism")]
    scene: Scene,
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
    /// 每帧的每像素样本数，窗口按初始尺寸选择，离屏默认 1
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=16))]
    spp_per_frame: Option<u32>,
    /// 图像宽度，全景默认 1024，其余视图默认 640
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    width: Option<u32>,
    /// 图像高度
    #[arg(long, default_value_t = 640, value_parser = clap::value_parser!(u32).range(1..))]
    height: u32,
    /// 最大反弹数。VCM 的安全上限为 256，可设得更低。其他模式在 Water Caustic 默认 9，其余场景默认 12。
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    bounces: Option<u32>,
    /// 保存显示图像（.png）或线性 HDR（.exr）
    #[arg(long, value_name = "PATH")]
    output: Option<PathBuf>,
    /// 32 位十进制采样种子
    #[arg(long, default_value_t = 0xC6C9_DC26)]
    seed: u32,
    /// 色散倍率，三棱镜默认 1，其余场景默认 0。设为 0 固定使用 d 线折射率。
    #[arg(long)]
    dispersion: Option<f32>,
    /// 输运模式。sms 和 photon-guided-sms 估计镜面链焦散。connections 仅显示 BDPT 内部连接。
    #[arg(long)]
    technique: Option<Technique>,
    /// SPPM 和光子引导 SMS 每轮发射的光路数，默认 131072。
    #[arg(long, value_parser = clap::value_parser!(u32).range(256..=1048576))]
    sppm_photons: Option<u32>,
    /// VCM 每轮发射的光路数，默认 524288。
    /// 显式设置时优先于 --sppm-photons。
    #[arg(long, value_parser = clap::value_parser!(u32).range(256..=1048576))]
    vcm_photons: Option<u32>,
    /// 每条 VCM 光路的顶点缓存槽数。必须为 2 的幂，默认 4。
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..=i64::from(VCM_MAX_BOUNCES)))]
    vcm_path_vertices: Option<u32>,
    /// VCM 光子合并使用的空间索引，默认 rtnn。
    #[arg(long, value_enum)]
    vcm_index: Option<VcmIndex>,
    /// 输出每轮发射、构建索引和合并派发的 GPU 毫秒数。
    #[arg(long, requires = "headless", conflicts_with = "budget_ms")]
    vcm_profile: bool,
    /// SPPM、VCM 初始合并半径或 SMS 引导范围。
    /// VCM 默认 0.004，其余模式默认取包围盒对角线的 1%。
    #[arg(long)]
    sppm_radius: Option<f32>,
    /// SMS 在光源与连续散射顶点之间求解的最大镜面顶点数。
    #[arg(long, default_value_t = 2, value_parser = clap::value_parser!(u32).range(1..=8))]
    sms_bounces: u32,
    /// 普通 SMS 的 Bernoulli 权重上限。普通 PT 估计剩余贡献。
    #[arg(long, default_value_t = 8, value_parser = clap::value_parser!(u32).range(1..=64))]
    sms_trials: u32,
    /// 三棱镜视图，overview 为全景，screen 为屏幕特写，direct 透过棱镜看灯条。
    #[arg(long)]
    view: Option<View>,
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
    fn title(&self) -> &'static str {
        match (self.scene, self.technique.unwrap_or_default()) {
            (Scene::Prism, Technique::Sms) => "三棱镜色散 | 光谱 SMS",
            (Scene::CornellGlass, Technique::Sms) => "Cornell Box | 玻璃兔与龙 | 光谱 SMS",
            (Scene::WaterCaustic, Technique::Sms) => "Water Caustic | 水面焦散 | 光谱 SMS",
            (Scene::Prism, _) => "三棱镜色散 | 光谱路径追踪",
            (Scene::CornellGlass, _) => "Cornell Box | 玻璃兔与龙",
            (Scene::WaterCaustic, _) => "Water Caustic | 水面焦散",
        }
    }

    fn extent(&self) -> PhysicalSize<u32> {
        let overview =
            self.scene == Scene::Prism && self.view.unwrap_or_default() == View::Overview;
        PhysicalSize::new(
            self.width.unwrap_or(if overview { 1024 } else { 640 }),
            self.height,
        )
    }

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
                .with_title(format!("{} | R: reset", self.options.title()))
                .with_inner_size(self.options.extent()),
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
                        "{} | {} spp | R: reset",
                        self.options.title(),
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

fn main() -> Result<()> {
    let options = Options::parse();
    if options.scene != Scene::Prism && options.view.is_some() {
        return Err("--view requires --scene prism".into());
    }
    if options
        .dispersion
        .is_some_and(|value| !(0.0..=4.0).contains(&value))
    {
        return Err("--dispersion must be between 0 and 4".into());
    }
    if options.headless {
        match options.scene {
            Scene::Prism => println!("renderer_kind dispersion_prism"),
            Scene::CornellGlass => println!("renderer_kind cornell_glass_streaming"),
            Scene::WaterCaustic => println!("renderer_kind water_caustic"),
        }
        let mut renderer = Renderer::new(&options, None, options.extent())?;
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
            if options.vcm_profile {
                if !matches!(options.technique, Some(Technique::Vcm)) {
                    return Err("--vcm-profile requires --technique vcm".into());
                }
                renderer.backend.set_stage_timing(true)?;
            }
            for _ in 0..frames {
                renderer.render()?;
                if options.vcm_profile {
                    renderer.backend.wait_for_frame()?;
                    let timing = renderer.backend.read_stage_timing()?;
                    println!(
                        "vcm_gpu_ms {:.6} {:.6} {:.6}",
                        timing.first_ray_pass.as_secs_f64() * 1000.,
                        timing.ray_index_build.as_secs_f64() * 1000.,
                        timing.following_ray_passes.as_secs_f64() * 1000.
                    );
                }
            }
        }
        options.finish(&mut renderer)?;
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
