//! 业务状态只在事件阶段改变，布局只读。
use crate::{DisplayOutput, browser, distribution::*, gpu::*, image_io};
use anyhow::{Context, Result, ensure};
use render2d::Point;
use std::{
    path::{Path, PathBuf},
    time::SystemTime,
};
use ui::desk::Hit;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    Open,
    Folder,
    Signals,
    Ramp,
    Trajectory,
    Previous,
    Next,
    File(usize),
    Strip,
    Image,
    Analysis,
    Compare,
    Swap,
    Center,
    Split,
    Pan,
    Rotate,
    Space(ColorSpace),
    Fit,
    Actual,
    Left,
    Right,
    Choose(DrtKind),
    Dismiss,
    Reload,
    Reset,
    ResetAll,
    Source,
    Anomalies,
    Auto,
    Value(Knob),
    Edit(Knob),
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Knob {
    Exposure,
    Headroom,
    Slope,
    Start,
    Reach,
    Gamut,
    Hue,
    Shadow,
    Highlight,
    Pivot,
    Contrast,
    Toe,
    Shoulder,
}
pub struct Control(pub Knob, pub &'static str, pub f32, pub [f32; 2]);
pub struct Model {
    pub gpu: DrtGpu,
    pub display: DisplayOutput,
    pub automatic: bool,
    pub source: String,
    pub files: Vec<PathBuf>,
    pub index: Option<usize>,
    pub strip: bool,
    pub first: usize,
    pub analysis: bool,
    pub compare: bool,
    pub right: DrtKind,
    pub split: f32,
    pub space: ColorSpace,
    pub rotation: [f32; 2],
    pub zoom: Option<f32>,
    pub pan: Point,
    pub anomalies: bool,
    pub ev: f32,
    pub edit: Option<ui::desk::NumberEdit<Knob>>,
    pub menu: Option<Action>,
    pub scroll: f32,
    pub status: String,
    pub error: bool,
    ok: OklabAcesParameters,
    rgb: ReinhardParameters,
    agx: LogSigmoidParameters,
    modified: [Option<SystemTime>; DrtKind::ALL.len()],
}
fn shader(k: DrtKind) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("shaders")
        .join(k.shader_file())
}
fn stamp(k: DrtKind) -> Option<SystemTime> {
    shader(k).metadata().ok()?.modified().ok()
}
impl DisplayOutput {
    /// 返回表面支持的峰值控制上限。
    pub fn maximum(self) -> f32 {
        if self.hdr_surface {
            self.detected_headroom.unwrap_or(16.).clamp(1., 64.)
        } else {
            1.
        }
    }
    fn default_peak(self) -> f32 {
        self.detected_headroom
            .unwrap_or(1.)
            .clamp(1., self.maximum())
    }
}
impl Model {
    /// 创建单一窗口持有的业务状态。
    pub fn new(state: &RenderState, display: DisplayOutput) -> Result<Self> {
        let mut gpu = DrtGpu::new(state, image_io::test_pattern(1280, 720))?;
        gpu.set_hdr_headroom(display.default_peak());
        Ok(Self {
            gpu,
            display,
            automatic: true,
            source: "Exposure ramp".into(),
            files: vec![],
            index: None,
            first: 0,
            strip: false,
            analysis: false,
            compare: false,
            right: DrtKind::Aces20,
            split: 0.5,
            space: ColorSpace::Srgb,
            rotation: [DEFAULT_YAW, DEFAULT_PITCH],
            zoom: None,
            pan: Point::new(0., 0.),
            anomalies: false,
            ev: 0.,
            edit: None,
            menu: None,
            scroll: 0.,
            status: String::new(),
            error: false,
            ok: Default::default(),
            rgb: Default::default(),
            agx: Default::default(),
            modified: DrtKind::ALL.map(stamp),
        })
    }
    /// 刷新显示约束，保留仍在范围内的手动设定。
    pub fn display_changed(&mut self, display: DisplayOutput) {
        self.edit = None;
        self.display = display;
        self.gpu.set_hdr_headroom(if self.automatic {
            display.default_peak()
        } else {
            self.gpu.output_headroom().min(display.maximum())
        });
    }
    /// 扫描成功后才替换文件夹索引。
    pub fn scan(&mut self, path: &Path) -> Result<()> {
        let mut files: Vec<_> = path
            .read_dir()?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| browser::is_supported_image(p) && p.is_file())
            .collect();
        ensure!(!files.is_empty(), "no supported images in folder");
        files.sort();
        self.files = files;
        self.first = 0;
        self.index = None;
        self.strip = true;
        Ok(())
    }
    /// 成功上传图像后同步提交名称、索引与适配视图。
    pub fn replace(
        &mut self,
        name: String,
        image: image_io::LinearImage,
        index: Option<usize>,
    ) -> Result<()> {
        self.gpu.set_image(image)?;
        self.index = index;
        self.source = name;
        self.status.clear();
        self.error = false;
        self.fit();
        Ok(())
    }
    /// 记录最近一次错误，完整上下文输出到终端。
    pub fn report(&mut self, e: anyhow::Error) {
        eprintln!("{e:#}");
        self.status = format!("{e:#}").lines().next().unwrap_or("Error").into();
        self.error = true;
    }
    /// 检查可见变换的文件时间，返回是否发生重载尝试。
    pub fn reload(&mut self, force: bool) -> bool {
        let a = self.gpu.active_drt();
        let mut changed = false;
        let mut error = None;
        for k in std::iter::once(a).chain((self.compare && self.right != a).then_some(self.right)) {
            let time = stamp(k);
            if !force && self.modified[k.index()] == time {
                continue;
            }
            self.modified[k.index()] = time;
            changed = true;
            if let Err(e) = self
                .gpu
                .reload_shader(k, &shader(k))
                .with_context(|| format!("Shader error in {}", k.label()))
            {
                error = Some(e);
            }
        }
        if let Some(e) = error {
            self.report(e)
        } else if changed {
            self.error = false;
            self.status = "Shaders reloaded".into();
        }
        changed
    }
    fn fit(&mut self) {
        self.zoom = None;
        self.pan = Point::new(0., 0.);
    }
    /// 构造当前曲线的滑杆值和合法范围。
    pub fn controls(&self) -> Vec<Control> {
        use Knob::*;
        let peak = self.gpu.output_headroom();
        match self.gpu.active_drt() {
            DrtKind::OklabAces => {
                let v = self.ok;
                vec![
                    Control(Slope, "Linear slope", v.linear_slope, [0.1, 4.]),
                    Control(
                        Start,
                        "Compression start",
                        v.compression_start,
                        [0., v.maximum_compression_start()],
                    ),
                    Control(
                        Reach,
                        "Highlight reach",
                        v.curve_for_headroom(peak).highlight_reach_ev(),
                        v.highlight_reach_range(peak),
                    ),
                ]
            }
            DrtKind::RgbReinhard => {
                let v = self.rgb;
                vec![
                    Control(Slope, "Linear slope", v.linear_slope, [0.1, 4.]),
                    Control(
                        Start,
                        "Compression start",
                        v.compression_start,
                        [0., v.maximum_compression_start()],
                    ),
                    Control(
                        Reach,
                        "Highlight reach",
                        v.highlight_reach_ev,
                        [v.minimum_highlight_reach_ev(), 20.],
                    ),
                    Control(Gamut, "Gamut compression", v.gamut_compression, [0., 0.8]),
                    Control(Hue, "Hue retention", v.hue_retention, [0., 1.]),
                ]
            }
            DrtKind::AgxS2O3 => {
                let v = self.agx;
                vec![
                    Control(Shadow, "Shadow reach", v.shadow_ev, [-20., -1.]),
                    Control(Highlight, "Highlight reach", v.highlight_ev, [1., 20.]),
                    Control(Pivot, "Output middle gray", v.output_pivot, [0.1, 0.9]),
                    Control(
                        Contrast,
                        "Mid contrast",
                        v.pivot_slope,
                        [v.minimum_pivot_slope() + 0.001, 32.],
                    ),
                    Control(Toe, "Toe power", v.toe_power, [1., 8.]),
                    Control(Shoulder, "Shoulder power", v.shoulder_power, [1., 8.]),
                    Control(Gamut, "Gamut compression", v.gamut_compression, [0., 0.8]),
                ]
            }
            _ => vec![],
        }
    }
    /// 提交有效数值，非法输入保持业务状态不变。
    pub fn commit(&mut self) {
        if let Some(edit) = self.edit.take()
            && let Some(v) = edit.value()
        {
            self.value(edit.key, v)
        }
    }
    fn value(&mut self, k: Knob, v: f32) {
        use Knob::*;
        match k {
            Exposure => {
                self.ev = (v * 100.).round() / 100.;
                self.gpu.set_exposure(self.ev);
                return;
            }
            Headroom => {
                self.automatic = false;
                self.gpu.set_hdr_headroom(v);
                return;
            }
            _ => {}
        }
        match self.gpu.active_drt() {
            DrtKind::OklabAces => {
                match k {
                    Slope => self.ok.linear_slope = v,
                    Start => self.ok.compression_start = v,
                    Reach => self
                        .ok
                        .set_highlight_reach_ev(v, self.gpu.output_headroom()),
                    _ => return,
                }
                self.ok.constrain();
                self.gpu.set_oklab_aces_parameters(self.ok);
            }
            DrtKind::RgbReinhard => {
                match k {
                    Slope => self.rgb.linear_slope = v,
                    Start => self.rgb.compression_start = v,
                    Reach => self.rgb.highlight_reach_ev = v,
                    Gamut => self.rgb.gamut_compression = v,
                    Hue => self.rgb.hue_retention = v,
                    _ => return,
                }
                self.rgb.constrain();
                self.gpu.set_rgb_reinhard_parameters(self.rgb);
            }
            DrtKind::AgxS2O3 => {
                match k {
                    Shadow => self.agx.shadow_ev = v,
                    Highlight => self.agx.highlight_ev = v,
                    Pivot => self.agx.output_pivot = v,
                    Contrast => self.agx.pivot_slope = v,
                    Toe => self.agx.toe_power = v,
                    Shoulder => self.agx.shoulder_power = v,
                    Gamut => self.agx.gamut_compression = v,
                    _ => return,
                }
                self.agx.constrain();
                self.gpu.set_agx_s2o3_parameters(self.agx);
            }
            _ => {}
        }
    }
    /// 按捕获时的几何路由拖动。
    pub fn drag(&mut self, h: Hit<Action>, p: Point, delta: Point) {
        use Action::*;
        match h.action {
            Value(k) => self.value(k, h.value(p)),
            Split => self.split = h.value(p).clamp(0.01, 0.99),
            Rotate => {
                self.rotation[0] += delta.x * 0.012;
                self.rotation[1] = (self.rotation[1] + delta.y * 0.012).clamp(-1.57, 1.57);
            }
            Pan => {
                self.pan.x += delta.x;
                self.pan.y += delta.y;
            }
            _ => {}
        }
    }
    /// 按事件顺序处理已经命中的单个命令。
    pub fn apply(&mut self, a: Action) -> Result<()> {
        use Action::*;
        self.edit = None;
        let menu = self.menu.take();
        match a {
            Edit(k) => {
                let c = match k {
                    Knob::Headroom => Some(Control(
                        k,
                        "",
                        self.gpu.output_headroom(),
                        [1., self.display.maximum()],
                    )),
                    Knob::Exposure => Some(Control(k, "", self.ev, [-20., 20.])),
                    _ => self.controls().into_iter().find(|v| v.0 == k),
                };
                if let Some(Control(_, _, v, range)) = c {
                    self.edit = Some(ui::desk::NumberEdit::new(k, v, range));
                }
            }
            Signals | Left | Right => self.menu = Some(a),
            Ramp => self.replace(
                "Exposure ramp".into(),
                image_io::test_pattern(1280, 720),
                None,
            )?,
            Trajectory => self.replace(
                "Color trajectories".into(),
                image_io::color_trajectory_pattern(2048, 976),
                None,
            )?,
            Strip => self.strip = !self.strip,
            Image => self.analysis = false,
            Analysis => self.analysis = true,
            Compare => {
                self.compare = !self.compare;
                if self.right == self.gpu.active_drt() {
                    self.right = if self.right == DrtKind::Aces20 {
                        DrtKind::OklabAces
                    } else {
                        DrtKind::Aces20
                    };
                }
                self.gpu
                    .set_comparison_drt(self.compare.then_some(self.right));
            }
            Swap => {
                let left = self.gpu.active_drt();
                self.gpu.set_drt(self.right);
                self.right = left;
                self.gpu.set_comparison_drt(Some(left));
            }
            Center | Split => self.split = 0.5,
            Rotate => self.rotation = [DEFAULT_YAW, DEFAULT_PITCH],
            Space(c) => self.space = c,
            Fit | Pan => self.fit(),
            Actual => {
                self.fit();
                self.zoom = Some(1.);
            }
            Choose(k) => {
                if menu == Some(Right) {
                    self.right = k;
                    self.gpu.set_comparison_drt(Some(k));
                } else {
                    self.gpu.set_drt(k);
                }
            }
            Reload => {
                self.reload(true);
            }
            ResetAll => {
                self.ev = 0.;
                self.anomalies = false;
                self.ok = Default::default();
                self.rgb = Default::default();
                self.agx = Default::default();
                self.gpu.reset_parameters();
            }
            Reset => match self.gpu.active_drt() {
                DrtKind::OklabAces => {
                    self.ok = Default::default();
                    self.gpu.set_oklab_aces_parameters(self.ok);
                }
                DrtKind::RgbReinhard => {
                    self.rgb = Default::default();
                    self.gpu.set_rgb_reinhard_parameters(self.rgb);
                }
                DrtKind::AgxS2O3 => {
                    self.agx = Default::default();
                    self.gpu.set_agx_s2o3_parameters(self.agx);
                }
                _ => {}
            },
            Value(Knob::Exposure) => self.value(Knob::Exposure, 0.),
            Anomalies => {
                self.anomalies = !self.anomalies;
                self.gpu.set_show_anomalies(self.anomalies);
            }
            Auto => {
                self.automatic = true;
                self.display_changed(self.display);
            }
            _ => {}
        }
        Ok(())
    }
}
