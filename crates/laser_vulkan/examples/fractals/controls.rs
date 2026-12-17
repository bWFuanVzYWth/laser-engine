//! 布局、命中与绘制共用一份逻辑坐标；模型只在事件阶段更新。
use super::{
    Stats,
    art::{self, Kind, Params},
};
use render2d::{Color, DrawList, Point, Rect, text::TextSystem};
use render2d_gpu::ReconstructionFilter;
use ui::desk::{Hit, Panel, gray};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Choose(Kind),
    Play,
    Settings,
    Reset,
    Level,
    Less,
    More,
    Angle,
    Width,
    Speed,
    Palette(usize),
    Filter,
    Pan,
    Fit,
}
use Action::*;

#[derive(Clone, Copy, Default, Debug)]
pub(super) enum Mark {
    #[default]
    Grid,
    Square,
    Circle,
    GridCircle,
}
pub(super) struct State {
    pub mark: Mark,
    pub kind: Kind,
    params: [Params; 3],
    pub playing: bool,
    pub expanded: bool,
    pub clean: bool,
    pub phase: f32,
    pub speed: f32,
    pub filter: ReconstructionFilter,
    pub pan: Point,
    pub zoom: f32,
}
impl Default for State {
    fn default() -> Self {
        Self {
            kind: Kind::Tree,
            params: Kind::ALL.map(Kind::preset),
            mark: Mark::Grid,
            playing: true,
            expanded: true,
            clean: false,
            phase: 0.,
            speed: 1.,
            filter: ReconstructionFilter::Mitchell,
            pan: Point::new(0., 0.),
            zoom: 1.,
        }
    }
}
impl State {
    pub(super) fn device_tree(&self, filter: ReconstructionFilter) -> bool {
        self.clean && self.kind == Kind::Tree && filter == ReconstructionFilter::Mitchell
    }
    // 交互和离屏使用相同的点形态与宽度，切换图案不改变压力输入。
    pub(super) fn configure_fern(&mut self) -> Result<(), &'static str> {
        self.mark = match std::env::var("LASER_FERN_MARK").as_deref() {
            Ok("circle") => Mark::Circle,
            Ok("square") => Mark::Square,
            Ok("grid-circle") => Mark::GridCircle,
            Ok("grid") | Err(_) => Mark::Grid,
            _ => return Err("invalid LASER_FERN_MARK"),
        };
        let p = &mut self.params[Kind::Fern as usize];
        if !matches!(self.mark, Mark::Grid) {
            p.width = 1.55;
        }
        if let Ok(v) = std::env::var("LASER_POINT_SIZE") {
            p.width = v.parse().map_err(|_| "invalid LASER_POINT_SIZE")?;
            if !(0.4..=2.).contains(&p.width) {
                return Err("invalid LASER_POINT_SIZE");
            }
        }
        Ok(())
    }
    pub(super) fn params(&self) -> Params {
        self.params[self.kind as usize]
    }
    pub(super) fn set_level(&mut self, n: u32) {
        let [a, b] = self.kind.levels();
        self.params[self.kind as usize].level = n.clamp(a, b);
    }
    pub(super) fn click(&mut self, a: Action) {
        match a {
            Choose(k) => {
                self.kind = k;
                self.click(Fit);
            }
            Play => self.playing = !self.playing,
            Settings => self.expanded = !self.expanded,
            Filter => {
                self.filter = if self.filter == ReconstructionFilter::Box {
                    ReconstructionFilter::Mitchell
                } else {
                    ReconstructionFilter::Box
                }
            }
            Reset => {
                self.params[self.kind as usize] = self.kind.preset();
                self.phase = 0.;
                self.speed = 1.;
                self.click(Fit);
            }
            Fit => {
                self.pan = Point::new(0., 0.);
                self.zoom = 1.;
            }
            Less => self.set_level(self.params().level - 1),
            More => self.set_level(self.params().level + 1),
            Palette(i) => self.params[self.kind as usize].palette = i,
            _ => {}
        }
    }
    pub(super) fn drag(&mut self, hit: Hit<Action>, p: Point, delta: Point) {
        let v = hit.value(p);
        let params = &mut self.params[self.kind as usize];
        match hit.action {
            Level => params.level = v.round() as u32,
            Angle => params.angle = v,
            Width => params.width = v,
            Speed => self.speed = v,
            Pan => {
                self.pan.x += delta.x;
                self.pan.y += delta.y;
            }
            _ => {}
        }
    }
    pub(super) fn view(&self, screen: Rect) -> Rect {
        if self.clean {
            return screen;
        }
        Rect::new(
            0.,
            62.,
            screen.width - if self.expanded { 294. } else { 0. },
            screen.height - 106.,
        )
    }
    pub(super) fn zoom_at(&mut self, p: Point, view: Rect, steps: f32) {
        let zoom = (self.zoom * 1.15f32.powf(steps))
            .clamp(if self.kind == Kind::Fern { 0.75 } else { 0.35 }, 4.);
        self.pan.x += (p.x - view.x - view.width * 0.5 - self.pan.x) * (1. - zoom / self.zoom);
        self.pan.y += (p.y - view.y - view.height * 0.5 - self.pan.y) * (1. - zoom / self.zoom);
        self.zoom = zoom;
    }
}
fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::srgb8(r, g, b, 255)
}
type Ui<'a> = Panel<'a, Action>;
fn label(ui: &mut Ui, x: f32, y: f32, w: f32, s: &str, size: f32, c: Color) {
    ui.label(Rect::new(x, y, w, 22.), s, size, 0., c);
}
fn panel(ui: &mut Ui, state: &State, view: Rect, stats: &Stats) {
    let r = Rect::new;
    let x = view.right() + 21.;
    let w = 252.;
    let p = state.params();
    let kind = state.kind;
    let dim = rgb(153, 163, 176);
    ui.fill(r(x - 21., view.y, 294., view.height), 0., rgb(26, 29, 35));
    ui.fill(r(x - 21., view.y, 1., view.height), 0., rgb(50, 55, 63));
    let mut y = view.y + 20.;
    label(ui, x, y, w, "Geometry", 16., gray(236));
    ui.button(r(x + w - 62., y - 3., 62., 28.), "Reset", Reset, false);
    y += 42.;
    let [lo, hi] = kind.levels();
    let desc = if kind == Kind::Fern {
        "Points    /    2 ^ n"
    } else {
        "Subdivision"
    };
    ui.slider(
        r(x, y, w, 42.),
        desc,
        Level,
        p.level as f32,
        [lo as f32, hi as f32],
        &format!("{}  /  {}", p.level, hi),
    );
    y += 48.;
    ui.button(r(x, y, 32., 28.), "−", Less, false);
    ui.label(
        r(x + 36., y, w - 72., 28.),
        &format!("{} primitives", grouped(kind.count(p.level))),
        13.,
        0.5,
        gray(223),
    );
    ui.button(r(x + w - 32., y, 32., 28.), "+", More, false);
    y += 43.;
    let [(name, a), (width, b)] = kind.controls();
    let angle = if kind == Kind::Fern {
        format!("{:.3}", p.angle)
    } else {
        format!("{:.1}°", p.angle)
    };
    ui.slider(r(x, y, w, 42.), name, Angle, p.angle, a, &angle);
    y += 54.;
    ui.slider(
        r(x, y, w, 42.),
        width,
        Width,
        p.width,
        b,
        &format!("{:.2}", p.width),
    );
    y += 54.;
    ui.slider(
        r(x, y, w, 42.),
        "Animation speed",
        Speed,
        state.speed,
        [0.1, 3.],
        &format!("{:.2} ×", state.speed),
    );
    y += 54.;
    label(ui, x, y, w, "Palette", 13., gray(210));
    y += 27.;
    for i in 0..3 {
        let slot = r(x + i as f32 * 86., y, 80., 31.);
        ui.hit(slot, Palette(i));
        ui.draw.canvas(ui.clip).border(
            slot,
            5.,
            1.,
            if i == p.palette {
                gray(232)
            } else if ui.hot == Some(Palette(i)) {
                gray(165)
            } else {
                gray(68)
            },
        );
        for j in 0..5 {
            ui.fill(
                r(slot.x + 5. + 14. * j as f32, slot.y + 5., 14., 21.),
                0.,
                art::gradient(i, j as f32 / 4., 255),
            );
        }
    }
    y += 53.;
    ui.fill(r(x, y, w, 1.), 0., gray(59));
    y += 16.;
    label(ui, x, y, w, "Reconstruction", 13., gray(210));
    ui.button(
        r(x + w - 95., y - 3., 95., 29.),
        if state.filter == ReconstructionFilter::Box {
            "Box"
        } else {
            "Mitchell"
        },
        Filter,
        true,
    );
    y += 41.;
    label(ui, x, y, w, "View", 13., gray(210));
    ui.button(
        r(x + w - 95., y - 3., 95., 29.),
        &format!("Fit   {:.0}%", state.zoom * 100.),
        Fit,
        false,
    );
    y += 44.;
    label(ui, x, y, w, "Geometry path", 13., gray(210));
    ui.label(r(x, y, w, 22.), "Jump", 13., 1., ui.accent);
    y += 35.;
    if stats.len == 0 {
        if view.bottom() - y > 95. {
            ui.fill(r(x, y, w, 1.), 0., gray(59));
            for (i, (key, hint)) in [
                ("Space", "Play / pause"),
                ("Tab", "Toggle settings"),
                ("H", "Hide interface"),
            ]
            .into_iter()
            .enumerate()
            {
                let top = y + 14. + i as f32 * 25.;
                label(ui, x, top, w, hint, 13., dim);
                ui.label(r(x, top, w, 22.), key, 12., 1., gray(220));
            }
        }
    } else if view.bottom() - y > 86. {
        ui.fill(r(x, y, w, 1.), 0., gray(59));
        label(ui, x, y + 12., w, "Frame interval", 13., dim);
        ui.label(
            r(x, y + 12., w, 22.),
            &format!("P95  {:.1} ms", stats.p95),
            12.,
            1.,
            gray(202),
        );
        let bars = r(x, y + 42., w, (view.bottom() - y - 76.).clamp(24., 96.));
        ui.fill(bars, 4., rgb(16, 19, 24));
        let span = stats.worst.max(33.33);
        for (i, dt) in stats.history().enumerate() {
            let h = (dt / span * bars.height).min(bars.height);
            if h > 0. {
                ui.fill(
                    r(x + 2. * i as f32, bars.bottom() - h, 1.5, h),
                    0.,
                    if dt > 16.67 {
                        rgb(246, 152, 103)
                    } else {
                        ui.accent
                    },
                );
            }
        }
        ui.fill(
            r(x, bars.bottom() - 16.67 / span * bars.height, w, 1.),
            0.,
            Color::srgb8(255, 255, 255, 55),
        );
        if view.bottom() > bars.bottom() + 28. {
            label(
                ui,
                x,
                bars.bottom() + 5.,
                w,
                &format!("Peak  {:.1} ms     /     {} frames", stats.worst, stats.len),
                12.,
                dim,
            );
        }
    }
}
fn grouped(n: u32) -> String {
    match n {
        0..1000 => n.to_string(),
        1000..1_000_000 => format!("{},{:03}", n / 1000, n % 1000),
        _ => format!("{},{:03},{:03}", n / 1_000_000, n / 1000 % 1000, n % 1000),
    }
}

pub(super) struct Input {
    pub scale: f32,
    pub screen: Rect,
    pub hot: Option<Action>,
}
pub(super) fn draw(
    list: &mut DrawList,
    text: &mut TextSystem,
    hits: &mut Vec<Hit<Action>>,
    input: Input,
    state: &State,
    stats: &Stats,
) -> usize {
    list.clear();
    hits.clear();
    text.begin_epoch(std::iter::empty());
    let screen = input.screen;
    let view = state.view(screen);
    let mut canvas = list.canvas(screen);
    canvas.fill_rect(screen, rgb(12, 16, 23));
    let p = state.params();
    let count = art::draw(list, view, state, input.scale);
    let ui = &mut Panel {
        draw: list,
        text,
        hits,
        clip: screen,
        scale: input.scale,
        hot: input.hot,
        accent: rgb(130, 219, 198),
    };
    ui.hit(view, Pan);
    if state.clean {
        return count;
    }
    let r = Rect::new;
    let w = screen.width;
    let h = screen.height;
    let dim = rgb(156, 169, 185);
    ui.fill(r(0., 0., w, 62.), 0., rgb(24, 27, 32));
    for (i, (x, y, d)) in [(25., 30., 12.), (19., 21., 8.), (35., 21., 8.)]
        .into_iter()
        .enumerate()
    {
        ui.fill(
            r(x, y, d, d),
            1.5,
            art::gradient(p.palette, i as f32 * 0.42, 255),
        );
    }
    label(ui, 57., 19., 140., "Fractal study", 18., gray(240));
    let center = w * 0.5 - 160.;
    for (i, (k, s)) in Kind::ALL
        .into_iter()
        .zip(["Tree", "Fern", "Dragon"])
        .enumerate()
    {
        ui.button(
            r(center + i as f32 * 108., 14., 104., 34.),
            s,
            Choose(k),
            k == state.kind,
        );
    }
    ui.button(
        r(w - 208., 14., 82., 34.),
        if state.playing { "Pause" } else { "Play" },
        Play,
        false,
    );
    ui.button(
        r(w - 120., 14., 100., 34.),
        "Settings",
        Settings,
        state.expanded,
    );
    if state.expanded {
        panel(ui, state, view, stats);
    }
    ui.fill(r(0., h - 44., w, 44.), 0., rgb(23, 26, 32));
    label(ui, 20., h - 34., 189., state.kind.title(), 14., gray(229));
    label(
        ui,
        207.,
        h - 33.,
        185.,
        &format!("{} visible", grouped(count as u32)),
        12.,
        dim,
    );
    let info = if stats.len == 0 {
        "Drag to pan     /     Scroll to zoom     /     0 to fit".to_string()
    } else {
        format!(
            "Build  {:.1}     Prepare  {:.1}     GPU 2D  {:.1} ms      /      {:.1} fps",
            stats.build, stats.prepare, stats.gpu, stats.fps
        )
    };
    ui.label(r(w - 486., h - 34., 466., 22.), &info, 13., 1., ui.accent);
    count
}
