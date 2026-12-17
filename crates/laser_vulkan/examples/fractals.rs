//! 可交互的 2D 压力场景，窗口与离屏模式共用完全相同的准备和提交路径。
#[path = "fractals/art.rs"]
mod art;
#[path = "fractals/controls.rs"]
mod controls;
#[path = "fractals/stats.rs"]
mod stats;
#[cfg(test)]
use stats::HISTORY;
use stats::Stats;
#[path = "../test_support/display.rs"]
pub mod fixture;
use art::Kind;
use controls::{Action, Input, State};
use laser_vulkan::{FrameStatus, RayDispatch};
use render2d::{DrawList, Point, Rect, text::TextSystem};
use render2d_gpu::{Frame2d, ReconstructionFilter};
use std::{path::PathBuf, time::Instant};
use ui::desk::Hit;
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::{MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::{KeyCode, PhysicalKey},
    window::{CursorIcon, Window, WindowId},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const HELP: &str = "fractals [--scene tree|fern|dragon] [--level N] [--size 1440x900]
  [--paused] [--collapsed] [--clean] [--filter mitchell|box] [--frames N]
  [--bench N | --snapshot FILE.png]
GPU generation is automatic with --clean --scene tree --filter mitchell.
Keys: 1/2/3 scene, Space play, Tab settings, H hide UI, +/- level, F filter,
      R reset, 0 fit, Esc exit. Wheel zoom, drag to pan. Tree 1..15, fern 8..20, dragon 1..16.";

struct Options {
    state: State,
    size: [u32; 2],
    frames: Option<usize>,
    bench: Option<usize>,
    snapshot: Option<PathBuf>,
}
impl Options {
    fn parse() -> Result<Self> {
        let mut args = std::env::args().skip(1);
        let mut state = State::default();
        state.configure_fern()?;
        let mut level = None;
        let mut size = [1440, 900];
        let mut frames = None;
        let mut bench = None;
        let mut snapshot = None;
        while let Some(arg) = args.next() {
            let mut next = || args.next().ok_or(HELP);
            match arg.as_str() {
                "-h" | "--help" => {
                    println!("{HELP}");
                    std::process::exit(0);
                }
                "--scene" => {
                    state.kind = match next()?.as_str() {
                        "tree" => Kind::Tree,
                        "fern" => Kind::Fern,
                        "dragon" => Kind::Dragon,
                        _ => return Err(HELP.into()),
                    }
                }
                "--level" => level = Some(next()?.parse()?),
                "--size" => {
                    let value = next()?;
                    let (w, h) = value.split_once('x').ok_or(HELP)?;
                    size = [w.parse()?, h.parse()?];
                }
                "--paused" => state.playing = false,
                "--collapsed" => state.expanded = false,
                "--clean" => state.clean = true,
                // 兼容已有的 Nsight 启动参数。路径由输入决定。
                "--gpu-tree" => {}
                "--filter" => {
                    state.filter = match next()?.as_str() {
                        "box" => ReconstructionFilter::Box,
                        "mitchell" => ReconstructionFilter::Mitchell,
                        _ => return Err(HELP.into()),
                    }
                }
                "--frames" => frames = Some(next()?.parse::<std::num::NonZeroUsize>()?.get()),
                "--bench" => bench = Some(next()?.parse::<std::num::NonZeroUsize>()?.get()),
                "--snapshot" => snapshot = Some(next()?.into()),
                _ => return Err(HELP.into()),
            }
        }
        if let Some(n) = level {
            state.set_level(n);
            if n != state.params().level {
                return Err(HELP.into());
            }
        }
        if size[0] < 320
            || size[1] < 240
            || size[0] > 8192
            || size[1] > 8192
            || bench.is_some() && snapshot.is_some()
        {
            return Err(HELP.into());
        }
        Ok(Self {
            state,
            size,
            frames,
            bench,
            snapshot,
        })
    }
}
struct Studio {
    state: State,
    frame: Frame2d,
    list: DrawList,
    text: TextSystem,
    stats: Stats,
    hits: Vec<Hit<Action>>,
    candidate: Vec<Hit<Action>>,
    capture: Option<Hit<Action>>,
    cursor: Point,
    pending: bool,
    visible: usize,
    tree_peak: Option<u32>,
    last_path: Option<&'static str>,
}
#[inline(never)]
fn init_gpu(window: Option<Window>, size: [u32; 2]) -> Result<Box<RayDispatch>> {
    let mut gpu =
        fixture::renderer_with_window(window, size, drt::DisplayTransform::Clamp, true, false)?;
    gpu.set_exposure(drt::PrimeDrtSettings::DEFAULT, 0.)?;
    gpu.set_stage_timing(true)?;
    Ok(Box::new(gpu))
}
fn layout(gpu: &RayDispatch) -> ([u32; 2], f32, Rect) {
    let (w, h) = gpu.extent();
    let scale = (gpu.window().map_or(1., |w| w.scale_factor() as f32))
        .min(w as f32 / 960.)
        .min(h as f32 / 680.);
    (
        [w as u32, h as u32],
        scale,
        Rect::new(0., 0., w as f32 / scale, h as f32 / scale),
    )
}
impl Studio {
    fn new(state: State) -> Result<Self> {
        let mut frame = Frame2d::default();
        frame.set_device_bins(std::env::var("LASER_DEVICE_BINS").as_deref() != Ok("0"));
        frame.set_rect_bins(std::env::var("LASER_RECT_BINS").as_deref() != Ok("0"));
        let text = TextSystem::new(
            [include_bytes!("../../../assets/fonts/NotoSansSC-Regular.otf").to_vec()],
            Default::default(),
        )?;
        Ok(Self {
            state,
            frame,
            list: DrawList::new(),
            text,
            stats: Stats::new(),
            hits: vec![],
            candidate: vec![],
            capture: None,
            cursor: Point::new(-1., -1.),
            pending: false,
            visible: 0,
            last_path: None,
            tree_peak: None,
        })
    }
    fn hit(&self) -> Option<Hit<Action>> {
        Hit::at(&self.hits, self.cursor).copied()
    }
    fn timing(&mut self, gpu: &RayDispatch) -> Result<()> {
        if self.pending {
            self.stats.gpu = gpu.read_stage_timing()?.overlay.as_secs_f32() * 1000.;
            self.pending = false;
        }
        Ok(())
    }
    fn render(&mut self, gpu: &mut RayDispatch, fixed_step: Option<f32>) -> Result<bool> {
        let now = Instant::now();
        let dt = self.stats.tick(now);
        if self.state.playing {
            self.state.phase = (self.state.phase
                + fixed_step.unwrap_or(dt.min(0.1)) * self.state.speed * 0.8)
                .rem_euclid(std::f32::consts::TAU);
        }
        if self.state.device_tree(self.state.filter) {
            let (_, scale, screen) = layout(gpu);
            let tree = art::tree_params(screen, &self.state, scale);
            self.timing(gpu)?;
            let prepared = Instant::now();
            self.tree_peak = gpu.try_square_tree(&tree)?;
            if self.tree_peak.is_some() {
                self.visible = (2usize << tree.depth) - 1;
                self.stats.build = (prepared - now).as_secs_f32() * 1000.;
                self.stats.prepare = prepared.elapsed().as_secs_f32() * 1000.;
                self.candidate.clear();
                ui::desk::Panel {
                    draw: &mut self.list,
                    text: &mut self.text,
                    hits: &mut self.candidate,
                    clip: screen,
                    scale,
                    hot: None,
                    accent: tree.palette[0],
                }
                .hit(screen, Action::Pan);
                return self.submit(gpu);
            }
        }
        self.render_scan(gpu, now)
    }
    fn render_scan(&mut self, gpu: &mut RayDispatch, now: Instant) -> Result<bool> {
        self.tree_peak = None;
        let (extent, scale, screen) = layout(gpu);
        let hot = self.capture.or_else(|| self.hit()).map(|h| h.action);
        self.visible = controls::draw(
            &mut self.list,
            &mut self.text,
            &mut self.candidate,
            Input { screen, scale, hot },
            &self.state,
            &self.stats,
        );
        let prepared = Instant::now();
        self.stats.build = (prepared - now).as_secs_f32() * 1000.;
        self.frame.set_filter(self.state.filter);
        // 使用引擎自身的实例、引用和临时缓冲上限检查，超限帧绝不提交。
        self.frame
            .prepare(&self.list, &mut self.text, extent, scale)?;
        self.stats.prepare = prepared.elapsed().as_secs_f32() * 1000.;
        // 在 CPU 完成下一帧准备后读取上一帧时间戳，保留原有的 CPU/GPU 重叠。
        self.timing(gpu)?;
        gpu.set_overlay(&self.frame)?;
        self.submit(gpu)
    }
    fn path_label(&self) -> &'static str {
        if self.tree_peak.is_some() {
            "GPU Tree"
        } else if self.state.kind != Kind::Tree {
            "Jump"
        } else if !self.state.clean {
            "Jump / hide UI with H"
        } else if self.state.filter != ReconstructionFilter::Mitchell {
            "Jump / select Mitchell with F"
        } else {
            "Jump / tree limits"
        }
    }
    fn submit(&mut self, gpu: &mut RayDispatch) -> Result<bool> {
        let submitted = matches!(
            gpu.submit(bytemuck::cast_slice(&fixture::frame(0, 0.)))?,
            FrameStatus::Submitted
        );
        if submitted {
            let path = self.path_label();
            if self.last_path != Some(path) {
                if let Some(window) = gpu.window() {
                    window.set_title(&format!("Fractal study   /   {path}   /   Laser Engine"));
                }
                eprintln!("fractals path={path}");
                self.last_path = Some(path);
            }
            self.pending = true;
            std::mem::swap(&mut self.hits, &mut self.candidate);
        }
        Ok(submitted)
    }
    fn action(&mut self, a: Action) {
        self.state.click(a);
        self.hits.clear();
        self.capture = None;
    }
    fn key(&mut self, k: KeyCode) {
        use Action::*;
        self.action(match k {
            KeyCode::Digit1 => Choose(Kind::Tree),
            KeyCode::Digit2 => Choose(Kind::Fern),
            KeyCode::Digit3 => Choose(Kind::Dragon),
            KeyCode::Space => Play,
            KeyCode::Tab => Settings,
            KeyCode::KeyR => Reset,
            KeyCode::Digit0 => Fit,
            KeyCode::Minus | KeyCode::NumpadSubtract | KeyCode::ArrowLeft => Less,
            KeyCode::Equal | KeyCode::NumpadAdd | KeyCode::ArrowRight => More,
            KeyCode::KeyF => Filter,
            KeyCode::KeyH => {
                self.state.clean = !self.state.clean;
                self.hits.clear();
                self.capture = None;
                return;
            }
            _ => return,
        })
    }
    fn press(&mut self) {
        let Some(hit) = self.hit() else { return };
        match hit.action {
            Action::Level | Action::Angle | Action::Width | Action::Speed | Action::Pan => {
                self.capture = Some(hit);
                self.state.drag(hit, self.cursor, Point::new(0., 0.));
            }
            a => self.action(a),
        }
    }
    fn motion(&mut self, gpu: &RayDispatch, p: Point) {
        let old = self.cursor;
        self.cursor = p;
        if let Some(hit) = self.capture {
            self.state
                .drag(hit, p, Point::new(p.x - old.x, p.y - old.y));
        }
        let icon = match self.capture.or_else(|| self.hit()).map(|h| h.action) {
            Some(Action::Pan) => {
                if self.capture.is_some() {
                    CursorIcon::Grabbing
                } else {
                    CursorIcon::Grab
                }
            }
            Some(Action::Level | Action::Angle | Action::Width | Action::Speed) => {
                CursorIcon::EwResize
            }
            Some(_) => CursorIcon::Pointer,
            None => CursorIcon::Default,
        };
        gpu.window().unwrap().set_cursor(icon);
    }
}

struct App {
    studio: Box<Studio>,
    gpu: Option<Box<RayDispatch>>,
    size: [u32; 2],
    remaining: Option<usize>,
    result: Result<()>,
}
impl App {
    fn start(&mut self, el: &ActiveEventLoop) -> Result<()> {
        let window = el.create_window(
            Window::default_attributes()
                .with_title("Fractal study   /   Laser Engine")
                .with_theme(Some(winit::window::Theme::Dark))
                .with_inner_size(PhysicalSize::new(self.size[0], self.size[1]))
                .with_min_inner_size(PhysicalSize::new(640, 480)),
        )?;
        self.gpu = Some(init_gpu(Some(window), self.size)?);
        Ok(())
    }
    fn handle(&mut self, el: &ActiveEventLoop, event: WindowEvent) -> Result<()> {
        let Some(gpu) = self.gpu.as_mut() else {
            return Ok(());
        };
        let s = &mut self.studio;
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(size) => {
                if size.width == 0
                    || size.height == 0
                    || gpu.is_minimized()
                    || gpu.extent() != (size.width as usize, size.height as usize)
                {
                    s.timing(gpu)?;
                    gpu.resize(size)?;
                }
                s.hits.clear();
                s.capture = None;
                s.stats.last = None;
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                s.hits.clear();
                s.capture = None;
            }
            WindowEvent::KeyboardInput { event, .. } if event.state.is_pressed() => {
                if let PhysicalKey::Code(k) = event.physical_key {
                    if k == KeyCode::Escape {
                        el.exit();
                    } else if !event.repeat || matches!(k, KeyCode::ArrowLeft | KeyCode::ArrowRight)
                    {
                        s.key(k)
                    }
                }
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => {
                if state.is_pressed() {
                    s.press();
                } else {
                    s.capture = None;
                }
            }
            WindowEvent::Focused(false) => s.capture = None,
            WindowEvent::CursorMoved { position, .. } if !gpu.is_minimized() => {
                let (_, scale, _) = layout(gpu);
                s.motion(
                    gpu,
                    Point::new(position.x as f32 / scale, position.y as f32 / scale),
                );
            }
            WindowEvent::MouseWheel { delta, .. } if !gpu.is_minimized() && s.capture.is_none() => {
                let (_, scale, screen) = layout(gpu);
                let view = s.state.view(screen);
                if view.contains(s.cursor) {
                    let steps = match delta {
                        MouseScrollDelta::LineDelta(_, y) => y,
                        MouseScrollDelta::PixelDelta(p) => p.y as f32 / (40. * scale),
                    };
                    s.state.zoom_at(s.cursor, view, steps);
                }
            }
            WindowEvent::RedrawRequested if !gpu.is_minimized() => {
                if s.render(gpu, None)?
                    && let Some(left) = &mut self.remaining
                {
                    *left -= 1;
                    if *left == 0 {
                        eprintln!(
                            "window last {} frames: {:.1} FPS, p95 {:.2} ms, prepare {:.2} ms",
                            s.stats.len, s.stats.fps, s.stats.p95, s.stats.prepare
                        );
                        el.exit();
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
}
impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.gpu.is_none()
            && let Err(e) = self.start(el)
        {
            self.result = Err(e);
            el.exit();
        }
    }
    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        if !el.exiting()
            && let Err(e) = self.handle(el, event)
        {
            self.result = Err(e);
            el.exit();
        }
    }
    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        if !el.exiting()
            && let Some(gpu) = &self.gpu
            && !gpu.is_minimized()
        {
            gpu.window().unwrap().request_redraw();
        }
    }
}

fn main() -> Result<()> {
    let options = Options::parse()?;
    let mut studio = Box::new(Studio::new(options.state)?);
    let size = options.size;
    if options.snapshot.is_some() || options.bench.is_some() {
        let mut gpu = init_gpu(None, size)?;
        let n = options.bench.unwrap_or(1);
        let warm = if options.bench.is_some() { 3 } else { 0 };
        println!(
            "sample,path,visible,instance_bytes,tile_bytes,outline_bytes,build_ms,prepare_ms,gpu_2d_ms,serial_ms"
        );
        for i in 0..n.checked_add(warm).ok_or("frame count overflow")? {
            let start = Instant::now();
            if !studio.render(&mut gpu, Some(if i == 0 { 0. } else { 1. / 60. }))? {
                return Err("offscreen frame skipped".into());
            }
            studio.timing(&gpu)?;
            let ms = start.elapsed().as_secs_f32() * 1000.;
            if i >= warm {
                let (path, instances, tiles, outlines) = if studio.tree_peak.is_some() {
                    ("gpu_tree", 0, 0, 0)
                } else {
                    (
                        "jump",
                        studio.frame.instances().len(),
                        studio.frame.tile_data().len(),
                        studio.frame.outlines().len(),
                    )
                };
                println!(
                    "{},{path},{},{},{},{},{:.3},{:.3},{:.3},{:.3}",
                    i - warm,
                    studio.visible,
                    instances,
                    tiles,
                    outlines,
                    studio.stats.build,
                    studio.stats.prepare,
                    studio.stats.gpu,
                    ms
                );
            }
        }
        if let Some(path) = options.snapshot {
            let mut encoder = png::Encoder::new(
                std::io::BufWriter::new(std::fs::File::create(path)?),
                size[0],
                size[1],
            );
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()?
                .write_image_data(&gpu.read_display()?)?;
        }
        return Ok(());
    }
    let mut app = App {
        studio,
        gpu: None,
        size,
        remaining: options.frames,
        result: Ok(()),
    };
    let el = EventLoop::new()?;
    el.set_control_flow(ControlFlow::Wait);
    el.run_app(&mut app)?;
    app.result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "需要支持光追的 Vulkan 设备"]
    fn tree_layouts_match_scan_and_plan_extreme_density() -> Result<()> {
        let mut gpu = init_gpu(None, [1440, 900])?;
        let mut s = Box::new(Studio::new(State::default())?);
        s.state.clean = true;
        s.state.playing = false;
        for (level, phase, zoom) in [
            (12, 0., 1.),
            (12, 0.75f32.asin(), 1.),
            (12, 1.5, 1.),
            (12, 4.7, 1.),
            (15, 0., 1.),
            (15, 4.7, 1.),
            (15, 0., 0.6),
        ] {
            s.state.zoom = zoom;
            s.state.set_level(level);
            s.state.phase = phase;
            assert!(s.render_scan(&mut gpu, Instant::now())?);
            let reference = gpu.read_display()?;
            assert!(s.render(&mut gpu, None)?);
            assert!(s.tree_peak.is_some());
            assert_eq!(s.hits[0].action, Action::Pan);
            let result = gpu.read_display()?;
            let max = reference
                .iter()
                .zip(result)
                .map(|(a, b)| a.abs_diff(b))
                .max()
                .unwrap();
            assert!(max <= 2, "phase {phase}, max difference {max}");
        }
        s.state.set_level(15);
        s.state.zoom = 0.35;
        s.state.phase = 0.;
        assert!(s.render(&mut gpu, None)?);
        assert!(s.tree_peak.is_none());
        let fallback = gpu.read_display()?;
        assert!(s.render_scan(&mut gpu, Instant::now())?);
        assert_eq!(fallback, gpu.read_display()?);
        Ok(())
    }

    #[test]
    fn tail_expires_after_full_window() {
        let mut stats = Stats::new();
        let t = Instant::now();
        stats.tick(t);
        stats.tick(t + std::time::Duration::from_millis(100));
        for n in 1..HISTORY {
            stats.tick(t + std::time::Duration::from_millis(100 + n as u64 * 5));
        }
        assert!((stats.p95 - 5.).abs() < 1e-4);
        assert!((stats.worst - 100.).abs() < 1e-4);
        stats.tick(t + std::time::Duration::from_millis(100 + HISTORY as u64 * 5));
        assert!((stats.worst - 5.).abs() < 1e-4);
    }

    #[test]
    fn settings_and_capture_follow_published_layout() -> Result<()> {
        let mut s = Studio::new(State::default())?;
        let screen = Rect::new(0., 0., 1100., 720.);
        let input = || Input {
            screen,
            scale: 1.,
            hot: None,
        };
        controls::draw(
            &mut s.list,
            &mut s.text,
            &mut s.hits,
            input(),
            &s.state,
            &s.stats,
        );
        let h = s.hits.iter().find(|h| h.action == Action::Level).unwrap();
        s.cursor = Point::new(h.rect.x + 10., h.rect.y + 10.);
        s.press();
        s.state.drag(
            s.capture.unwrap(),
            Point::new(5000., 0.),
            Point::new(0., 0.),
        );
        assert_eq!(s.state.params().level, 15);
        s.key(KeyCode::Digit2);
        assert!(s.capture.is_none());
        assert_eq!(s.state.kind, Kind::Fern);
        s.key(KeyCode::Tab);
        controls::draw(
            &mut s.list,
            &mut s.text,
            &mut s.hits,
            input(),
            &s.state,
            &s.stats,
        );
        assert!(!s.hits.iter().any(|h| h.action == Action::Level));
        assert_eq!(s.state.view(screen).width, screen.width);
        s.key(KeyCode::Digit1);
        assert_eq!(s.state.params().level, 15);
        Ok(())
    }
}
