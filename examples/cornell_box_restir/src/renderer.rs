use crate::{Options, Result};
use cornell_box_scene as scene;
use laser_vulkan::{FrameStatus, RayDispatch, TriangleScene};
use laser_window::winit::{dpi::PhysicalSize, window::Window};
use restir_experiment::program as experiment;
use restir_pt::{Camera, Params};
use std::path::Path;

pub struct Renderer {
    pub gpu: RayDispatch,
    pub position: [f32; 3],
    pub yaw: f32,
    pub pitch: f32,
    previous: Option<Camera>,
    frame: u32,
    accumulated: u32,
    seed: u32,
    raw_frames: bool,
    conditional_paired: bool,
    paths: Option<u32>,
    slots: u32,
    light: u32,
    bounces: u32,
}
fn vec4(v: [f32; 3]) -> [f32; 4] {
    [v[0], v[1], v[2], 0.]
}
impl Renderer {
    pub fn new(o: &Options, window: Option<Window>) -> Result<Self> {
        let size = window
            .as_ref()
            .map_or(PhysicalSize::new(o.width, o.height), Window::inner_size);
        let triangles = scene::triangles().collect::<Vec<_>>();
        let light = triangles
            .iter()
            .position(|t| t[0][3] as u32 == scene::LIGHT)
            .ok_or("missing area light")? as u32;
        let materials = scene::spectra::rgb_materials();
        let (storage, program, param_size) = if o.conditional_paired || o.conditional_split {
            (
                experiment::scene_storage(&materials),
                if o.conditional_split {
                    experiment::split_program()
                } else {
                    experiment::program(false, false, true)
                },
                size_of::<experiment::Params>(),
            )
        } else {
            (
                restir_pt::scene_storage(&materials),
                restir_pt::program(),
                size_of::<Params>(),
            )
        };
        let display = (window.is_some()
            || o.output
                .as_deref()
                .is_some_and(|p| laser_capture::extension_is(p, "png")))
        .then_some(laser_vulkan::DisplayProgram {
            spirv: drt::DisplayTransform::Reinhard.spirv(),
            entry: c"display_main",
            workgroup: [8.try_into()?; 2],
            debug_info: drt::DISPLAY_DEBUG_INFO,
        });
        let gpu = RayDispatch::new(
            window,
            size,
            o.validate,
            TriangleScene {
                triangles: &triangles,
                storage: &storage,
            },
            program,
            param_size,
            display,
        )?;
        let mut r = Self {
            gpu,
            position: scene::CAMERA_ORIGIN,
            yaw: 0.,
            pitch: 0.,
            previous: None,
            frame: 0,
            accumulated: 0,
            seed: o.seed,
            raw_frames: o.frames_dir.is_some() || o.no_accumulation,
            conditional_paired: o.conditional_paired,
            paths: o.conditional_split.then(|| o.paths.unwrap_or(8)),
            slots: 0,
            light,
            bounces: o.bounces,
        };
        r.allocate()?;
        Ok(r)
    }
    fn allocate(&mut self) -> Result<()> {
        self.previous = None;
        self.accumulated = 0;
        if !self.gpu.is_minimized() && self.paths.is_none() {
            let (w, h) = self.gpu.extent();
            let workspace = if self.conditional_paired {
                experiment::workspace
            } else {
                restir_pt::workspace
            };
            let (slots, bytes) =
                workspace(w.try_into()?, h.try_into()?).ok_or("unsupported workspace extent")?;
            self.gpu.allocate_shader_history(bytes)?;
            self.slots = slots;
        }
        Ok(())
    }
    pub fn resize(&mut self, size: PhysicalSize<u32>) -> Result<()> {
        self.gpu.resize(size)?;
        self.allocate()
    }
    /// 切换显示累积并清空显示计数，保留 reservoir 历史。
    pub fn toggle_accumulation(&mut self) {
        self.raw_frames = !self.raw_frames;
        self.accumulated = 0;
    }
    /// 返回当前算法与显示模式的窗口标题。
    pub fn title(&self) -> String {
        let algorithm = if self.paths.is_some() {
            "Conditional split QMC"
        } else if self.conditional_paired {
            "Conditional + Paired Histogram"
        } else {
            "ReSTIR PT"
        };
        let display = if self.raw_frames {
            "single frame"
        } else {
            "accumulating"
        };
        format!("Cornell Box | {algorithm} | {display} (F) | WASD + RMB")
    }
    pub fn reset(&mut self) {
        self.previous = None;
        self.accumulated = 0;
    }
    /// 重置历史和随机样本编号，供确定性轨迹重放使用。
    pub fn restart_sequence(&mut self) {
        self.reset();
        self.frame = 0;
    }
    /// 当前机位均值实际包含的帧数。
    pub fn accumulation_count(&self) -> u32 {
        self.accumulated
    }
    /// 在初始姿态和 camera_walk 的第二个移动位置之间插值。
    pub fn set_walk_fraction(&mut self, t: f32) {
        self.position = scene::CAMERA_ORIGIN;
        self.yaw = 0.;
        self.move_camera(40. * t, 25. * t, 0.);
        self.yaw = 0.04;
        self.move_camera(40. * t, 25. * t, 0.);
        self.yaw = 0.08 * t;
    }
    fn camera(&self) -> Camera {
        let (w, h) = self.gpu.extent();
        let (s, c) = self.yaw.sin_cos();
        let (p, q) = self.pitch.sin_cos();
        let t = scene::CAMERA_UP[1];
        let k = t * w as f32 / h as f32;
        Camera {
            origin: vec4(self.position),
            forward: [-s * q, p, c * q, 0.],
            right: [-c * k, 0., -s * k, 0.],
            up: [s * p * t, q * t, -c * p * t, 0.],
        }
    }
    pub fn move_camera(&mut self, forward: f32, right: f32, up: f32) {
        let c = self.camera();
        let (s, k) = self.yaw.sin_cos();
        for i in 0..3 {
            self.position[i] +=
                c.forward[i] * forward + [-k, 0., -s][i] * right + [0., 1., 0.][i] * up;
        }
    }
    pub fn render(&mut self) -> Result<bool> {
        if self.gpu.is_minimized() {
            return Ok(false);
        }
        let camera = self.camera();
        let count = if !self.raw_frames && self.previous == Some(camera) {
            self.accumulated
        } else {
            0
        };
        let params = Params {
            camera,
            previous: self.previous.unwrap_or(camera),
            frame: [
                self.frame,
                self.previous.is_some() as u32,
                self.bounces,
                self.seed,
            ],
            layout: [self.slots, scene::MATERIAL_COUNT as u32, self.light, count],
            corner: vec4(scene::LIGHT_CORNER),
            edge_u: vec4(scene::LIGHT_EDGE_U),
            edge_v: vec4(scene::LIGHT_EDGE_V),
        };
        let conditional_params;
        let uniforms = if self.conditional_paired || self.paths.is_some() {
            let (width, height) = self.gpu.extent();
            // Conditional 复用的是同像素的二次支持点；相机变化时重新建立支持点历史。
            conditional_params = experiment::Params {
                camera: bytemuck::cast(camera),
                previous: bytemuck::cast(params.previous),
                frame: [
                    self.frame,
                    u32::from(self.previous == Some(camera)),
                    self.bounces - 1,
                    self.seed,
                ],
                layout: params.layout,
                corner: params.corner,
                edge_u: params.edge_u,
                edge_v: params.edge_v,
                mode: [
                    experiment::CONDITIONAL_PAIRED,
                    width.try_into()?,
                    0,
                    self.paths.unwrap_or(1),
                ],
                tuning: [5, 0, height.try_into()?, 0],
            };
            bytemuck::bytes_of(&conditional_params)
        } else {
            bytemuck::bytes_of(&params)
        };
        match self.gpu.submit(uniforms)? {
            FrameStatus::Submitted => {
                self.previous = Some(camera);
                self.frame = self.frame.wrapping_add(1);
                self.accumulated = count.saturating_add(1);
                Ok(true)
            }
            FrameStatus::TargetsRecreated => {
                self.allocate()?;
                Ok(false)
            }
            FrameStatus::Skipped => Ok(false),
        }
    }
    pub fn finish(&mut self, path: Option<&Path>) -> Result<()> {
        if self.previous.is_none() {
            return Ok(());
        }
        let (w, h) = self.gpu.extent();
        let image = laser_capture::Image::from_rgba32f(w, h, &self.gpu.read_hdr()?)?;
        let mut sum = 0.;
        for v in image.pixels.iter().flatten() {
            if !v.is_finite() || *v < 0. {
                return Err("invalid HDR radiance".into());
            }
            sum += f64::from(*v);
        }
        if sum == 0. {
            return Err("empty HDR image".into());
        }
        println!(
            "{}x{} frame={} accumulated={} mean={:.6}",
            w,
            h,
            self.frame,
            self.accumulated,
            sum / (3 * image.pixels.len()) as f64
        );
        if let Some(path) = path {
            if laser_capture::extension_is(path, "png") {
                laser_capture::write_png(path, w, h, &self.gpu.read_display()?)?;
            } else {
                image.write(path)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires a hardware Vulkan ray tracing device and validation layer"]
    fn moving_camera_and_history_reset() -> Result<()> {
        let options = Options {
            headless: true,
            conditional_paired: false,
            conditional_split: false,
            paths: None,
            no_accumulation: false,
            validate: true,
            frames: 0,
            width: 97,
            height: 81,
            camera_walk: false,
            motion_budgets: None,
            motion_duration_ms: None,
            output: None,
            frames_dir: None,
            seed: 0x9152,
            bounces: 10,
        };
        let mut r = Renderer::new(&options, None)?;
        for _ in 0..8 {
            assert!(r.render()?);
        }
        let original = r.gpu.read_hdr()?;
        r.move_camera(50., 30., 0.);
        r.yaw = 0.12;
        assert!(r.render()?);
        assert_eq!(r.accumulated, 1);
        let shifted = r.gpu.read_hdr()?;
        assert_ne!(original, shifted);
        // 固定帧种子，只切换历史，验证接受的路径实际影响了当前输出。
        r.frame -= 1;
        r.reset();
        assert!(r.render()?);
        assert_ne!(shifted, r.gpu.read_hdr()?);
        let fresh = r.gpu.read_hdr()?;
        r.frame -= 1;
        r.reset();
        assert!(r.render()?);
        assert_eq!(fresh, r.gpu.read_hdr()?);
        r.resize(PhysicalSize::new(113, 65))?;
        assert!(r.render()?);
        assert_eq!(r.accumulated, 1);
        r.finish(None)?;
        r.gpu.close()?;
        Ok(())
    }
}
