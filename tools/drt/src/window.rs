//! winit 负责输入、异步结果提交和交换链。静止时只轮询文件及显示能力。
use super::*;
use crate::{layout::Layout, model::Action::*};
use render2d::Point;
use std::time::{Duration, Instant};
use ui::desk::Hit;
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    keyboard::{KeyCode, PhysicalKey},
    window::{CursorIcon, Window, WindowId},
};
type Surface<'a> = wgpu::Surface<'a>;
self_cell::self_cell! {
    struct WindowSurface{
        owner:Window,
        #[covariant]
        dependent:Surface,
    }
}
struct Desktop {
    host: WindowSurface,
    st: RenderState,
    cfg: wgpu::SurfaceConfiguration,
    renderer: Renderer,
    m: Model,
    layout: Option<Layout>,
    cursor: Point,
    capture: Option<Hit<Action>>,
    last_click: Option<(Action, Point, Instant)>,
    checked: Instant,
    loads: browser::Loads,
}
fn distance(a: Point, b: Point) -> f32 {
    (a.x - b.x).hypot(a.y - b.y)
}
impl Desktop {
    fn new(el: &ActiveEventLoop, o: &Options) -> Result<Self> {
        let window = el.create_window(
            Window::default_attributes()
                .with_title("DRT Studio   /   Laser Engine")
                .with_theme(Some(winit::window::Theme::Dark))
                .with_inner_size(LogicalSize::new(1440., 900.))
                .with_min_inner_size(LogicalSize::new(1000., 620.)),
        )?;
        let instance = instance();
        let host = WindowSurface::try_new(window, |w| instance.create_surface(w))?;
        let surface = host.borrow_dependent();
        let st = state(&instance, Some(surface))?;
        let size = nonzero_size(host.borrow_owner().inner_size());
        let (cfg, hdr) = make_surface_config(surface, &st.adapter, size)?;
        surface.configure(&st.device, &cfg);
        let m = o.model(&st, query_display_output(surface, &st.adapter, hdr))?;
        let renderer = Renderer::new(&st.device, &m.gpu, cfg.format, [cfg.width, cfg.height])?;
        host.borrow_owner().request_redraw();
        Ok(Self {
            host,
            st,
            cfg,
            renderer,
            m,
            layout: None,
            cursor: Point::new(-1., -1.),
            capture: None,
            last_click: None,
            checked: Instant::now(),
            loads: Default::default(),
        })
    }
    fn redraw(&self) {
        self.host.borrow_owner().request_redraw();
    }
    fn scale(&self) -> f32 {
        let w = self.host.borrow_owner();
        (w.scale_factor() as f32)
            .min(self.cfg.width as f32 / 1000.)
            .min(self.cfg.height as f32 / 620.)
    }
    fn refresh(&mut self, force: bool) -> Result<()> {
        let surface = self.host.borrow_dependent();
        let size = nonzero_size(self.host.borrow_owner().inner_size());
        let (cfg, hdr) = make_surface_config(surface, &self.st.adapter, size)?;
        let display = query_display_output(surface, &self.st.adapter, hdr);
        let changed = cfg.format != self.cfg.format || cfg.color_space != self.cfg.color_space;
        if force || changed || cfg.width != self.cfg.width || cfg.height != self.cfg.height {
            surface.configure(&self.st.device, &cfg);
            if changed {
                self.renderer = Renderer::new(
                    &self.st.device,
                    &self.m.gpu,
                    cfg.format,
                    [cfg.width, cfg.height],
                )?;
            }
            self.cfg = cfg;
            self.capture = None;
            self.layout = None;
            self.redraw();
        }
        if display != self.m.display {
            self.m.display_changed(display);
            self.redraw();
        }
        Ok(())
    }
    fn hit(&self) -> Option<Hit<Action>> {
        self.layout
            .as_ref()
            .and_then(|l| Hit::at(&l.hits, self.cursor).copied())
    }
    fn hot(&self) -> Option<Action> {
        self.capture.or_else(|| self.hit()).map(|h| h.action)
    }
    fn present(&mut self) -> Result<bool> {
        use wgpu::CurrentSurfaceTexture::*;
        if self.host.borrow_owner().inner_size().width == 0
            || self.host.borrow_owner().inner_size().height == 0
        {
            return Ok(false);
        }
        let tex = match self.host.borrow_dependent().get_current_texture() {
            Success(t) | Suboptimal(t) => t,
            Timeout => {
                self.redraw();
                return Ok(false);
            }
            Occluded => return Ok(false),
            Outdated | Lost => {
                self.refresh(true)?;
                return Ok(false);
            }
            Validation => bail!("invalid presentation surface"),
        };
        let size = [self.cfg.width, self.cfg.height];
        let scale = self.scale();
        let hot = self.hot();
        let mut l = layout::build(&mut self.renderer, &self.m, size, scale, hot);
        if self.m.scroll > l.max_scroll {
            self.m.scroll = l.max_scroll;
            l = layout::build(&mut self.renderer, &self.m, size, scale, hot);
        }
        self.loads.visible(&l, &self.m, &mut self.renderer);
        self.renderer.render(
            &self.st,
            &self.m,
            &l,
            &tex.texture.create_view(&Default::default()),
        )?;
        self.host.borrow_owner().pre_present_notify();
        self.st.queue.present(tex);
        self.layout = Some(l);
        Ok(true)
    }
    fn open(&mut self, path: PathBuf) -> Result<()> {
        self.capture = None;
        self.layout = None;
        self.m.menu = None;
        self.m.edit = None;
        if path.is_dir() {
            self.m.scan(&path)?;
            self.loads = Default::default();
            self.renderer.thumbs.clear();
            self.select(0);
        } else {
            let id = self.m.files.iter().position(|p| p == &path);
            self.loads.request(&mut self.m, path, id);
        }
        Ok(())
    }
    fn select(&mut self, i: usize) {
        if let Some(path) = self.m.files.get(i).cloned() {
            let count = self.layout.as_ref().map_or(1, |l| l.thumbs.len().max(1));
            if i < self.m.first || i >= self.m.first + count {
                self.m.first = i.saturating_sub(count / 2);
            }
            self.loads.request(&mut self.m, path, Some(i));
        }
    }
    fn perform(&mut self, a: Action) -> Result<()> {
        match a {
            Source => {
                if let Some(url) = self.m.gpu.active_drt().source_url() {
                    webbrowser::open(url)?;
                }
            }
            Open => {
                if let Some(p) = rfd::FileDialog::new()
                    .add_filter("Images", &["exr", "hdr", "jpg", "jpeg", "png", "webp"])
                    .pick_file()
                {
                    self.open(p)?
                }
            }
            Folder => {
                if let Some(p) = rfd::FileDialog::new().pick_folder() {
                    self.open(p)?
                }
            }
            File(i) => self.select(i),
            Previous | Next => {
                let n = self.m.files.len();
                if n > 0 {
                    let i = self.loads.selection().or(self.m.index).unwrap_or(0);
                    self.select(if a == Next {
                        (i + 1) % n
                    } else {
                        (i + n - 1) % n
                    });
                }
            }
            _ => {
                self.m.apply(a)?;
                if matches!(a, Ramp | Trajectory) {
                    self.loads.cancel();
                    self.renderer.source_changed(&self.st.device, &self.m.gpu);
                }
            }
        }
        Ok(())
    }
    fn activate(&mut self, a: Action) {
        if let Err(e) = self.perform(a) {
            self.m.report(e);
        }
        self.layout = None;
        self.redraw();
    }
    fn press(&mut self) {
        if self.m.edit.take().is_some() {
            self.redraw();
        }
        let Some(hit) = self.hit() else { return };
        let a = hit.action;
        let p = self.cursor;
        let now = Instant::now();
        let double = self.last_click.is_some_and(|(b, q, t)| {
            a == b && distance(p, q) < 5. && now.duration_since(t) < Duration::from_millis(350)
        });
        self.last_click = if double { None } else { Some((a, p, now)) };
        match a {
            Split | Rotate | Pan | Value(_) => {
                if double && matches!(a, Split | Rotate | Pan | Value(model::Knob::Exposure)) {
                    self.activate(a);
                    return;
                }
                self.capture = Some(hit);
                if matches!(a, Value(_)) {
                    self.m.drag(hit, p, Point::new(0., 0.));
                }
                self.redraw();
            }
            _ => self.activate(a),
        }
    }
    fn motion(&mut self, p: Point) {
        let before = self.hot();
        let prev = self.cursor;
        self.cursor = p;
        if let Some(hit) = self.capture {
            self.m.drag(hit, p, Point::new(p.x - prev.x, p.y - prev.y));
            self.redraw();
        }
        let after = self.hot();
        if before != after {
            self.redraw();
        }
        self.host.borrow_owner().set_cursor(match after {
            Some(Edit(_)) => CursorIcon::Text,
            Some(Split | Value(_)) => CursorIcon::EwResize,
            Some(Rotate | Pan) => {
                if self.capture.is_some() {
                    CursorIcon::Grabbing
                } else {
                    CursorIcon::Grab
                }
            }
            None | Some(Dismiss) => CursorIcon::Default,
            _ => CursorIcon::Pointer,
        });
    }
    fn wheel(&mut self, n: f32) {
        if self.m.menu.is_some() || self.capture.is_some() {
            return;
        }
        let Some(l) = &self.layout else { return };
        let p = self.cursor;
        if p.x >= l.sidebar {
            self.m.scroll = (self.m.scroll - n * 45.).clamp(0., l.max_scroll);
        } else if l.strip.contains(p) && !self.m.files.is_empty() {
            self.m.first = (self.m.first as f32 - n.signum())
                .clamp(0., self.m.files.len().saturating_sub(l.thumbs.len()) as f32)
                as usize;
        } else if l.viewport.contains(p) {
            let old = self
                .m
                .zoom
                .unwrap_or(l.image.width * l.scale / self.m.gpu.width() as f32);
            let z = (old * 1.15f32.powf(n)).clamp(0.01, 64.);
            self.m.zoom = Some(z);
            let center = Point::new(
                l.viewport.x + l.viewport.width * 0.5,
                l.viewport.y + l.viewport.height * 0.5,
            );
            self.m.pan.x += (p.x - center.x - self.m.pan.x) * (1. - z / old);
            self.m.pan.y += (p.y - center.y - self.m.pan.y) * (1. - z / old);
        }
        self.redraw();
    }
    fn key(&mut self, key: KeyCode) {
        self.capture = None;
        let action = match key {
            KeyCode::F3 => Open,
            KeyCode::F4 => Folder,
            KeyCode::F5 => Reload,
            KeyCode::Escape => Dismiss,
            KeyCode::ArrowLeft => Previous,
            KeyCode::ArrowRight => Next,
            KeyCode::KeyC => Compare,
            KeyCode::KeyA => {
                if self.m.analysis {
                    Image
                } else {
                    Analysis
                }
            }
            KeyCode::Digit0 => Fit,
            KeyCode::Digit1 => Actual,
            KeyCode::Home => Value(model::Knob::Exposure),
            _ => return,
        };
        self.activate(action);
    }
    fn tick(&mut self) -> Result<Duration> {
        if self.loads.poll(&self.st, &mut self.m, &mut self.renderer) {
            self.redraw();
        }
        if self.checked.elapsed() >= Duration::from_millis(650) {
            self.refresh(false)?;
            if self.m.reload(false) {
                self.redraw();
            }
            self.checked = Instant::now();
        }
        Ok(if self.loads.busy() {
            Duration::from_millis(24)
        } else {
            Duration::from_millis(650)
        })
    }
}
struct App {
    desktop: Option<Desktop>,
    options: Options,
    error: Option<anyhow::Error>,
}
impl App {
    fn fail(&mut self, el: &ActiveEventLoop, e: anyhow::Error) {
        self.error = Some(e);
        el.exit();
    }
}
impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.desktop.is_none() {
            match Desktop::new(el, &self.options) {
                Ok(d) => self.desktop = Some(d),
                Err(e) => self.fail(el, e),
            }
        }
    }
    fn window_event(&mut self, el: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(d) = &mut self.desktop else { return };
        match event {
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                if let Err(e) = d.refresh(true) {
                    self.fail(el, e)
                }
            }
            WindowEvent::RedrawRequested => match d.present() {
                Ok(true) => {
                    if let Some(n) = &mut self.options.frames {
                        *n = n.saturating_sub(1);
                        if *n == 0 {
                            el.exit();
                        } else {
                            d.redraw();
                        }
                    }
                }
                Ok(false) => {}
                Err(e) => self.fail(el, e),
            },
            WindowEvent::DroppedFile(p) => {
                if let Err(e) = d.open(p) {
                    d.m.report(e);
                }
                d.redraw();
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state.is_pressed() && d.m.edit.is_some() =>
            {
                match event.physical_key {
                    PhysicalKey::Code(KeyCode::Enter | KeyCode::NumpadEnter) => d.m.commit(),
                    PhysicalKey::Code(KeyCode::Escape) => d.m.edit = None,
                    PhysicalKey::Code(KeyCode::Backspace) => d.m.edit.as_mut().unwrap().backspace(),
                    _ => {
                        if let Some(s) = event.text {
                            for c in s.chars() {
                                d.m.edit.as_mut().unwrap().input(c);
                            }
                        }
                    }
                }
                d.redraw();
            }
            WindowEvent::KeyboardInput { event, .. }
                if event.state.is_pressed()
                    && event.physical_key == PhysicalKey::Code(KeyCode::Escape)
                    && d.m.menu.is_none() =>
            {
                el.exit()
            }
            WindowEvent::KeyboardInput { event, .. } if event.state.is_pressed() => {
                if let PhysicalKey::Code(k) = event.physical_key
                    && (!event.repeat || matches!(k, KeyCode::ArrowLeft | KeyCode::ArrowRight))
                {
                    d.key(k)
                }
            }
            WindowEvent::CursorMoved { position, .. } => d.motion(Point::new(
                position.x as f32 / d.scale(),
                position.y as f32 / d.scale(),
            )),
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } if d.hot() == Some(Rotate) => d.activate(Rotate),
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } => d.press(),
            WindowEvent::MouseInput {
                state: ElementState::Released,
                button: MouseButton::Left,
                ..
            }
            | WindowEvent::Focused(false) => {
                d.capture = None;
                d.redraw();
            }
            WindowEvent::MouseWheel { delta, .. } => d.wheel(match delta {
                MouseScrollDelta::LineDelta(_, y) => y,
                MouseScrollDelta::PixelDelta(p) => p.y as f32 / (40. * d.scale()),
            }),
            WindowEvent::Occluded(false) => d.redraw(),
            _ => {}
        }
    }
    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        if let Some(d) = &mut self.desktop {
            match d.tick() {
                Ok(t) => el.set_control_flow(ControlFlow::WaitUntil(Instant::now() + t)),
                Err(e) => self.fail(el, e),
            }
        }
    }
}
/// 在当前线程运行原生窗口事件循环。
pub fn run(options: Options) -> Result<()> {
    let mut app = App {
        desktop: None,
        options,
        error: None,
    };
    EventLoop::new()?.run_app(&mut app)?;
    app.error.map_or(Ok(()), Err)
}
