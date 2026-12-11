use crate::{Options, Result, Scene, Technique, View, prism_scene, water_scene};
use cornell_box_scene as cornell;
use laser_vulkan::{RayProgram, TriangleScene};
use laser_window::winit::{dpi::PhysicalSize, window::Window};
use std::{borrow::Cow, path::Path};

// 4K Water 等时对照中，1 像素的相邻像素噪声相关性低于 2 像素，焦散色斑更少，
// 颗粒观感更接近普通路径追踪。选择该档位意味着接受较高的等时 RMSE。
const DEFAULT_RADIUS_PIXELS: f32 = 1.;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Params {
    iteration: vcm::Iteration,
    light_emission: [f32; 4],
    camera_origin: [f32; 4],
    camera_forward: [f32; 4],
    camera_right: [f32; 4],
    camera_up: [f32; 4],
    light_corner: [f32; 4],
    light_u: [f32; 4],
    light_v: [f32; 4],
    transport: [f32; 4],
    optics: [f32; 4],
    neutral_xyz: [f32; 4],
    cornell_emission: [f32; 4],
}

pub(super) struct Renderer {
    pub backend: laser_vulkan::RayDispatch,
    pub samples: offline_pt::SampleCount,
    iteration: vcm::Iteration,
    transport: [f32; 4],
    radius_pixels: Option<f32>,
    optics: [f32; 4],
    spp_per_frame: u32,
    camera: prism_scene::Camera,
    lamp: prism_scene::Lamp,
}

impl Renderer {
    /// 按示例的几何、光谱数据和着色器创建渲染后端。
    pub fn new(options: &Options, window: Option<Window>, size: PhysicalSize<u32>) -> Result<Self> {
        let capture_display = options
            .output
            .as_deref()
            .is_some_and(|p| laser_capture::extension_is(p, "png"));
        let use_vcm = matches!(options.technique, Technique::Vcm);
        if !use_vcm
            && (options.vcm_path_vertices.is_some()
                || options.vcm_photons.is_some()
                || options.vcm_radius_pixels.is_some())
        {
            return Err("VCM cache options require --technique vcm".into());
        }
        let radius_pixels = options.vcm_radius_pixels.unwrap_or(DEFAULT_RADIUS_PIXELS);
        if !(radius_pixels.is_finite() && radius_pixels > 0.) {
            return Err("VCM pixel radius must be finite and positive".into());
        }
        if use_vcm
            && options
                .bounces
                .is_some_and(|bounces| bounces > vcm::MAX_BOUNCES)
        {
            return Err("VCM bounce safety limit is 256".into());
        }
        let max_bounces = options.bounces.unwrap_or(if use_vcm {
            vcm::MAX_BOUNCES
        } else if options.scene == Scene::WaterCaustic {
            9
        } else {
            12
        });
        let spp_per_frame = options.spp_per_frame.unwrap_or_else(|| {
            if window.is_some() && !use_vcm {
                // 按初始窗口面积限制每次提交的工作量。
                let pixels = u64::from(size.width) * u64::from(size.height);
                (4 * 1024 * 640 / pixels.max(1)).clamp(1, 4) as u32
            } else {
                1
            }
        });
        if use_vcm && spp_per_frame != 1 {
            return Err("VCM requires one camera sample per iteration (--spp-per-frame 1)".into());
        }
        let cornell_glass = options.scene == Scene::CornellGlass;
        let (triangles, mut storage, camera, lamp, optics) = match options.scene {
            Scene::CornellGlass => (
                cornell::glass::geometry(false).triangles,
                Cow::Borrowed(bytemuck::cast_slice(&cornell::spectra::SAMPLES)),
                prism_scene::Camera {
                    origin: cornell::CAMERA_ORIGIN,
                    forward: cornell::CAMERA_FORWARD,
                    right: cornell::CAMERA_RIGHT,
                    up: cornell::CAMERA_UP,
                    fit_aspect: 0.,
                },
                prism_scene::Lamp {
                    corner: cornell::LIGHT_CORNER,
                    u: cornell::LIGHT_EDGE_U,
                    v: cornell::LIGHT_EDGE_V,
                    emission: [0., 1., 1., 0.],
                },
                [cornell::glass::IOR, 64.2, 0., 0.],
            ),
            Scene::WaterCaustic => {
                let water = water_scene::geometry()?;
                (
                    water.triangles,
                    Cow::Owned(water.storage),
                    water_scene::camera(),
                    water_scene::LAMP,
                    [water_scene::IOR, water_scene::ABBE, 0., 0.],
                )
            }
            Scene::Prism => {
                let prism = prism_scene::Scene::new(options.view.unwrap_or_default());
                (
                    prism.triangles,
                    Cow::Borrowed(&prism_scene::OBSERVER[..]),
                    prism.camera,
                    prism.lamp,
                    [
                        prism_scene::IOR_D,
                        prism_scene::ABBE,
                        prism_scene::ENTRY[0],
                        prism_scene::ENTRY[2],
                    ],
                )
            }
        };
        let boundary_base = if use_vcm {
            vcm::append_merge_boundaries(&triangles, storage.to_mut(), |material| material < 3.)
        } else {
            0
        };
        let scene = TriangleScene {
            triangles: &triangles,
            storage: bytemuck::cast_slice(&storage),
        };
        let light_paths = options.vcm_photons.unwrap_or(vcm::DEFAULT_LIGHT_PATHS);
        let cache = use_vcm
            .then(|| {
                vcm::Cache::new(
                    light_paths,
                    options
                        .vcm_path_vertices
                        .unwrap_or(vcm::DEFAULT_PATH_VERTICES),
                    triangles.iter().flatten().map(|&[x, y, z, _]| [x, y, z]),
                )
            })
            .transpose()?;
        // 窄出光锥完全落入玻璃入射面，只有直视视图的宽光束需要面积灯 NEE。
        let specialization = [
            u32::from(
                use_vcm
                    || options.scene != Scene::Prism
                    || options.view.unwrap_or_default() == View::Direct,
            ),
            spp_per_frame,
            u32::from(cornell_glass),
            u32::from(options.scene == Scene::WaterCaustic),
        ];
        let program = RayProgram {
            callables: &[],
            raygen: if use_vcm {
                include_bytes!(concat!(env!("OUT_DIR"), "/vcm_emit.spv"))
            } else {
                include_bytes!(concat!(env!("OUT_DIR"), "/prism_raygen_main.spv"))
            },
            miss: include_bytes!(concat!(env!("OUT_DIR"), "/prism_miss_main.spv")),
            closest_hit: include_bytes!(concat!(env!("OUT_DIR"), "/prism_closest_hit_main.spv")),
            specialization: &specialization,
            debug_info: true,
        };
        let camera_shader: [&[u8]; 1] =
            [include_bytes!(concat!(env!("OUT_DIR"), "/vcm_gather.spv"))];
        let program = match &cache {
            Some(cache) => cache.configure(program.into(), &camera_shader),
            None => program.into(),
        };
        let display =
            (window.is_some() || capture_display).then_some(laser_vulkan::DisplayProgram {
                spirv: drt::DisplayTransform::Clamp.spirv(),
                entry: c"display_main",
                workgroup: [std::num::NonZeroU32::new(8).unwrap(); 2],
                debug_info: drt::DISPLAY_DEBUG_INFO,
            });
        let mut backend = laser_vulkan::RayDispatch::new(
            window,
            size,
            options.validate,
            scene,
            program,
            size_of::<Params>(),
            display,
        )?;
        println!("Scene: {} triangles; BLAS + TLAS built", triangles.len());
        let mut iteration = vcm::Iteration::default();
        if let Some(cache) = &cache {
            backend.allocate_shader_history(cache.workspace_bytes())?;
            iteration = cache.iteration();
            println!(
                "VCM: {light_paths} light paths per pass, {} workspace bytes, {} AABB build bytes",
                cache.workspace_bytes(),
                backend.aabb_query_bytes()
            );
        }
        iteration.frame = [0, max_bounces, 0, options.seed];
        Ok(Self {
            backend,
            samples: Default::default(),
            iteration,
            radius_pixels: use_vcm.then_some(radius_pixels),
            spp_per_frame,
            camera,
            lamp,
            transport: [
                options
                    .dispersion
                    .unwrap_or(f32::from(options.scene == Scene::Prism)),
                f32::from_bits(boundary_base),
                0.,
                0.,
            ],
            optics,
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
        let (width, height) = self.backend.extent();
        let next = self
            .samples
            .advance(self.spp_per_frame)
            .ok_or("64-bit sample counter exhausted")?;
        let [low, high] = self.samples.words();
        self.iteration.frame[0] = low;
        self.iteration.frame[2] = high;
        let v4 = |v: [f32; 3]| [v[0], v[1], v[2], 0.0];
        let (right, up) = self.camera.axes(width as f32 / height as f32);
        if let Some(pixels) = self.radius_pixels {
            let length = |axis: [f32; 3]| axis.iter().map(|x| x * x).sum::<f32>().sqrt();
            let pixel_scale = 2. * length(right).min(length(up)) / height as f32;
            self.iteration.set_pixel_radius(
                self.camera.origin,
                self.camera.forward,
                pixels * pixel_scale,
            )?;
        }
        let params = Params {
            iteration: self.iteration,
            light_emission: self.lamp.emission,
            camera_origin: v4(self.camera.origin),
            camera_forward: v4(self.camera.forward),
            camera_right: v4(right),
            camera_up: v4(up),
            light_corner: v4(self.lamp.corner),
            light_u: v4(self.lamp.u),
            light_v: v4(self.lamp.v),
            transport: self.transport,
            optics: self.optics,
            neutral_xyz: prism_scene::NEUTRAL_XYZ,
            cornell_emission: cornell::spectra::EMISSION,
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
    pub fn finish(&mut self, path: Option<&Path>) -> Result<()> {
        let (width, height) = self.backend.extent();
        let hdr = laser_capture::Image::from_rgba32f(width, height, &self.backend.read_hdr()?)?;
        let mut sum = 0.0;
        let mut peak = 0.0f32;
        for &v in hdr.pixels.iter().flatten() {
            sum += f64::from(v);
            peak = peak.max(v);
        }
        let mean = sum / (3 * hdr.pixels.len()) as f64;
        if mean <= 0.0 {
            return Err("HDR image is black".into());
        }
        println!(
            "{} spp, linear HDR mean={mean:.6}, max={peak:.4}",
            self.samples.get()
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
