use crate::{Options, Result, RgbParameters};
use cornell_box_scene as scene;
use laser_vulkan::{RayProgram, TriangleScene};
use laser_window::winit::{dpi::PhysicalSize, window::Window};
use std::{
    path::Path,
    sync::{Arc, atomic::Ordering},
};

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    frame: [u32; 4],
    light_emission: [f32; 4],
    camera_origin: [f32; 4],
    camera_forward: [f32; 4],
    camera_right: [f32; 4],
    camera_up: [f32; 4],
    light_corner: [f32; 4],
    light_u: [f32; 4],
    light_v: [f32; 4],
}

pub(super) struct Renderer {
    pub backend: laser_vulkan::RayDispatch,
    pub samples: offline_pt::SampleCount,
    light_emission: [f32; 4],
    seed: u32,
    max_bounces: u32,
}
impl Renderer {
    /// 按示例材质和着色器创建 Cornell 场景及渲染后端。
    pub fn new(
        options: &Options,
        window: Option<Arc<Window>>,
        size: PhysicalSize<u32>,
    ) -> Result<Self> {
        let capture_display = options
            .output
            .as_deref()
            .is_some_and(|p| laser_capture::extension_is(p, "png"));
        let triangles = scene::triangles().collect::<Vec<_>>();
        let materials = match options.rgb_parameters {
            RgbParameters::Legacy => scene::LEGACY_MATERIALS,
            RgbParameters::LampOnly => {
                let mut materials = scene::LEGACY_MATERIALS;
                let light = scene::LIGHT as usize;
                materials[light][1] = scene::spectra::rgb_materials()[light][1];
                materials
            }
            RgbParameters::Calibrated => scene::spectra::rgb_materials(),
            RgbParameters::Independent => scene::spectra::independent_rgb_materials(),
        };
        let scene = TriangleScene {
            triangles: &triangles,
            storage: bytemuck::cast_slice(&materials),
        };
        let program = RayProgram {
            raygen: include_bytes!(concat!(env!("OUT_DIR"), "/raygen_main.spv")),
            miss: include_bytes!(concat!(env!("OUT_DIR"), "/miss_main.spv")),
            closest_hit: include_bytes!(concat!(env!("OUT_DIR"), "/closest_hit_main.spv")),
            specialization: &[],
            debug_info: cfg!(shader_debug_info),
        };
        let display =
            (window.is_some() || capture_display).then_some(laser_vulkan::DisplayProgram {
                spirv: drt::DisplayTransform::Clamp.spirv(),
                entry: c"display_main",
                workgroup: [std::num::NonZeroU32::new(8).unwrap(); 2],
                debug_info: drt::DISPLAY_DEBUG_INFO,
            });
        let backend = laser_vulkan::RayDispatch::new(
            window,
            size,
            options.validate,
            scene,
            program,
            size_of::<Params>(),
            display,
        )?;
        println!(
            "Scene: {} triangles, {} materials; BLAS + TLAS built",
            triangles.len(),
            scene::MATERIAL_COUNT
        );
        Ok(Self {
            backend,
            samples: Default::default(),
            light_emission: materials[scene::LIGHT as usize][1],
            seed: options.seed,
            max_bounces: options.bounces,
        })
    }
    /// 调整渲染尺寸；创建新图像后从首个样本开始累积。
    pub fn resize(&mut self, size: PhysicalSize<u32>) -> Result<()> {
        self.backend.resize(size)?;
        if !self.backend.is_minimized() {
            self.samples = Default::default();
        }
        Ok(())
    }

    /// 提交包含相机和面积光源参数的一帧，返回是否已绘制。
    pub fn render(&mut self) -> Result<bool> {
        if self.backend.is_minimized() {
            return Ok(false);
        }
        let next = self
            .samples
            .next_sample()
            .ok_or("64-bit sample counter exhausted")?;
        let [low, high] = self.samples.words();
        let v4 = |v: [f32; 3]| [v[0], v[1], v[2], 0.0];
        let params = Params {
            frame: [low, self.max_bounces, high, self.seed],
            light_emission: self.light_emission,
            camera_origin: v4(scene::CAMERA_ORIGIN),
            camera_forward: v4(scene::CAMERA_FORWARD),
            camera_right: v4(scene::CAMERA_RIGHT),
            camera_up: v4(scene::CAMERA_UP),
            light_corner: v4(scene::LIGHT_CORNER),
            light_u: v4(scene::LIGHT_EDGE_U),
            light_v: v4(scene::LIGHT_EDGE_V),
        };
        match self.backend.submit(bytemuck::bytes_of(&params))? {
            laser_vulkan::FrameStatus::Submitted => {
                self.samples = next;
                Ok(true)
            }
            laser_vulkan::FrameStatus::TargetsRecreated => {
                self.samples = Default::default();
                Ok(false)
            }
            laser_vulkan::FrameStatus::Skipped => Ok(false),
        }
    }
    /// 检查并报告线性 HDR 结果，可按路径扩展名保存截图。
    pub fn finish(&self, path: Option<&Path>) -> Result<()> {
        let (width, height) = self.backend.extent();
        let hdr = laser_capture::Image::from_rgba32f(width, height, &self.backend.read_hdr()?)?;
        let mut sum = 0.0;
        let mut peak = 0.0f32;
        for &v in hdr.pixels.iter().flatten() {
            if v < 0.0 {
                return Err("negative RGB radiance".into());
            }
            sum += f64::from(v);
            peak = peak.max(v);
        }
        let mean = sum / (3 * hdr.pixels.len()) as f64;
        if mean <= 0.0 {
            return Err("HDR image is black".into());
        }
        println!(
            "{} spp, linear HDR mean={mean:.6}, max={peak:.4}, validation errors={}",
            self.samples.get(),
            laser_vulkan::VALIDATION_ERRORS.load(Ordering::Relaxed)
        );
        if let Some(path) = path {
            if laser_capture::extension_is(path, "png") {
                laser_capture::write_png(path, width, height, &self.backend.read_display()?)?;
            } else {
                hdr.write(path)?;
            }
            println!("Saved {} ({} spp)", path.display(), self.samples.get());
        }
        Ok(())
    }
}
