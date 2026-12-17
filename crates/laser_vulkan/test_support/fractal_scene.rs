//! 仅离屏选择的分形压力场景。复用交互示例的取景、调色、采样前缀和面板。
//! 固定统计栏的内容，避免同一帧因实测时间变化而改变图元与哈希。
#[allow(dead_code, unused_imports)]
#[path = "../examples/fractals/art.rs"]
mod art;
#[allow(dead_code)]
#[path = "../examples/fractals/controls.rs"]
mod controls;
#[allow(dead_code)]
#[path = "../examples/fractals/stats.rs"]
mod stats;
use super::overlay::{Result, SIZE};
use art::Kind;
use controls::{Input, Mark, State};
use render2d::{DrawList, Rect, text::TextSystem};
use stats::Stats;

pub(super) struct Scene {
    pub(super) scale: f32,
    size: [u32; 2],
    state: State,
    orbit: bool,
    list: DrawList,
    screen: Rect,
    stats: Stats,
    visible: usize,
    built: bool,
}
impl Scene {
    pub(super) fn new(name: &str, motion: &str) -> Result<Self> {
        let mut state = State::default();
        state.kind = match name {
            "tree" => Kind::Tree,
            "fern" => Kind::Fern,
            "dragon" => Kind::Dragon,
            _ => return Err("unknown fractal".into()),
        };
        state.configure_fern()?;
        let orbit = match motion {
            "static" => false,
            "orbit" => true,
            _ => return Err("fractals require static or orbit motion".into()),
        };
        let diagnostic = state.kind == Kind::Fern && !matches!(state.mark, Mark::Grid);
        let default = if state.kind != Kind::Fern || diagnostic {
            12
        } else {
            18
        };
        let level = super::count("LASER_LEVEL", default)?;
        state.set_level(level.try_into()?);
        if state.params().level as usize != level {
            return Err("invalid LASER_LEVEL".into());
        }
        state.clean = super::count("LASER_CLEAN", 0)? != 0;
        let size = match std::env::var("LASER_FRACTAL_SIZE").as_deref() {
            Ok("3840x2054") => [3840, 2054],
            Ok("1440x900") => [1440, 900],
            Ok("3840x2160") | Err(_) => SIZE,
            _ => return Err("unsupported LASER_FRACTAL_SIZE".into()),
        };
        let default_scale = if size[0] == SIZE[0] { 1.5 } else { 1. };
        let scale =
            std::env::var("LASER_FRACTAL_SCALE").map_or(Ok(default_scale), |x| x.parse::<f32>())?;
        if !(1.0..=2.).contains(&scale) || size[1] as f32 / scale < 680. {
            return Err("unsupported LASER_FRACTAL_SCALE".into());
        }
        eprintln!(
            "{name} scale={scale} level={level} extent={size:?} motion={motion} clean={} renderer=jump mark={:?} width={}",
            state.clean,
            state.mark,
            state.params().width
        );
        Ok(Self {
            scale,
            size,
            state,
            orbit,
            list: DrawList::new(),
            screen: Rect::new(0., 0., size[0] as f32 / scale, size[1] as f32 / scale),
            stats: Stats::new(),
            visible: 0,
            built: false,
        })
    }
    // 将 f32 逻辑输入提升到 f64 检查乘积，避免一次 f32 舍入掩盖 mad 减去格原点后的残差。
    pub(super) fn describe(&self) {
        if self.state.kind != Kind::Fern {
            return;
        }
        let mut off = 0usize;
        let mut snapped = 0usize;
        let mut max_delta = 0f64;
        let mut count = 0usize;
        let view = self.state.view(self.screen);
        let mut cells = vec![0u32; self.size[0] as usize * self.size[1] as usize];
        for s in self.list.shapes().iter().skip(1).take(self.visible) {
            let r = s.rect;
            let x = (r.x + 0.5 * r.width) * self.scale;
            let y = (r.y + 0.5 * r.height) * self.scale;
            if (0.0..self.size[0] as f32).contains(&x) && (0.0..self.size[1] as f32).contains(&y) {
                cells[y as usize * self.size[0] as usize + x as usize] += 1;
            }
            count += 1;
            for value in [r.x, r.y] {
                let u = f64::from(value) * f64::from(self.scale) * 4.;
                let delta = (u - u.round()).abs() * 0.25;
                max_delta = max_delta.max(delta);
                off += usize::from(delta != 0.);
                let v = value * self.scale * 4.;
                snapped += usize::from(v == v.round());
            }
        }
        let peak = cells.into_iter().max().unwrap_or(0);
        eprintln!(
            "fern points={count} max_centers_per_pixel={peak} xy_off_grid={off}/{} xy_on_grid_after_f32_mul={snapped} max_delta_px={max_delta:.9} view={view:?}",
            count * 2
        );
    }
    pub(super) fn size(&self) -> [u32; 2] {
        self.size
    }
    pub(super) fn gpu_tree(&mut self, n: usize) -> Result<laser_vulkan::SquareTree> {
        if self.state.kind != Kind::Tree || !self.state.clean {
            return Err("LASER_GPU_TREE requires tree and LASER_CLEAN=1".into());
        }
        self.state.phase = if self.orbit {
            (n % 480) as f32 * (std::f32::consts::TAU / 480.)
        } else {
            0.
        };
        Ok(art::tree_params(self.screen, &self.state, self.scale))
    }
    pub(super) fn frame(
        &mut self,
        n: usize,
        filter: render2d_gpu::ReconstructionFilter,
        text: &mut TextSystem,
    ) -> &DrawList {
        if !self.built || n == 0 || self.orbit {
            self.built = true;
            self.state.filter = filter;
            self.state.phase = if self.orbit {
                (n % 480) as f32 * (std::f32::consts::TAU / 480.)
            } else {
                0.
            };
            self.visible = controls::draw(
                &mut self.list,
                text,
                &mut Vec::new(),
                Input {
                    screen: self.screen,
                    scale: self.scale,
                    hot: None,
                },
                &self.state,
                &self.stats,
            );
        }
        &self.list
    }
}
