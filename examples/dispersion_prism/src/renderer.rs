use crate::{
    Options, Result, Scene, Technique, VCM_MAX_BOUNCES, VcmIndex, View, prism_scene, sppm,
    vcm_boundary, water_scene,
};
use cornell_box_scene as cornell;
use laser_vulkan::{RayProgram, TriangleScene};
use laser_window::winit::{dpi::PhysicalSize, window::Window};
use std::{borrow::Cow, path::Path};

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
    transport: [f32; 4],
    optics: [f32; 4],
    neutral_xyz: [f32; 4],
    cornell_emission: [f32; 4],
    sppm: [u32; 4],
    sms: [u32; 4],
    photon_origin: [f32; 4],
    photon_scale: [f32; 4],
}

pub(super) struct Renderer {
    pub backend: laser_vulkan::RayDispatch,
    pub samples: offline_pt::SampleCount,
    seed: u32,
    max_bounces: u32,
    transport: [f32; 4],
    optics: [f32; 4],
    spp_per_frame: u32,
    camera: prism_scene::Camera,
    lamp: prism_scene::Lamp,
    photons: Option<sppm::Settings>,
    photon_pixel_history: bool,
    history_extent: Option<(usize, usize)>,
    sms: [u32; 4],
}
impl Renderer {
    /// 按示例的几何、光谱数据和着色器创建渲染后端。
    pub fn new(options: &Options, window: Option<Window>, size: PhysicalSize<u32>) -> Result<Self> {
        let capture_display = options
            .output
            .as_deref()
            .is_some_and(|p| laser_capture::extension_is(p, "png"));
        let technique = options.technique.unwrap_or_default();
        let use_sppm = matches!(technique, Technique::Sppm);
        let use_vcm = matches!(technique, Technique::Vcm);
        let vcm_path_vertices = options.vcm_path_vertices.unwrap_or(4);
        if options.vcm_path_vertices.is_some() && !use_vcm {
            return Err("--vcm-path-vertices requires --technique vcm".into());
        }
        if use_vcm
            && options
                .bounces
                .is_some_and(|bounces| bounces > VCM_MAX_BOUNCES)
        {
            return Err("VCM bounce safety limit is 256".into());
        }
        if !use_vcm
            && options
                .vcm_index
                .is_some_and(|index| index != VcmIndex::Hash)
        {
            return Err("--vcm-index requires --technique vcm".into());
        }
        let index = if use_vcm {
            options.vcm_index.unwrap_or_default()
        } else {
            VcmIndex::Hash
        };
        let photon_guided = matches!(technique, Technique::PhotonGuidedSms);
        let use_photons = use_sppm || photon_guided || use_vcm;
        let light_paths = if use_vcm {
            options
                .vcm_photons
                .or(options.sppm_photons)
                .unwrap_or(524_288)
        } else {
            options.sppm_photons.unwrap_or(131072)
        };
        let initial_radius = options.sppm_radius.or(use_vcm.then_some(0.004));
        let max_bounces = options.bounces.unwrap_or(if use_vcm {
            VCM_MAX_BOUNCES
        } else if options.scene == Scene::WaterCaustic {
            9
        } else {
            12
        });
        let spp_per_frame = options.spp_per_frame.unwrap_or_else(|| {
            if window.is_some() && !use_photons {
                // 按初始窗口面积限制每次提交的工作量。
                let pixels = u64::from(size.width) * u64::from(size.height);
                (4 * 1024 * 640 / pixels.max(1)).clamp(1, 4) as u32
            } else {
                1
            }
        });
        if use_photons && spp_per_frame != 1 {
            return Err(
                "Photon passes require one camera sample per batch (--spp-per-frame 1)".into(),
            );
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
            vcm_boundary::append(&triangles, storage.to_mut())
        } else {
            0
        };
        let scene = TriangleScene {
            triangles: &triangles,
            storage: bytemuck::cast_slice(&storage),
        };
        // 窄出光锥完全落入玻璃入射面，只有直视视图的宽光束需要面积灯 NEE。
        let photons = use_photons
            .then(|| {
                sppm::Settings::new(
                    light_paths,
                    initial_radius,
                    &triangles,
                    use_vcm.then_some(vcm_path_vertices),
                    index,
                )
            })
            .transpose()?;
        let sms_enabled = matches!(technique, Technique::Sms | Technique::PhotonGuidedSms);
        let specialization = [
            u32::from(
                sms_enabled
                    || use_vcm
                    || options.scene != Scene::Prism
                    || options.view.unwrap_or_default() == View::Direct,
            ),
            u32::from(matches!(
                technique,
                Technique::Bdpt | Technique::Connections
            )),
            u32::from(!matches!(technique, Technique::Connections)),
            spp_per_frame,
            u32::from(cornell_glass),
            u32::from(options.scene == Scene::WaterCaustic),
            u32::from(sms_enabled),
        ];
        let program = RayProgram {
            callables: &[],
            raygen: match technique {
                Technique::Sppm => include_bytes!(concat!(env!("OUT_DIR"), "/sppm_emit.spv")),
                Technique::Vcm => match index {
                    VcmIndex::Hash => include_bytes!(concat!(env!("OUT_DIR"), "/vcm_emit.spv")),
                    VcmIndex::Rtnn => {
                        include_bytes!(concat!(env!("OUT_DIR"), "/vcm_morton_emit.spv"))
                    }
                },
                Technique::PhotonGuidedSms => {
                    include_bytes!(concat!(env!("OUT_DIR"), "/guided_sms_emit.spv"))
                }
                _ => include_bytes!(concat!(env!("OUT_DIR"), "/prism_raygen_main.spv")),
            },
            miss: include_bytes!(concat!(env!("OUT_DIR"), "/prism_miss_main.spv")),
            closest_hit: include_bytes!(concat!(env!("OUT_DIR"), "/prism_closest_hit_main.spv")),
            specialization: &specialization,
            debug_info: true,
        };
        let following: [&[u8]; 1] = [match technique {
            Technique::Vcm => match index {
                VcmIndex::Hash => include_bytes!(concat!(env!("OUT_DIR"), "/vcm_gather.spv")),
                VcmIndex::Rtnn => include_bytes!(concat!(env!("OUT_DIR"), "/vcm_rtnn_gather.spv")),
            },
            Technique::PhotonGuidedSms => {
                include_bytes!(concat!(env!("OUT_DIR"), "/guided_sms_camera.spv"))
            }
            _ => include_bytes!(concat!(env!("OUT_DIR"), "/sppm_gather.spv")),
        }];
        let dispatches = photons.as_ref().map(sppm::Settings::sort_dispatches);
        let program = if let Some(dispatches) = &dispatches {
            program
                .with_hit_constants::<1>(&[])
                .with_ray_passes(&following)
                .with_compute_sequence_before(
                    0,
                    if use_vcm {
                        match index {
                            VcmIndex::Hash => {
                                include_bytes!(concat!(env!("OUT_DIR"), "/vcm_index.spv"))
                            }
                            VcmIndex::Rtnn => {
                                include_bytes!(concat!(env!("OUT_DIR"), "/vcm_rtnn_index.spv"))
                            }
                        }
                    } else {
                        include_bytes!(concat!(env!("OUT_DIR"), "/sppm_sort.spv"))
                    },
                    dispatches,
                )
        } else {
            program.into()
        };
        let program = match &photons {
            Some(settings) if index == VcmIndex::Rtnn => {
                program.with_aabb_query(settings.index_base(), settings.leaf_capacity())
            }
            _ => program,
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
        println!("Scene: {} triangles; BLAS + TLAS built", triangles.len());
        if use_vcm && let Some(settings) = &photons {
            println!(
                "VCM: {light_paths} light paths per pass, {} workspace bytes, {} AABB build bytes",
                settings.photon_bytes(),
                backend.aabb_query_bytes()
            );
        }
        Ok(Self {
            backend,
            samples: Default::default(),
            seed: options.seed,
            max_bounces,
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
            photons,
            photon_pixel_history: use_sppm,
            history_extent: None,
            sms: [options.sms_bounces, options.sms_trials, 0, 0],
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
        if let Some(settings) = &self.photons {
            let extent = if self.photon_pixel_history {
                (width, height)
            } else {
                (0, 0)
            };
            if self.history_extent != Some(extent) {
                self.backend
                    .allocate_shader_history(settings.workspace_bytes(extent.0, extent.1)?)?;
                self.samples = Default::default();
                self.history_extent = Some(extent);
            }
        }
        let next = self
            .samples
            .advance(self.spp_per_frame)
            .ok_or("64-bit sample counter exhausted")?;
        let [low, high] = self.samples.words();
        let v4 = |v: [f32; 3]| [v[0], v[1], v[2], 0.0];
        let (right, up) = self.camera.axes(width as f32 / height as f32);
        let (photon_origin, photon_scale) = self
            .photons
            .as_ref()
            .map_or(([0.; 4], [0.; 4]), sppm::Settings::morton_params);
        let params = Params {
            frame: [low, self.max_bounces, high, self.seed],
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
            sppm: self.photons.as_ref().map_or([0; 4], sppm::Settings::params),
            sms: self.sms,
            photon_origin,
            photon_scale,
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
