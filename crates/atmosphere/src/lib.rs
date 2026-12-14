//! 运行时求解的四波长球层大气、SkyView 与 Aerial 资源。
//!
//! 固定 Earth/balanced 网格在 GPU 初始化时求解八阶散射。单位为 km，+Y 向上。
//! SkyView 是不含太阳盘的线性 Rec.2020 辐亮度的对数。Aerial 的 RGB 透射按太阳谱加权。
//! 调用方持有队列并提交命令。模型标定和数据来源见 crate 的 data/README.md。

//!
//! 启用 laser_engine 的 atmosphere feature 后，可将以下调用放入宿主已有的计算队列。
//!
//! ```no_run
//! # #[cfg(feature = "vulkan")]
//! # fn render(ctx: &laser_compute::Context) -> Result<(), atmosphere::Error> {
//! use atmosphere::{gpu::Atmosphere, View};
//! let mut sky = Atmosphere::new(ctx)?;
//! let mut init = ctx.encoder();
//! sky.initialize(&mut init)?;
//! ctx.submit_and_wait(init)?;
//! sky.release_initialization();
//!
//! sky.prepare(View::default())?;
//! let mut frame = ctx.encoder();
//! sky.record_into(&mut frame);
//! let outputs = sky.bindings();
//! // 后续 pass 使用 outputs 和 atmosphere_sampling 采样天空及有限距离的空气。
//! ctx.queue.submit([frame.finish()]);
//! # Ok(())
//! # }
//! ```

/// 供下游构建脚本导入 atmosphere_sampling、atmosphere_terrain_composite 等预编译模块。
/// 消费者也须将 shader_math::SHADER_DIR 和 color::SHADER_DIR 传给 Slang 的 -I。
pub const SHADER_DIR: &str = env!("OUT_DIR");
/// 物理表四个通道的中心波长，单位 nm，按 GPU float4 的通道顺序。
pub const WAVELENGTHS_NM: [u16; 4] = [450, 510, 580, 650];
include!(concat!(env!("OUT_DIR"), "/spectral4_nodes.rs"));
/// 原生四波段物理介质表；仅静态系数，完整辐亮度仍在GPU启动时求解。
pub const SPECTRAL_MEDIA: [&[u8]; 1] = [include_bytes!(concat!(env!("OUT_DIR"), "/medium4-0.le"))];
include!(concat!(env!("OUT_DIR"), "/solar_d65.rs"));

use bytemuck::{Pod, Zeroable};

mod solar;
pub use solar::{SolarOrbit, SolarOrbitError};

#[cfg(feature = "vulkan")]
pub mod gpu;
mod mapping;
#[cfg(feature = "vulkan")]
mod shaders;
#[cfg(feature = "vulkan")]
pub mod terrain;

/// SkyView 边长；三个 elevation chart 共用同一张图。
pub const SKY_SIZE: u32 = 256;
/// 原生 Vulkan 使用的同一 SkyView 计算入口。
pub const BUILD_SKY: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/build_sky.spv"));
/// 原生 Vulkan 启动求解入口，资源槽按列表顺序紧密编号。
pub struct SolveStage {
    /// SPIR-V 字节。
    pub spirv: &'static [u8],
    /// 入口名称。
    pub entry: &'static std::ffi::CStr,
    /// compute.slang 的原始资源槽。
    pub resources: &'static [u32],
}
macro_rules! solve_stage {
    ($entry:literal, $slots:expr) => {
        SolveStage {
            spirv: include_bytes!(concat!(env!("OUT_DIR"), "/", $entry, ".spv")),
            entry: match std::ffi::CStr::from_bytes_with_nul(concat!($entry, "\0").as_bytes()) {
                Ok(entry) => entry,
                Err(_) => panic!("invalid solver entry"),
            },
            resources: $slots,
        }
    };
}
/// 光学厚度、方向、首轮入射、后续入射、角度矩、源项、地面直射、地面累计。
pub const SOLVE_STAGES: [SolveStage; 8] = [
    solve_stage!("optical_depth", &[0, 1, 11]),
    solve_stage!("prepare_directions", &[0, 1, 16]),
    solve_stage!("trace_incident_first", &[0, 1, 2, 5, 6, 16, 7]),
    solve_stage!("trace_incident_multiple", &[0, 1, 2, 3, 4, 5, 6, 16, 7, 18]),
    solve_stage!("incident_moments", &[0, 16, 7, 17, 19, 9]),
    solve_stage!("scattering_source", &[0, 1, 8, 4, 16, 7, 17]),
    solve_stage!("ground_direct", &[0, 1, 2, 6, 10]),
    solve_stage!("ground_multiple", &[0, 1, 2, 6, 16, 7, 10]),
];
/// 三维源项 atlas 每行的太阳子体积数；与 compute.slang 的 SOURCE_SUN_COLUMNS 一致。
pub const SOURCE_SUN_COLUMNS: u32 = 4;
/// Aerial 各轴 texel 数；距离轴采用 texel 中心的平方分布。
pub const AERIAL_SIZE: u32 = 32;
/// SkyView 的十二个 chart 系数与每行逆映射。
pub const MAPPING_ROWS: usize = 12 + SKY_SIZE as usize;

/// 构造、输入或设备边界错误；GPU 验证由调用者的 error scope 管理。
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Vulkan 资源或程序创建失败。
    #[cfg(feature = "vulkan")]
    #[error(transparent)]
    Compute(#[from] laser_compute::Error),
    /// 初始化缓冲区句柄分配失败。
    #[error(transparent)]
    Allocation(#[from] std::collections::TryReserveError),
    /// 相机、太阳或距离跨字段约束不成立。
    #[error("大气视图无效: {0}")]
    View(&'static str),
    /// 设备不能容纳当前固定网格。
    #[error("大气资源超出设备限制: {0}")]
    Limit(&'static str),
    /// 外部分配的输出纹理不符合固定图表契约。
    #[error("大气输出纹理无效: {0}")]
    Output(&'static str),
    /// 尚未记录运行时物理场初始化。
    #[error("大气场尚未初始化")]
    NotInitialized,
    /// 物理场已记录初始化，不能覆盖供现有消费者使用的场。
    #[error("大气场已经初始化")]
    AlreadyInitialized,
}

/// 观察者与太阳；水平位置由球层介质的旋转对称性消去。
///
/// `forward + x*right + y*up` 是 NDC `(x,y)` 的世界方向，顶端 `y=+1`。
/// `right/up` 已包含 `tan(fov_y/2)` 和 aspect；方向必须有限且基底非退化。
/// `sun_direction` 指向太阳，须为单位向量，容许 0.001 长度误差并规范化。
/// 支持高度 0..=36000 km；不承诺任意有限 f32 极端坐标。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// 相对半径 6360 km 球面的高度，单位 km。
    pub altitude_km: f32,
    /// 视锥中心方向。
    pub forward: [f32; 3],
    /// 视锥水平方向，已含 FOV 和 aspect 缩放。
    pub right: [f32; 3],
    /// 视锥竖直方向，已含 FOV 缩放。
    pub up: [f32; 3],
    /// 观察者局部 +Y 坐标系中指向太阳的单位方向。
    pub sun_direction: [f32; 3],
    /// Aerial 最远射线段长度，单位 km，必须为正。
    pub max_distance_km: f32,
    /// Aerial 辐亮度的非负线性 Rec.2020 倍率；SkyView 本身保持原物理尺度。
    pub radiance_scale: [f32; 3],
}

impl Default for View {
    fn default() -> Self {
        Self {
            altitude_km: 0.002,
            forward: [0.0, 0.0, 1.0],
            right: [1.0, 0.0, 0.0],
            up: [0.0, 1.0, 0.0],
            sun_direction: [0.0, 1.0, 0.0],
            max_distance_km: 64.0,
            radiance_scale: [1.0; 3],
        }
    }
}

impl View {
    /// 校验输入边界并规范化容差内的太阳方向，不分配。
    /// # Errors
    /// 高度、距离、颜色、方向或基底不符合类型文档时返回错误。
    pub fn validated(mut self) -> Result<Self, Error> {
        if !self.altitude_km.is_finite() || !(0.0..=36000.0).contains(&self.altitude_km) {
            return Err(Error::View("高度不在 0..=36000 km"));
        }
        if !self.max_distance_km.is_finite() || self.max_distance_km <= 0.0 {
            return Err(Error::View("Aerial 距离必须有限且为正"));
        }
        if self
            .forward
            .iter()
            .chain(&self.right)
            .chain(&self.up)
            .chain(&self.sun_direction)
            .chain(&self.radiance_scale)
            .any(|x| !x.is_finite())
            || self.radiance_scale.iter().any(|x| *x < 0.0)
        {
            return Err(Error::View("方向或颜色倍率无效"));
        }
        let determinant = self.forward[0] as f64
            * (self.right[1] as f64 * self.up[2] as f64 - self.right[2] as f64 * self.up[1] as f64)
            - self.forward[1] as f64
                * (self.right[0] as f64 * self.up[2] as f64
                    - self.right[2] as f64 * self.up[0] as f64)
            + self.forward[2] as f64
                * (self.right[0] as f64 * self.up[1] as f64
                    - self.right[1] as f64 * self.up[0] as f64);
        if determinant == 0.0 {
            return Err(Error::View("视锥方向基底退化"));
        }
        let length = self.sun_direction.iter().map(|v| v * v).sum::<f32>().sqrt();
        if (length - 1.0).abs() > 0.001 || !length.is_finite() {
            return Err(Error::View("太阳方向不是单位向量"));
        }
        self.sun_direction = self.sun_direction.map(|v| v / length);
        Ok(self)
    }

    /// 生成 80 B AerialView：四个 column-major 矩阵列与距离／颜色倍率。
    /// 调用前应通过 [`Self::validated`]；不检查输入或分配。
    pub const fn aerial_parameters(self) -> [[f32; 4]; 5] {
        [
            [self.right[0], self.right[1], self.right[2], 0.0],
            [self.up[0], self.up[1], self.up[2], 0.0],
            [0.0; 4],
            [self.forward[0], self.forward[1], self.forward[2], 1.0],
            [
                self.max_distance_km,
                self.radiance_scale[0],
                self.radiance_scale[1],
                self.radiance_scale[2],
            ],
        ]
    }
}

/// 本次录制需要更新的缓存；稳态两项均为 `false`。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Update {
    /// 高度或太阳 elevation 改变，重建 SkyView 与坐标映射。
    pub sky: bool,
    /// 视锥、太阳方向、高度、距离或辐亮度倍率改变，重建 Aerial。
    pub aerial: bool,
}

/// 资源 payload 字节估算；不含驱动分配粒度、pipeline、后端 staging 或外部消费者副本。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Memory {
    /// 初始化结束后的 GPU texture/buffer payload。
    pub resident_bytes: u64,
    /// 初始化额外保留的第二 bank、incident/direction/moment scratch 与参数。
    pub initialization_bytes: u64,
    /// Rust owner 与自有 Vec 容量；不含后端内部、驱动或外部消费者副本。
    pub cpu_bytes: u64,
}

impl Memory {
    /// 当前 resident 与尚未释放的初始化 scratch 总 payload。
    pub const fn gpu_bytes(self) -> u64 {
        self.resident_bytes + self.initialization_bytes
    }
}

/// 与 Slang 同顺序的 400 B Earth/balanced 参数；字段私有，由物理模型与 [`View`] 共同维护。
///
/// `words()` 可复制到 native `StructuredBuffer<uint4>`；内容是 IEEE f32 / u32 原始位，
/// 不做数值转换。布局与版本必须与本 crate 同批构建的 shader 匹配。
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct Parameters {
    output_width: u32,
    output_height: u32,
    integration_steps: u32,
    multiple_scattering_marker: u32,
    view_yaw: f32,
    view_pitch: f32,
    vertical_fov: f32,
    observer_height_km: f32,
    sun_azimuth: f32,
    sun_elevation: f32,
    sun_angular_radius: f32,
    planet_radius_km: f32,
    source_height_count: u32,
    sun_state_count: u32,
    optical_height_count: u32,
    optical_angle_count: u32,
    coefficient_offset: u32,
    reserved_coefficient_offset: u32,
    profile_offset: u32,
    phase_offset: u32,
    phase_mass_offset: u32,
    low_height_count: u32,
    profile_height_count: u32,
    reserved_profile_offset: u32,
    atmosphere_height_km: f32,
    ground_albedo: f32,
    segment_length_km: f32,
    horizon_power: f32,
    solar_irradiance_spectrum: [f32; 4],
    spectral_to_rec2020: [[f32; 4]; 4],
    incident_direction_count: u32,
    phase_node_count: u32,
    cone_node_count: u32,
    scattering_iteration: u32,
    sun_state_offset: u32,
    integration_angle_offset: u32,
    phase_node_offset: u32,
    optical_integration_steps: u32,
    mapping_version: u32,
    solar_node_offset: u32,
    optical_node_offset: u32,
    cone_node_offset: u32,
    sky_width: u32,
    sky_height: u32,
    lower_sky_rows: u32,
    sky_rows: u32,
    optical_height_segments: [[f32; 4]; 6],
    phase_blend_weight: f32,
    cone_warp: f32,
    sky_spectral: f32,
    reserved_angular_1: f32,
    solar_importance_width: f32,
    path_height_scale_km: f32,
    high_sun_weight: f32,
    reserved_importance: f32,
    batch_height_start: u32,
    batch_height_count: u32,
    optical_row_start: u32,
    optical_row_count: u32,
}

impl Parameters {
    /// 选择 SkyView 的原生四波长输出；物理场和多次散射解不变。
    pub fn set_spectral_sky(&mut self, enabled: bool) {
        self.sky_spectral = if enabled { 1. } else { 0. };
    }

    /// 借用 100 个原始 32-bit words；owner 更新前有效，不分配或复制。
    pub fn words(&self) -> &[u32; 100] {
        bytemuck::cast_ref(self)
    }
    /// 四个采样波长的太阳法向辐照度，单位 W m⁻² nm⁻¹。
    pub const fn solar_irradiance(&self) -> [f32; 4] {
        self.solar_irradiance_spectrum
    }
    /// 太阳角半径，单位 rad。
    pub const fn sun_angular_radius(&self) -> f32 {
        self.sun_angular_radius
    }
    /// 四波长到线性 Rec.2020 的转换列，第四分量为零。
    /// 旧RGB接口的拟合列，已补偿旧太阳谱到D65源谱的节点比例；不能当作原生谱的CIE转换。
    pub const fn spectral_to_rgb(&self) -> [[f32; 4]; 4] {
        self.spectral_to_rec2020
    }
    /// 大气外太阳的旧线性 Rec.2020 法向辐照度标定，单位 W m⁻²；原生D65谱不使用此拟合。
    pub const fn solar_irradiance_rgb(&self) -> [f32; 3] {
        let mut rgb = [0.0; 3];
        let mut wavelength = 0;
        while wavelength < 4 {
            let mut channel = 0;
            while channel < 3 {
                rgb[channel] += self.solar_irradiance_spectrum[wavelength]
                    * self.spectral_to_rec2020[wavelength][channel];
                channel += 1;
            }
            wavelength += 1;
        }
        rgb
    }
    /// 大气外均匀太阳盘的线性 Rec.2020 辐亮度，单位 W m⁻² sr⁻¹。
    /// 法向辐照度除以投影立体角 π sin²(半角)；方向采样 PDF 使用未投影立体角。
    pub fn sun_radiance_rgb(&self) -> [f32; 3] {
        let sine = self.sun_angular_radius.sin();
        let solid_angle = std::f32::consts::PI * sine * sine;
        self.solar_irradiance_rgb().map(|v| v / solid_angle)
    }
}

/// 固定 Earth 模型的 12,474 行小端 float4 介质表，对应本 crate 的参数偏移。
pub const MEDIUM: &[u8; 12_474 * 16] = include_bytes!(concat!(env!("OUT_DIR"), "/medium.le"));

impl Parameters {
    /// 生成与 build_sky 共用的标定参数和逐行逆映射。方位旋转由消费者处理。
    pub fn sky_view(height_km: f32, elevation: f32) -> (Self, [[f32; 4]; MAPPING_ROWS]) {
        Self::earth().at_view(height_km, elevation)
    }
    /// 保留此波段组物理标定，生成当前观察者参数与共享几何映射。
    pub fn at_view(mut self, height_km: f32, elevation: f32) -> (Self, [[f32; 4]; MAPPING_ROWS]) {
        let p = &mut self;
        p.observer_height_km = height_km;
        p.sun_elevation = elevation;
        p.sun_azimuth = 0.;
        let (map, layout) = mapping::Calibration::EARTH.cache(height_km, elevation);
        [p.sky_width, p.sky_height, p.lower_sky_rows, p.sky_rows] = layout;
        p.output_width = SKY_SIZE;
        p.output_height = SKY_SIZE;
        (self, map)
    }
    /// 当前原生四通道组（仅0）；保留完整高度和全部散射阶数。
    /// 仅供原生谱输出，RGB拟合列为零；非法组返回None。
    pub fn spectral_group(group: usize) -> Option<Self> {
        let tables: [&[u8; 400]; 1] = [include_bytes!(concat!(env!("OUT_DIR"), "/params4-0.le"))];
        let bytes = tables.get(group)?;
        let words: [u32; 100] = std::array::from_fn(|i| {
            u32::from_le_bytes(bytes[4 * i..4 * i + 4].try_into().unwrap())
        });
        Some(bytemuck::cast(words))
    }
    /// 从固定物理标定还原参数，以D65替换太空太阳源谱；关闭高空压缩，完整保存四维源项。
    /// D65保留原太阳的CIE Y积分，介质、四节点和完整八轮散射保持原标定。
    pub fn earth() -> Self {
        let bytes: &[u8; 400] = include_bytes!(concat!(env!("OUT_DIR"), "/d65_params.le"));
        let words: [u32; 100] =
            std::array::from_fn(|i| u32::from_le_bytes(bytes.as_chunks::<4>().0[i]));
        let mut p: Self = bytemuck::cast(words);
        p.low_height_count = p.source_height_count;
        p
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
#[cfg(any(feature = "vulkan", test))]
struct SkyKey {
    height: f32,
    elevation: f32,
}

#[cfg(any(feature = "vulkan", test))]
#[derive(Clone)]
struct FrameState {
    parameters: Parameters,
    mapping: [[f32; 4]; MAPPING_ROWS],
    last_sky: Option<SkyKey>,
    last_aerial: Option<View>,
    view: Option<View>,
    pending: Update,
}

#[cfg(any(feature = "vulkan", test))]
impl FrameState {
    fn invalidate_view(&mut self) {
        self.last_sky = None;
        self.last_aerial = None;
        self.pending = Update::default();
    }

    fn new(parameters: Parameters) -> Self {
        Self {
            parameters,
            mapping: [[0.0; 4]; MAPPING_ROWS],
            last_sky: None,
            last_aerial: None,
            view: None,
            pending: Update::default(),
        }
    }
    fn prepare(&mut self, view: View, calibration: &mapping::Calibration) -> Result<Update, Error> {
        let view = view.validated()?;
        let elevation = view.sun_direction[1].clamp(-1.0, 1.0).asin();
        let key = SkyKey {
            height: view.altitude_km,
            elevation,
        };
        let previous_pending = self.pending;
        self.pending = Update {
            sky: self.last_sky != Some(key),
            aerial: self.last_aerial != Some(view),
        };
        self.parameters.observer_height_km = view.altitude_km;
        self.parameters.sun_azimuth = view.sun_direction[0].atan2(view.sun_direction[2]);
        self.parameters.sun_elevation = elevation;
        [
            self.parameters.output_width,
            self.parameters.output_height,
            self.parameters.integration_steps,
            self.parameters.multiple_scattering_marker,
        ] = [SKY_SIZE, SKY_SIZE, 64, 1];
        if self.pending.sky || previous_pending.sky {
            let (mapping, layout) = calibration.cache(view.altitude_km, elevation);
            self.mapping = mapping;
            [
                self.parameters.sky_width,
                self.parameters.sky_height,
                self.parameters.lower_sky_rows,
                self.parameters.sky_rows,
            ] = layout;
        }
        self.view = Some(view);
        Ok(self.pending)
    }
    fn commit(&mut self) -> Update {
        let update = std::mem::take(&mut self.pending);
        if let Some(view) = self.view {
            self.last_sky = Some(SkyKey {
                height: view.altitude_km,
                elevation: self.parameters.sun_elevation,
            });
            self.last_aerial = Some(view);
        }
        update
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn spectral_sky_only_changes_the_output_mode_word() {
        let mut p = super::Parameters::earth();
        let before = *p.words();
        p.set_spectral_sky(true);
        let after = *p.words();
        let changes: Vec<_> = before
            .iter()
            .zip(after)
            .enumerate()
            .filter_map(|(i, (a, b))| (*a != b).then_some(i))
            .collect();
        assert_eq!(changes, vec![90]);
        assert_eq!(after[90], 1_f32.to_bits());
        p.set_spectral_sky(false);
        assert_eq!(*p.words(), before);
    }
    use super::*;

    #[test]
    fn four_band_group_keeps_full_grid_and_distinct_physical_coefficients() {
        let mut surface_rayleigh = [0.; 4];
        for group in 0..1 {
            let p = Parameters::spectral_group(group).unwrap();
            assert_eq!(p.source_height_count, 40);
            assert_eq!(p.low_height_count, p.source_height_count);
            assert_eq!(p.sun_state_count, 160);
            assert_eq!((p.phase_node_count, p.cone_node_count), (20, 12));
            let data = SPECTRAL_MEDIA[group];
            let read = |row: u32, lane: usize| {
                let offset = 16 * row as usize + 4 * lane;
                f32::from_le_bytes(data[offset..offset + 4].try_into().unwrap())
            };
            assert_eq!(data.len() % 16, 0);
            for lane in 0..4 {
                surface_rayleigh[4 * group + lane] = read(p.profile_offset + 2, lane);
                assert!(p.solar_irradiance()[lane] > 0.);
                assert!(surface_rayleigh[4 * group + lane] > 0.);
                for node in 0..4096 {
                    let phase = read(p.phase_offset + node, lane);
                    assert!(phase.is_finite() && phase >= 0.);
                }
            }
        }
        assert!(surface_rayleigh.windows(2).all(|v| v[0] > v[1]));
        assert!(
            surface_rayleigh[0]
                > (f32::from(SPECTRAL_WAVELENGTHS_NM[3]) / f32::from(SPECTRAL_WAVELENGTHS_NM[0]))
                    .powi(3)
                    * surface_rayleigh[3]
        );
        assert!(Parameters::spectral_group(1).is_none());
    }

    #[test]
    fn uniform_solar_disk_integrates_to_normal_irradiance() {
        let mut p = Parameters::earth();
        // 较大半角能区分投影立体角与未投影立体角，不只测试太阳的小角近似。
        p.sun_angular_radius = 0.5;
        let radiance = p.sun_radiance_rgb();
        let irradiance = p.solar_irradiance_rgb();
        let steps = 4096;
        let step = f64::from(p.sun_angular_radius) / f64::from(steps);
        let integral: f64 = (0..steps)
            .map(|i| {
                let angle = (f64::from(i) + 0.5) * step;
                2.0 * std::f64::consts::PI * angle.sin() * angle.cos() * step
            })
            .sum();
        for i in 0..3 {
            assert!(
                (f64::from(radiance[i]) * integral - f64::from(irradiance[i])).abs()
                    < f64::from(irradiance[i].abs()) * 1e-6
            );
        }
    }

    #[test]
    fn cancelled_record_rebuilds_the_same_view() {
        let calibration = mapping::Calibration::EARTH;
        let mut frame = FrameState::new(Parameters::earth());
        let view = View::default();
        frame.prepare(view, &calibration).unwrap();
        frame.commit();
        frame.invalidate_view();
        assert_eq!(
            frame.prepare(view, &calibration).unwrap(),
            Update {
                sky: true,
                aerial: true
            }
        );
    }

    #[test]
    fn earth_profile_matches_shader_height_intervals() {
        // volume.slang 直接定位高度层。RGB 与原生光谱共用同一套分段等距网格。
        for (p, bytes) in std::iter::once((Parameters::earth(), MEDIUM.as_slice())).chain(
            SPECTRAL_MEDIA
                .into_iter()
                .enumerate()
                .map(|(i, data)| (Parameters::spectral_group(i).unwrap(), data)),
        ) {
            assert_eq!(p.profile_height_count, 50);
            assert_eq!(p.atmosphere_height_km, 120.);
            let rows = bytes.as_chunks::<16>().0;
            for i in 0..50 {
                let offset = p.profile_offset as usize + i * 7;
                let h = f32::from_le_bytes(rows[offset][..4].try_into().unwrap());
                let expected = match i {
                    0..=25 => i as f32,
                    26..=35 => 25. + (i - 25) as f32 * 2.5,
                    _ => 50. + (i - 35) as f32 * 5.,
                };
                assert_eq!(h, expected);
            }
        }
    }

    #[test]
    fn physical_profile_has_ordered_heights_and_nonnegative_coefficients() {
        let p = Parameters::earth();
        let data: Vec<[f32; 4]> = MEDIUM
            .as_chunks::<16>()
            .0
            .iter()
            .map(|row| std::array::from_fn(|i| f32::from_le_bytes(row.as_chunks::<4>().0[i])))
            .collect();
        let profile = &data[p.profile_offset as usize..][..p.profile_height_count as usize * 7];
        let heights: Vec<_> = profile
            .as_chunks::<7>()
            .0
            .iter()
            .map(|row| row[0][0])
            .collect();
        assert!(heights.windows(2).all(|h| h[0] < h[1]));
        for row in profile.as_chunks::<7>().0 {
            assert!(
                row[1..]
                    .iter()
                    .flatten()
                    .all(|x| x.is_finite() && *x >= 0.0)
            );
        }
        assert!(p.solar_irradiance().iter().all(|x| *x > 0.0));
    }

    #[test]
    fn unchanged_view_reuses_both_caches() {
        let calibration = mapping::Calibration::EARTH;
        let mut frame = FrameState::new(Parameters::earth());
        let view = View::default();
        assert_eq!(
            frame.prepare(view, &calibration).unwrap(),
            Update {
                sky: true,
                aerial: true
            }
        );
        frame.commit();
        assert_eq!(
            frame.prepare(view, &calibration).unwrap(),
            Update::default()
        );
    }

    #[test]
    fn azimuth_rotation_reuses_axisymmetric_sky() {
        let calibration = mapping::Calibration::EARTH;
        let mut frame = FrameState::new(Parameters::earth());
        let view = View {
            sun_direction: [0.0, 0.6, 0.8],
            ..View::default()
        };
        frame.prepare(view, &calibration).unwrap();
        frame.commit();
        let mapping = frame.mapping;
        let changed = View {
            sun_direction: [0.8, 0.6, 0.0],
            ..view
        };
        assert_eq!(
            frame.prepare(changed, &calibration).unwrap(),
            Update {
                sky: false,
                aerial: true
            }
        );
        assert_eq!(frame.mapping, mapping);
    }

    #[test]
    fn projection_changes_only_aerial() {
        let calibration = mapping::Calibration::EARTH;
        let mut frame = FrameState::new(Parameters::earth());
        let view = View::default();
        frame.prepare(view, &calibration).unwrap();
        frame.commit();
        let changed = View {
            right: [2.0, 0.0, 0.0],
            ..view
        };
        assert_eq!(
            frame.prepare(changed, &calibration).unwrap(),
            Update {
                sky: false,
                aerial: true
            }
        );
    }

    #[test]
    fn height_invalidates_both_observer_caches() {
        let calibration = mapping::Calibration::EARTH;
        let mut frame = FrameState::new(Parameters::earth());
        frame.prepare(View::default(), &calibration).unwrap();
        frame.commit();
        assert_eq!(
            frame
                .prepare(
                    View {
                        altitude_km: 12.0,
                        ..View::default()
                    },
                    &calibration
                )
                .unwrap(),
            Update {
                sky: true,
                aerial: true
            }
        );
    }

    #[test]
    fn sun_elevation_invalidates_both_observer_caches() {
        let calibration = mapping::Calibration::EARTH;
        let mut frame = FrameState::new(Parameters::earth());
        frame
            .prepare(
                View {
                    sun_direction: [0.0, 0.6, 0.8],
                    ..View::default()
                },
                &calibration,
            )
            .unwrap();
        frame.commit();
        assert_eq!(
            frame
                .prepare(
                    View {
                        sun_direction: [0.0, 0.8, 0.6],
                        ..View::default()
                    },
                    &calibration
                )
                .unwrap(),
            Update {
                sky: true,
                aerial: true
            }
        );
    }

    #[test]
    fn color_multiplier_changes_only_aerial() {
        let calibration = mapping::Calibration::EARTH;
        let mut frame = FrameState::new(Parameters::earth());
        frame.prepare(View::default(), &calibration).unwrap();
        frame.commit();
        assert_eq!(
            frame
                .prepare(
                    View {
                        radiance_scale: [0.5, 1.0, 2.0],
                        ..View::default()
                    },
                    &calibration
                )
                .unwrap(),
            Update {
                sky: false,
                aerial: true
            }
        );
    }

    #[test]
    fn rejected_view_preserves_valid_cache_key() {
        let calibration = mapping::Calibration::EARTH;
        let mut frame = FrameState::new(Parameters::earth());
        frame.prepare(View::default(), &calibration).unwrap();
        frame.commit();
        assert!(
            frame
                .prepare(
                    View {
                        right: [0.0, 0.0, 1.0],
                        ..View::default()
                    },
                    &calibration
                )
                .is_err()
        );
        assert_eq!(
            frame.prepare(View::default(), &calibration).unwrap(),
            Update::default()
        );
    }

    #[test]
    fn replacing_an_unrecorded_change_restores_mapping() {
        let calibration = mapping::Calibration::EARTH;
        let mut frame = FrameState::new(Parameters::earth());
        frame.prepare(View::default(), &calibration).unwrap();
        frame.commit();
        let mapping = frame.mapping;
        frame
            .prepare(
                View {
                    altitude_km: 12.0,
                    ..View::default()
                },
                &calibration,
            )
            .unwrap();
        assert_eq!(
            frame.prepare(View::default(), &calibration).unwrap(),
            Update::default()
        );
        assert_eq!(frame.mapping, mapping);
    }

    #[test]
    fn chart_rows_cover_ordered_elevation_intervals() {
        let calibration = mapping::Calibration::EARTH;
        for height in [0.0, 0.2, 120.0, 400.0] {
            let (cache, layout) = calibration.cache(height, 0.1);
            assert!(cache.iter().flatten().all(|x| x.is_finite()));
            let counts = [layout[2], layout[3] - layout[2], SKY_SIZE - layout[3]];
            let mut row = 12;
            for (chart, count) in counts.into_iter().enumerate() {
                if count == 0 {
                    continue;
                }
                let rows = &cache[row..row + count as usize];
                assert!(rows.windows(2).all(|v| v[0][1] <= v[1][1]));
                assert_eq!(rows[0][1], cache[chart * 4][2]);
                assert_eq!(rows.last().unwrap()[1], cache[chart * 4][3]);
                row += count as usize;
            }
        }
    }

    #[test]
    fn aerial_basis_preserves_ndc_center_and_axis_scales() {
        let view = View {
            forward: [1.0, 0.0, 0.0],
            right: [0.0, 0.0, -2.0],
            up: [0.0, 0.5, 0.0],
            ..View::default()
        }
        .validated()
        .unwrap();
        let p = view.aerial_parameters();
        let direction = |x: f32, y: f32| {
            std::array::from_fn::<_, 3, _>(|i| p[0][i] * x + p[1][i] * y + p[3][i])
        };
        assert_eq!(direction(0.0, 0.0), [1.0, 0.0, 0.0]);
        assert_eq!(direction(1.0, 1.0), [1.0, 0.5, -2.0]);
    }
}
