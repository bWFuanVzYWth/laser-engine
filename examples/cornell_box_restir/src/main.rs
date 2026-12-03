mod renderer;
use clap::Parser;
use laser_window::winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::{ElementState, MouseButton, WindowEvent},
    event_loop::ActiveEventLoop,
    keyboard::{KeyCode, PhysicalKey},
    window::{Window, WindowId},
};
use renderer::Renderer;
use std::{path::PathBuf, time::Instant};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
#[derive(Parser)]
#[command(
    about = "Cornell Box · ReSTIR PT · WASD 移动，按住右键转向，空格/左 Shift 升降，R 清除历史"
)]
struct Options {
    /// 使用 Conditional 前缀和对称分层后缀，历史上限为 5。
    #[arg(long)]
    conditional_paired: bool,
    /// 从冻结 Conditional 分叉的首命中分裂估计器。
    #[arg(long, conflicts_with = "conditional_paired")]
    conditional_split: bool,
    /// 每个主命中的后缀数。
    #[arg(long, requires="conditional_split",value_parser=clap::value_parser!(u32).range(1..=64))]
    paths: Option<u32>,
    /// 从单帧显示开始；窗口内按 F 切换静止累积。
    #[arg(long)]
    no_accumulation: bool,
    #[arg(long)]
    headless: bool,
    #[arg(long)]
    validate: bool,
    #[arg(long,default_value_t=640,value_parser=clap::value_parser!(u32).range(1..))]
    width: u32,
    #[arg(long,default_value_t=480,value_parser=clap::value_parser!(u32).range(1..))]
    height: u32,
    #[arg(long,default_value_t=10,value_parser=clap::value_parser!(u32).range(1..=64))]
    bounces: u32,
    #[arg(long, default_value_t = 0)]
    frames: u32,
    /// 以相同相机运动复测重投影。静止两帧，移动与转向两帧，然后停下。
    #[arg(long)]
    camera_walk: bool,
    /// 测量前 100 ms 相机平移转向、随后停下的恢复。按实测完成时间重放并保存预算内最后一帧。
    #[arg(long,requires="headless",conflicts_with_all=["frames_dir","output","frames","camera_walk","no_accumulation"])]
    motion_budgets: Option<PathBuf>,
    /// 相机走完整段轨迹所需的毫秒数，默认 100，设为 500 可持续运动至最后一个预算点。
    #[arg(long,requires="motion_budgets",value_parser=clap::value_parser!(u32).range(1..))]
    motion_duration_ms: Option<u32>,
    #[arg(long)]
    output: Option<PathBuf>,
    /// 将累积前的线性 RGB 帧写入新目录。
    #[arg(long, requires = "headless", conflicts_with_all = ["output"])]
    frames_dir: Option<PathBuf>,
    /// 32 位采样种子。
    #[arg(long, default_value_t = 0x9152)]
    seed: u32,
}
fn walk(r: &mut Renderer, n: u32) {
    if (2..4).contains(&n) {
        r.move_camera(40., 25., 0.);
        r.yaw += 0.04;
    }
}
struct App {
    o: Options,
    r: Option<Renderer>,
    error: Option<Box<dyn std::error::Error + Send + Sync>>,
    keys: [bool; 6],
    drag: bool,
    cursor: Option<(f64, f64)>,
    last: Instant,
    frames: u32,
}
impl App {
    fn handle(&mut self, event: WindowEvent) -> Result<bool> {
        let Some(r) = self.r.as_mut() else {
            return Ok(false);
        };
        match event {
            WindowEvent::CloseRequested => return Ok(true),
            WindowEvent::KeyboardInput { event, .. } => {
                if let PhysicalKey::Code(key) = event.physical_key {
                    let down = event.state == ElementState::Pressed;
                    if key == KeyCode::Escape && down {
                        return Ok(true);
                    }
                    if key == KeyCode::KeyF && down && !event.repeat {
                        r.toggle_accumulation();
                        if let Some(w) = r.gpu.window() {
                            w.set_title(&r.title());
                        }
                    }
                    if key == KeyCode::KeyR && down {
                        r.reset()
                    }
                    if let Some(i) = [
                        KeyCode::KeyW,
                        KeyCode::KeyS,
                        KeyCode::KeyD,
                        KeyCode::KeyA,
                        KeyCode::Space,
                        KeyCode::ShiftLeft,
                    ]
                    .iter()
                    .position(|&k| k == key)
                    {
                        self.keys[i] = down;
                    }
                }
            }
            WindowEvent::Focused(false) => {
                self.keys.fill(false);
                self.drag = false;
                self.cursor = None;
            }
            WindowEvent::MouseInput {
                button: MouseButton::Right,
                state,
                ..
            } => {
                self.drag = state == ElementState::Pressed;
                self.cursor = None;
            }
            WindowEvent::CursorMoved { position, .. } if self.drag => {
                if let Some((x, y)) = self.cursor {
                    r.yaw += (position.x - x) as f32 * 0.003;
                    r.pitch = (r.pitch - (position.y - y) as f32 * 0.003).clamp(-1.55, 1.55);
                }
                self.cursor = Some((position.x, position.y));
            }
            WindowEvent::Resized(s) => r.resize(s)?,
            WindowEvent::RedrawRequested => {
                let now = Instant::now();
                let step = (now - self.last).as_secs_f32().min(0.1) * 450.;
                self.last = now;
                let axis = |i: usize| {
                    step * (i32::from(self.keys[i]) - i32::from(self.keys[i + 1])) as f32
                };
                r.move_camera(axis(0), axis(2), axis(4));
                if self.o.camera_walk {
                    walk(r, self.frames)
                }
                if r.render()? {
                    self.frames += 1
                }
                if self.o.frames != 0 && self.frames >= self.o.frames {
                    return Ok(true);
                }
            }
            _ => {}
        }
        if !r.gpu.is_minimized() {
            r.gpu.window().unwrap().request_redraw();
        }
        Ok(false)
    }
}
impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.r.is_some() {
            return;
        }
        let result = (|| -> Result<Renderer> {
            let window = laser_window::create(
                event_loop,
                Window::default_attributes()
                    .with_title("Cornell Box · ReSTIR PT | WASD + RMB")
                    .with_inner_size(PhysicalSize::new(self.o.width, self.o.height)),
            )?;
            window.request_redraw();
            let renderer = Renderer::new(&self.o, Some(window))?;
            renderer.gpu.window().unwrap().set_title(&renderer.title());
            Ok(renderer)
        })();
        match result {
            Ok(r) => self.r = Some(r),
            Err(e) => {
                self.error = Some(e);
                event_loop.exit();
            }
        }
    }
    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match self.handle(event) {
            Ok(true) => event_loop.exit(),
            Err(e) => {
                self.error = Some(e);
                event_loop.exit();
            }
            _ => {}
        }
    }
}
fn motion_budgets(r: &mut Renderer, dir: &std::path::Path, duration_ms: u32) -> Result<()> {
    std::fs::create_dir(dir)?;
    for _ in 0..8 {
        r.render()?;
    }
    r.gpu.wait_for_frame()?;
    r.restart_sequence();
    let mut poses = Vec::new();
    let mut elapsed = std::time::Duration::ZERO;
    // 计时阶段逐帧等待 GPU，不含采集。重放相同姿态、帧号和种子以读回预算内图像。
    while elapsed.as_millis() < 500 {
        let t = (elapsed.as_secs_f32() * (1000. / duration_ms as f32)).min(1.);
        let start = Instant::now();
        r.set_walk_fraction(t);
        if !r.render()? {
            return Err("motion frame skipped".into());
        }
        r.gpu.wait_for_frame()?;
        elapsed += start.elapsed();
        poses.push((t, elapsed.as_secs_f64() * 1000.));
    }
    r.restart_sequence();
    let mut ledger = String::from("budget_ms,completed_ms,frames,accumulated,pose_fraction\n");
    for (i, &(t, ms)) in poses.iter().enumerate() {
        r.set_walk_fraction(t);
        if !r.render()? {
            return Err("motion replay skipped".into());
        }
        let next = poses.get(i + 1).map_or(f64::INFINITY, |v| v.1);
        for budget in [200, 300, 400, 500] {
            if ms <= budget as f64 && next > budget as f64 {
                r.finish(Some(&dir.join(format!("{budget}.pfm"))))?;
                ledger.push_str(&format!(
                    "{budget},{ms},{},{},{t}\n",
                    i + 1,
                    r.accumulation_count()
                ));
            }
        }
    }
    std::fs::write(dir.join("budgets.csv"), ledger)?;
    Ok(())
}
fn main() -> Result<()> {
    let options = Options::parse();
    if let Some(dir) = &options.frames_dir {
        std::fs::create_dir(dir)?;
    }
    if options.headless {
        let mut r = Renderer::new(&options, None)?;
        if let Some(dir) = &options.motion_budgets {
            motion_budgets(&mut r, dir, options.motion_duration_ms.unwrap_or(100))?;
            r.gpu.close()?;
            return Ok(());
        }
        let frames = if options.frames == 0 {
            64
        } else {
            options.frames
        };
        let mut steady_start = None;
        for n in 0..frames {
            if n == 8 && options.frames_dir.is_none() {
                r.gpu.wait_for_frame()?;
                steady_start = Some(Instant::now());
            }
            if options.camera_walk {
                walk(&mut r, n)
            }
            if !r.render()? {
                return Err("headless frame was skipped".into());
            }
            if let Some(dir) = &options.frames_dir {
                let (width, height) = r.gpu.extent();
                laser_capture::Image::from_rgba32f(width, height, &r.gpu.read_hdr()?)?
                    .write(&dir.join(format!("{n:06}.pfm")))?;
            }
        }
        if let Some(start) = steady_start {
            r.gpu.wait_for_frame()?;
            println!(
                "steady frame mean {:.3} ms ({} frames)",
                start.elapsed().as_secs_f64() * 1e3 / f64::from(frames - 8),
                frames - 8
            );
        }
        if options.frames_dir.is_none() {
            r.finish(options.output.as_deref())?;
        }
        r.gpu.close()?;
    } else {
        let mut app = App {
            o: options,
            r: None,
            error: None,
            keys: [false; 6],
            drag: false,
            cursor: None,
            last: Instant::now(),
            frames: 0,
        };
        laser_window::run(&mut app)?;
        if let Some(e) = app.error {
            return Err(e);
        }
        if let Some(mut r) = app.r {
            r.finish(app.o.output.as_deref())?;
            r.gpu.close()?;
        }
    }
    Ok(())
}
