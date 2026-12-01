//! 地形遮挡的太阳体积光。五级 512² 环形网格按极线需求从当前 TLAS 查询最近阻挡深度。
//! 每条极线共享太阳阻挡剖面。相机射线以首个覆盖命中为上限，四波长积分直接写入前 2048 m 的受光辐亮度。
//! 额外的末层保存天空需扣除的近场能量，以及有限远段延用的边界可见度。
//! 晴空天空、远场空气与透射仍由同一模型的常规输出提供。世界单位为米，参数位置与 TLAS 同原点。
//! 调用者独占一份视图缓存，顺序登记、上传参数、录制，再在实际提交后确认。
//! 近场边界外未追踪新的太阳阻挡列，有限远段用最后一个受支持区间的可见度近似。
//!
//! ## 极线算法的来源与差异
//!
//! Intel 的 DX11 样例沿级联阴影图建立每切片的一维 min/max 层级，在选定的屏幕样本上
//! 积分至场景深度，按深度双边权重重建；可再对深度断点的像素补算。它提供多种单次与多次散射模式。
//! [原始着色器](https://github.com/GameTechDev/OutdoorLightScattering/blob/3b31b3b8c1aaad8580dc7249b3b79f6c0993d7a8/fx/LightScattering.fx)
//! 与 [采样细化](https://github.com/GameTechDev/OutdoorLightScattering/blob/3b31b3b8c1aaad8580dc7249b3b79f6c0993d7a8/fx/RefineSampleLocations.fx)。
//!
//! 旧 Prime PT `e0260fc4` 使用五级按需 RT 阻挡列，在极线共享内存中遍历深度剖面，
//! 对 128 个距离层做四波长受光积分，在 post 对相邻切片插值。
//! 引擎复用这套剖面，以当前刷新切片的相机首命中裁剪可见空气段，并按相邻射线的首命中距离重建。
//! 有限表面按首命中深度对相邻极线加权。每条极线只贡献自身可见的空气段。
use crate::{
    Error, View,
    gpu::{self, Atmosphere, Context, Kind},
    shaders,
};
use laser_compute::wgpu;
const RADIAL: u32 = 128;
const SLICES: u32 = 256;
const DEPTH: u32 = 128;
const CELLS_BYTES: u64 = 5 * 512 * 512 * 16;
const PROFILE_BYTES: u64 = 256 * (512 + 4 * 256 + 6) * 4;
const PHASES: u8 = 8;
const MOVING_STRIDE: u32 = 4;

/// 与 Slang TerrainInput 同布局。更新的切片与本帧可以读取的切片分别描述。
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct TerrainInput {
    camera_position: [f32; 3],
    observer_height_km: f32,
    forward: [f32; 3],
    update_stride: u32,
    right: [f32; 3],
    update_offset: u32,
    up: [f32; 3],
    sample_stride: u32,
    sun_direction: [f32; 3],
    sample_offset: u32,
    radiance_scale: [f32; 3],
    scale_padding: f32,
    refresh_clock: u32,
    active: u32,
    view_version: u32,
    cold: u32,
    basis_u: [f32; 3],
    sun_depth_offset: f32,
    basis_v: [f32; 3],
    wrapped_shadow_plane_depth: f32,
    wrapped_grid: [f32; 2],
    grid_tile: [u32; 2],
}

/// 本次上传和录制共用的缓存决策。
struct TerrainUpdate {
    input: TerrainInput,
    key: TerrainKey,
    clear_columns: bool,
    refreshes_remaining: u8,
}
#[derive(Clone, Copy, PartialEq)]
struct TerrainKey {
    view: View,
    origin: [f32; 3],
    world: [f64; 3],
    active: bool,
    clock: u32,
    view_version: u32,
    sample_stride: u32,
}

/// 同一设备上的极线光照缓存。场景采用米制坐标，GPU 输出由此所有者保活。
pub struct TerrainLight {
    device: wgpu::Device,
    queue: wgpu::Queue,
    input: wgpu::Buffer,
    frame: wgpu::Buffer,
    cells: wgpu::Buffer,
    first_hits: wgpu::Buffer,
    demand: wgpu::Buffer,
    radiance: wgpu::TextureView,
    prepare: Pass,
    segments: Pass,
    mark: Pass,
    resolve: Pass,
    resolve_layout: wgpu::BindGroupLayout,
    coverage: Option<wgpu::BindGroup>,
    integrate: Pass,
    history: TerrainHistory,
    planned: Option<TerrainUpdate>,
}

struct Pass {
    pipeline: wgpu::ComputePipeline,
    group: wgpu::BindGroup,
}
impl Pass {
    fn new(
        device: &wgpu::Device,
        shader: &shaders::ShaderBinary,
        kinds: &[Kind],
        resources: &[wgpu::BindingResource<'_>],
    ) -> Self {
        let layout = gpu::layout(device, kinds);
        Self {
            pipeline: gpu::pipeline(device, &layout, shader),
            group: gpu::group(device, &layout, resources),
        }
    }
    fn record(&self, encoder: &mut wgpu::CommandEncoder, groups: [u32; 3]) {
        gpu::dispatch(encoder, &self.pipeline, &self.group, groups);
    }
}

/// 晴空合成之外的三个地形输入，分别对应 TerrainFrame、三维受光积分和相机首命中列。
pub struct TerrainBindings<'a> {
    /// 只读 storage buffer，包含本帧投影和采样范围。
    pub frame: &'a wgpu::Buffer,
    /// RGBA16Float 三维视图，最后一层为天空的近场遮挡量。
    pub radiance: &'a wgpu::TextureView,
    /// 每条相机射线的米制首命中距离和更新标志。
    pub first_hits: &'a wgpu::Buffer,
}

impl TerrainLight {
    /// 与已录制初始化的晴空场共享物理表和最终散射场。scene 为同设备的三角形 TLAS，
    /// 所有候选三角形按实心处理。设备须开启 EXPERIMENTAL_RAY_QUERY。
    pub fn new(ctx: &Context, atmosphere: &Atmosphere, scene: &wgpu::Tlas) -> Result<Self, Error> {
        atmosphere.ready_on(ctx)?;
        if !ctx
            .device
            .features()
            .contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY)
        {
            return Err(Error::Limit("terrain requires EXPERIMENTAL_RAY_QUERY"));
        }
        let limits = ctx.device.limits();
        if ctx.max_storage_buffer_range() < CELLS_BYTES
            || limits.max_buffer_size < CELLS_BYTES
            || limits.max_texture_dimension_3d < SLICES
            || limits.max_compute_invocations_per_workgroup < RADIAL
            || limits.max_compute_workgroup_size_x < RADIAL
        {
            return Err(Error::Limit("terrain grid"));
        }
        Ok(ctx.checked(|| Self::allocate(ctx, atmosphere, scene))?)
    }

    fn allocate(ctx: &Context, atmosphere: &Atmosphere, scene: &wgpu::Tlas) -> Self {
        use Kind::*;
        use wgpu::BufferUsages as Usage;
        let device = &ctx.device;
        let storage = |label, size| gpu::buffer(device, label, size, Usage::STORAGE);
        let input = gpu::buffer(
            device,
            "atmosphere terrain input",
            size_of::<TerrainInput>() as u64,
            Usage::STORAGE | Usage::COPY_DST,
        );
        let cells = gpu::buffer(
            device,
            "atmosphere terrain cells",
            CELLS_BYTES,
            Usage::STORAGE | Usage::COPY_DST,
        );
        let frame = storage("atmosphere terrain frame", 192);
        let lines = storage("atmosphere demand segments", u64::from(5 * SLICES) * 16);
        let demand = storage("atmosphere column demand", 5 * 512 * 16 * 4);
        let profiles = storage("atmosphere shadow profiles", PROFILE_BYTES);
        let first_hits = storage("atmosphere first hits", u64::from(RADIAL * SLICES) * 4);
        let radiance = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("atmosphere terrain light"),
                size: wgpu::Extent3d {
                    width: RADIAL,
                    height: SLICES,
                    depth_or_array_layers: DEPTH + 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D3,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let prepare = Pass::new(
            device,
            &shaders::SHADOW_PREPARE,
            &[Read, Write],
            &[input.as_entire_binding(), frame.as_entire_binding()],
        );
        let segments = Pass::new(
            device,
            &shaders::SHADOW_SEGMENTS,
            &[Read, Write],
            &[frame.as_entire_binding(), lines.as_entire_binding()],
        );
        let mark = Pass::new(
            device,
            &shaders::SHADOW_DEMAND,
            &[Read, Write, Write],
            &[
                frame.as_entire_binding(),
                lines.as_entire_binding(),
                demand.as_entire_binding(),
            ],
        );
        let resolve_layout = gpu::layout(device, &[Read, Write, Scene, Write, Read]);
        let resolve = Pass {
            pipeline: gpu::pipeline(device, &resolve_layout, &shaders::TERRAIN_RESOLVE),
            group: Self::scene_group(
                device,
                &resolve_layout,
                scene,
                &frame,
                &cells,
                &first_hits,
                &demand,
            ),
        };
        let [p, data, tau, source, mean, ground, sampler, high] = atmosphere.terrain_fields();
        let integrate = Pass::new(
            device,
            &shaders::TERRAIN_INTEGRATE,
            &[
                Uniform(400),
                Read,
                Filtered,
                Filtered,
                Unfiltered,
                Unfiltered,
                Sampler,
                Unfiltered,
                Read,
                Read,
                Write,
                Store3d,
                Read,
            ],
            &[
                p,
                data,
                tau,
                source,
                mean,
                ground,
                sampler,
                high,
                frame.as_entire_binding(),
                cells.as_entire_binding(),
                profiles.as_entire_binding(),
                wgpu::BindingResource::TextureView(&radiance),
                first_hits.as_entire_binding(),
            ],
        );
        Self {
            device: device.clone(),
            queue: ctx.queue.clone(),
            input,
            frame,
            cells,
            first_hits,
            demand,
            radiance,
            prepare,
            segments,
            mark,
            resolve,
            resolve_layout,
            coverage: None,
            integrate,
            history: TerrainHistory::new(),
            planned: None,
        }
    }

    fn scene_group(
        device: &wgpu::Device,
        layout: &wgpu::BindGroupLayout,
        scene: &wgpu::Tlas,
        frame: &wgpu::Buffer,
        cells: &wgpu::Buffer,
        first_hits: &wgpu::Buffer,
        demand: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        gpu::group(
            device,
            layout,
            &[
                frame.as_entire_binding(),
                cells.as_entire_binding(),
                wgpu::BindingResource::AccelerationStructure(scene),
                first_hits.as_entire_binding(),
                demand.as_entire_binding(),
            ],
        )
    }

    /// 更换同设备的三角形 TLAS，并使下一帧完整重建遮挡。绑定失败时保留原场景。
    pub fn set_scene(&mut self, ctx: &Context, scene: &wgpu::Tlas) -> Result<(), Error> {
        if self.device != ctx.device {
            return Err(Error::Output("terrain device mismatch"));
        }
        self.resolve.group = ctx.checked(|| {
            Self::scene_group(
                &self.device,
                &self.resolve_layout,
                scene,
                &self.frame,
                &self.cells,
                &self.first_hits,
                &self.demand,
            )
        })?;
        self.reset_history();
        Ok(())
    }

    /// 用场景的材质覆盖规则替换实心三角形查询。入口工作组为 8×8×1，调用 Slang
    /// resolve_shadow_column<C>，set 0 的顺序与 atmosphere_terrain_resolve.slang 相同。
    /// set 1 包含调用方材质和覆盖资源。模块和绑定须来自本设备，失败时保留原管线。
    pub fn set_coverage(
        &mut self,
        ctx: &Context,
        module: &wgpu::ShaderModule,
        entry: &str,
        layout: &wgpu::BindGroupLayout,
        group: wgpu::BindGroup,
    ) -> Result<(), Error> {
        if self.device != ctx.device {
            return Err(Error::Output("terrain device mismatch"));
        }
        let pipeline = ctx.checked(|| {
            let layout = self
                .device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some(entry),
                    bind_group_layouts: &[Some(&self.resolve_layout), Some(layout)],
                    immediate_size: 0,
                });
            self.device
                .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(entry),
                    layout: Some(&layout),
                    module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    cache: None,
                })
        })?;
        self.resolve.pipeline = pipeline;
        self.coverage = Some(group);
        self.reset_history();
        Ok(())
    }

    /// 对原地更新的 TLAS 请求渐进刷新。
    pub fn request_refresh(&mut self) {
        self.history.refresh_requested = true;
    }

    /// 清除 CPU 历史，下次激活时重新生成全部切片和列。
    pub fn reset_history(&mut self) {
        self.history = TerrainHistory::new();
        self.planned = None;
    }

    /// 按最近一次已提交的视图准备更新。origin 为 TLAS 局部米制坐标，world 为同一位置的高精度世界米制坐标。
    /// 返回是否需要录制；同一所有者的上一批必须已经提交或取消。
    pub fn prepare(
        &mut self,
        view: View,
        origin: [f32; 3],
        world: [f64; 3],
        active: bool,
    ) -> Result<bool, Error> {
        self.planned = self.history.prepare(view, origin, world, active)?;
        Ok(self.planned.is_some())
    }

    /// 将待更新的参数和派发追加到宿主的队列与 encoder。宿主提交后调用 submitted，丢弃时调用 cancel。
    pub fn record_into(&mut self, encoder: &mut wgpu::CommandEncoder) {
        let Some(update) = self.planned.take() else {
            return;
        };
        self.queue
            .write_buffer(&self.input, 0, bytemuck::bytes_of(&update.input));
        self.prepare.record(encoder, [1; 3]);
        if update.key.active {
            if update.clear_columns {
                encoder.clear_buffer(&self.cells, 0, None);
            }
            let slices = SLICES / update.input.update_stride;
            self.segments.record(encoder, [slices.div_ceil(64), 5, 1]);
            self.mark.record(encoder, [1, 512, 5]);
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                pass.set_pipeline(&self.resolve.pipeline);
                pass.set_bind_group(0, &self.resolve.group, &[]);
                if let Some(group) = &self.coverage {
                    pass.set_bind_group(1, group, &[]);
                }
                pass.dispatch_workgroups(64, 64, 5);
            }
            self.integrate.record(encoder, [1, slices, 1]);
        }
        self.history.recorded(&update);
    }

    /// 确认最近录制的更新已提交，允许后续帧复用其遮挡列。
    pub fn submitted(&mut self) {
        self.history.submitted();
    }

    /// 丢弃未提交更新，下一次 prepare 从最后一次实际提交的缓存恢复。
    pub fn cancel(&mut self) {
        self.planned = None;
        self.history.recorded_view = None;
    }

    /// 当前合成应读取地形积分时返回 true。
    pub fn shadowed(&self) -> bool {
        self.history.shadowed(self.planned.as_ref())
    }

    /// 借用当前场景的合成绑定，须在本次录制的地形计算之后采样。
    pub fn bindings(&self) -> TerrainBindings<'_> {
        TerrainBindings {
            frame: &self.frame,
            radiance: &self.radiance,
            first_hits: &self.first_hits,
        }
    }
}

struct TerrainHistory {
    submitted_view: Option<TerrainKey>,
    recorded_view: Option<(TerrainKey, u8)>,
    cold: bool,
    refresh_requested: bool,
    refreshes_remaining: u8,
}
impl TerrainHistory {
    const fn new() -> Self {
        Self {
            submitted_view: None,
            recorded_view: None,
            cold: true,
            refresh_requested: false,
            refreshes_remaining: 0,
        }
    }
    const fn shadowed(&self, planned: Option<&TerrainUpdate>) -> bool {
        if let Some(update) = planned {
            return update.key.active;
        }
        if let Some((key, _)) = self.recorded_view {
            return key.active;
        }
        match self.submitted_view {
            Some(key) => key.active,
            None => false,
        }
    }
    fn recorded(&mut self, update: &TerrainUpdate) {
        self.recorded_view = Some((update.key, update.refreshes_remaining));
    }
    fn submitted(&mut self) {
        if let Some((key, refreshes_remaining)) = self.recorded_view.take() {
            self.submitted_view = Some(key);
            self.refreshes_remaining = refreshes_remaining;
            if key.active {
                self.cold = false;
                self.refresh_requested = false;
            }
        }
    }
    fn prepare(
        &mut self,
        view: View,
        origin: [f32; 3],
        world: [f64; 3],
        active: bool,
    ) -> Result<Option<TerrainUpdate>, Error> {
        let view = view.validated()?;
        if !origin.iter().all(|v| v.is_finite()) || !world.iter().all(|v| v.is_finite()) {
            return Err(Error::View("体积光相机坐标非有限"));
        }
        let active = active && view.radiance_scale.iter().any(|&x| x > 0.);
        self.recorded_view = None;
        if !active && self.submitted_view.is_some_and(|k| !k.active) {
            return Ok(None);
        }
        let view_changed = self
            .submitted_view
            .is_none_or(|k| k.view != view || k.world != world || k.active != active);
        let cold = active && (self.cold || self.submitted_view.is_none_or(|k| !k.active));
        let clear_columns = cold
            || active
                && self
                    .submitted_view
                    .is_some_and(|k| k.view.sun_direction != view.sun_direction);
        let scene_changed = self.refresh_requested
            || self
                .submitted_view
                .is_some_and(|k| k.world == world && k.origin != origin);
        let previous_stride = self.submitted_view.map_or(1, |k| k.sample_stride);
        let mut refreshes_remaining = if clear_columns || !active {
            0
        } else if scene_changed {
            2 * PHASES
        } else {
            self.refreshes_remaining
        };
        let clock = self
            .submitted_view
            .map_or(0, |k| k.clock.wrapping_add(1) & 0x7fffffff);
        // 粗网格取每组中央的一条极线，细化时只追踪相邻已有极线之间的空位。
        let phase = |stride| (MOVING_STRIDE / 2) % stride;
        let (sample_stride, update_stride, update_offset) = if cold || !active {
            (1, 1, 0)
        } else if view_changed {
            (MOVING_STRIDE, MOVING_STRIDE, phase(MOVING_STRIDE))
        } else if previous_stride > 1 {
            let finer = previous_stride / 2;
            (
                finer,
                previous_stride,
                (phase(previous_stride) + finer) % previous_stride,
            )
        } else {
            if refreshes_remaining == 0 {
                return Ok(None);
            }
            refreshes_remaining -= 1;
            (1, u32::from(PHASES), clock % u32::from(PHASES))
        };
        let version = self
            .submitted_view
            .map_or(1, |k| k.view_version.wrapping_add(u32::from(view_changed)));
        let sun = view.sun_direction;
        let [x, y, z] = sun.map(f64::from);
        let mut u = if y < -0.9999999 {
            [1., 0., 0.]
        } else {
            [1. - x * x / (1. + y), -x, -x * z / (1. + y)]
        };
        let norm = u.iter().map(|v| v * v).sum::<f64>().sqrt();
        u = u.map(|v| v / norm);
        let v = [
            y * u[2] - z * u[1],
            z * u[0] - x * u[2],
            x * u[1] - y * u[0],
        ];
        let dot = |dir: [f64; 3]| world.into_iter().zip(dir).map(|(a, b)| a * b).sum::<f64>();
        let depth = dot([x, y, z]);
        let plane = ((depth / 2048.).floor() + 0.5) * 2048.;
        let uv = [dot(u), dot(v)];
        if !plane.is_finite() || !uv.iter().all(|a| a.is_finite()) {
            return Err(Error::View("体积光世界投影越界"));
        }
        // 先以 f64 减去最大的环形周期，GPU 的 DDA 始终在小坐标中步进。整数格标签跨 anchor 保持稳定。
        let tile = uv.map(|a| (a / 4096.).floor().rem_euclid(4294967296.) as u32);
        Ok(Some(TerrainUpdate {
            input: TerrainInput {
                camera_position: origin,
                observer_height_km: view.altitude_km,
                forward: view.forward,
                update_stride,
                right: view.right,
                update_offset,
                up: view.up,
                sample_stride,
                sun_direction: sun,
                sample_offset: phase(sample_stride),
                radiance_scale: view.radiance_scale,
                scale_padding: 0.,
                refresh_clock: clock,
                active: u32::from(active),
                view_version: version,
                cold: u32::from(cold),
                basis_u: u.map(|a| a as f32),
                sun_depth_offset: (plane - depth) as f32,
                basis_v: v.map(|a| a as f32),
                wrapped_shadow_plane_depth: plane.rem_euclid(32768.) as f32,
                wrapped_grid: uv.map(|a| a.rem_euclid(4096.) as f32),
                grid_tile: tile,
            },
            key: TerrainKey {
                view,
                origin,
                world,
                active,
                clock,
                view_version: version,
                sample_stride,
            },
            clear_columns,
            refreshes_remaining,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn prepared_mode_uses_normalized_terrain_activity() -> Result<(), Error> {
        let mut history = TerrainHistory::new();
        let update = history
            .prepare(
                View {
                    radiance_scale: [0.; 3],
                    ..View::default()
                },
                [0.; 3],
                [0.; 3],
                true,
            )?
            .unwrap();
        assert!(!history.shadowed(Some(&update)));
        Ok(())
    }
    #[test]
    fn recorded_mode_is_selected_before_submission() -> Result<(), Error> {
        let mut history = TerrainHistory::new();
        let view = View::default();
        let first = history.prepare(view, [0.; 3], [0.; 3], true)?.unwrap();
        history.recorded(&first);
        history.submitted();
        let clear = history.prepare(view, [0.; 3], [0.; 3], false)?.unwrap();
        history.recorded(&clear);
        assert!(!history.shadowed(None));
        Ok(())
    }
    #[test]
    fn cancelled_mode_returns_to_submitted_selection() -> Result<(), Error> {
        let mut history = TerrainHistory::new();
        let view = View::default();
        let first = history.prepare(view, [0.; 3], [0.; 3], true)?.unwrap();
        history.recorded(&first);
        history.submitted();
        let clear = history.prepare(view, [0.; 3], [0.; 3], false)?.unwrap();
        history.recorded(&clear);
        history.recorded_view = None;
        assert!(history.shadowed(None));
        Ok(())
    }
    #[test]
    fn scene_edit_refreshes_every_slice_in_place() -> Result<(), Error> {
        let mut history = TerrainHistory::new();
        let view = View::default();
        let start = history.prepare(view, [0.; 3], [0.; 3], true)?.unwrap();
        history.recorded(&start);
        history.submitted();
        history.refresh_requested = true;
        let mut visited = [0; SLICES as usize];
        for _ in 0..16 {
            let u = history.prepare(view, [0.; 3], [0.; 3], true)?.unwrap();
            assert!(!u.clear_columns);
            for i in (u.input.update_offset..SLICES).step_by(u.input.update_stride as usize) {
                visited[i as usize] += 1;
            }
            history.recorded(&u);
            history.submitted();
        }
        assert_eq!(visited, [2; SLICES as usize]);
        assert!(history.prepare(view, [0.; 3], [0.; 3], true)?.is_none());
        Ok(())
    }

    #[test]
    fn turning_only_publishes_rays_traced_in_the_current_view() -> Result<(), Error> {
        let mut history = TerrainHistory::new();
        let mut view = View::default();
        for angle in [0_f32, 0.2, -0.4] {
            let (s, c) = angle.sin_cos();
            view.forward = [s, 0., c];
            view.right = [c, 0., -s];
            let mut current = [false; SLICES as usize];
            for _ in 0..=MOVING_STRIDE.ilog2() {
                let Some(update) = history.prepare(view, [0.; 3], [0.; 3], true)? else {
                    break;
                };
                let i = update.input;
                for slice in (i.update_offset..SLICES).step_by(i.update_stride as usize) {
                    current[slice as usize] = true;
                }
                for slice in (i.sample_offset..SLICES).step_by(i.sample_stride as usize) {
                    assert!(current[slice as usize], "正在采样旧视角切片 {slice}");
                }
                history.recorded(&update);
                history.submitted();
            }
            assert!(current.into_iter().all(|v| v));
            assert!(history.prepare(view, [0.; 3], [0.; 3], true)?.is_none());
        }
        Ok(())
    }
    #[test]
    fn cancelled_upload_retries_the_same_phase() -> Result<(), Error> {
        let mut h = TerrainHistory::new();
        let view = View::default();
        let first = h.prepare(view, [0.; 3], [0.; 3], true)?.unwrap();
        h.recorded(&first);
        h.submitted();
        h.refresh_requested = true;
        let dropped = h.prepare(view, [0.; 3], [0.; 3], true)?.unwrap();
        h.recorded(&dropped);
        h.recorded_view = None;
        let retry = h.prepare(view, [0.; 3], [0.; 3], true)?.unwrap();
        assert_eq!(
            bytemuck::bytes_of(&dropped.input),
            bytemuck::bytes_of(&retry.input)
        );
        Ok(())
    }

    #[test]
    fn rebasing_the_tlas_keeps_world_shadow_columns() -> Result<(), Error> {
        let mut history = TerrainHistory::new();
        let view = View::default();
        let world = [30_000_000.25, 96.5, -29_999_995.75];
        let first = history.prepare(view, [0.; 3], world, true)?.unwrap();
        history.recorded(&first);
        history.submitted();
        let rebased = history
            .prepare(view, [64., 0., -64.], world, true)?
            .unwrap();
        assert_eq!(
            &bytemuck::bytes_of(&first.input)[7 * 16..],
            &bytemuck::bytes_of(&rebased.input)[7 * 16..]
        );
        assert_eq!(first.key.view_version, rebased.key.view_version);
        assert!(!rebased.clear_columns);
        Ok(())
    }
}
