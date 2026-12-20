//! 逐帧独立采样的 OpenPBR 路径追踪管线。
mod air;
mod pipeline;
pub use pipeline::{FrameMode, Stages, upload_materials};
mod sensor;
mod spectral_sampling;
pub use air::Air;
/// 与本 crate 的光追管线和消融测试共用的 Slang 模块目录。
pub const SHADER_DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/shaders");
/// 与生产管线采用同一透射模型的 Slang 模块目录，供单独编译的探针使用。
pub const MATERIAL_SHADER_DIR: &str = env!("VOXEL_MATERIAL_DIR");
// 阶段函数全部内联进 raygen，生产管线不安装 callable SBT。
voxel_surface::ray_programs!();

/// PT 管线的采样策略。位掩码由宿主在创建会话时传入。
#[derive(Clone, Copy, Default)]
pub struct SamplingStrategies(u32);

impl SamplingStrategies {
    const PRIMARY_SPLIT: u32 = 1;
    const SPECULAR_CHAIN: u32 = 2;

    /// 宿主协议的低两位分别指定首表面路径分裂与镜面链，其他位必须为零。
    pub fn from_bits(bits: u32) -> Option<Self> {
        (bits & !(Self::PRIMARY_SPLIT | Self::SPECULAR_CHAIN) == 0).then_some(Self(bits))
    }

    /// 启用镜面链采样，其余策略保持不变。
    pub fn with_specular_chain(self) -> Self {
        Self(self.0 | Self::SPECULAR_CHAIN)
    }

    /// raygen 的第一个特化常量固定镜面链开关。
    pub fn constants(self) -> [u32; 1] {
        [u32::from(self.0 & Self::SPECULAR_CHAIN != 0)]
    }

    /// 交互窗口读取每帧的 Params::specular_chain，切换时不重建管线。
    pub const INTERACTIVE: [u32; 1] = [2];

    /// 仅在宿主选择实时首表面路径分裂时为真。
    pub fn primary_split(self) -> bool {
        self.0 & Self::PRIMARY_SPLIT != 0
    }
}

/// 首次提交前安装sRGB8、OpenPBR能量、RGB光谱系数与CIE/D65表，由dispatch独占至会话结束。
/// 材质目录换代不需要重传；裸用 program() 的调用方也必须先调用此函数。
pub fn initialize_tables(dispatch: &mut laser_vulkan::RayDispatch) -> laser_vulkan::Result<()> {
    dispatch.set_shader_tables(
        &laser_engine::color::srgb8::decode_table(),
        laser_engine::openpbr::ENERGY_EXTENT,
        laser_engine::openpbr::energy_bytes(),
    )?;
    let texels = color::rgb_spectrum::texture_texels();
    let observer = sensor::observer_table();
    let lookup = spectral_sampling::lookup(&observer);
    dispatch.set_spectrum_tables(
        bytemuck::cast_slice(&observer),
        color::rgb_spectrum::TEXTURE_EXTENT,
        bytemuck::cast_slice(&texels),
        (
            [spectral_sampling::WIDTH as u32, 1],
            bytemuck::cast_slice(&lookup),
        ),
    )
}

/// 对应 path_trace.slang 的绑定 5。太阳向量由着色点指向太阳，零向量关闭太阳。
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Zeroable, bytemuck::Pod)]
pub struct Params {
    pub camera: voxel_surface::Camera,
    pub sun: [f32; 3],
    /// 实时为帧号，逐像素渐进时为从零开始的样本号。与历史重置策略分开。
    pub frame: u32,
    pub materials: u64,
    /// 每条主路径最多追踪 1..=256 条射线，相机射线计为第一条。阴影等辅助查询不计入。
    pub max_path_rays: u32,
    /// 非零时玻璃外表面的颜料与覆盖率统一取正面纹理中心，体吸收仍按传播距离计算。
    pub seamless_glass: u32,
    pub atlas_ticks: [u32; 2],
    pub has_materials: u32,
    pub roulette_start: u32,
    pub seed: u32,
    /// 0 按像素渐进，1 按帧做屏幕分层，其他正值用于对照旧版分组序列。
    pub sample_group: u32,
    pub history_frames: u32,
    pub alias_offset: u32,
    pub previous_camera: voxel_surface::Camera,
    /// 与跨通道工作地址分开判断，避免 shader 为指针判空引入 Int64 能力。
    pub view_fog_enabled: u32,
    /// 仅在镜面链使用逐帧开关时读取，0 禁用。
    pub specular_chain: u32,
    pub rr_jitter: [f32; 2],
    pub air: Air,
    /// 每个输入像素 VIEW_FOG_BYTES_PER_PIXEL 字节的波长投影；零地址跳过视距雾。
    pub view_fog: u64,
}

/// 体素 VCM 的发射、相机、透明测试与独立相机探测程序。
/// 调用方须用每条光路四个顶点槽创建缓存，且每个槽追加 16 字节材质。
#[cfg(feature = "vcm")]
pub fn vcm_program(
    features: laser_vulkan::RayFeatures,
) -> (
    laser_vulkan::RayProgram<'static>,
    &'static [&'static [u8]; 1],
    &'static [u8],
    &'static [u8],
) {
    macro_rules! stage {
        ($name:literal, $suffix:literal) => {{
            let bytes: &'static [u8] =
                include_bytes!(concat!(env!("OUT_DIR"), "/vcm_", $name, $suffix, ".spv"));
            bytes
        }};
    }
    macro_rules! stages {
        ($tag:literal) => {
            (
                stage!("emit", $tag),
                &const { [stage!("gather", $tag)] },
                stage!("probe", $tag),
            )
        };
    }
    let (raygen, camera, probe) = match (features.opacity_micromap, features.shader_reorder) {
        (false, false) => stages!(""),
        (false, true) => stages!("_ser"),
        (true, false) => stages!("_omm"),
        (true, true) => stages!("_omm_ser"),
    };
    let any_hit = if features.opacity_micromap {
        stage!("any_hit", "_omm")
    } else {
        stage!("any_hit", "")
    };
    (
        laser_vulkan::RayProgram {
            callables: &[],
            raygen,
            miss: stage!("miss", ""),
            closest_hit: stage!("hit", ""),
            specialization: &[],
            debug_info: cfg!(shader_debug_info),
        },
        camera,
        any_hit,
        probe,
    )
}

/// 写入 RR 的左上原点 RGBA16F 输入。
pub fn rr_raygen(omm: bool, ser: bool) -> &'static [u8] {
    match (omm, ser) {
        (false, false) => include_bytes!(concat!(env!("OUT_DIR"), "/raygen_main_rr.spv")),
        (false, true) => include_bytes!(concat!(env!("OUT_DIR"), "/raygen_main_ser_rr.spv")),
        (true, false) => include_bytes!(concat!(env!("OUT_DIR"), "/raygen_main_omm_rr.spv")),
        (true, true) => include_bytes!(concat!(env!("OUT_DIR"), "/raygen_main_omm_ser_rr.spv")),
    }
}

/// 两次派发复用相同字节码。第 0 路写绑定 10，第 1 路读取并合成。
fn primary_split_raygen(omm: bool, ser: bool, rr: bool) -> &'static [&'static [u8]; 1] {
    macro_rules! split {
        ($features:literal, $output:literal) => {
            &[include_bytes!(concat!(
                env!("OUT_DIR"),
                "/raygen_main",
                $features,
                "_primary_",
                $output,
                ".spv"
            ))]
        };
    }
    match (omm, ser, rr) {
        (false, false, false) => split!("", "hdr"),
        (false, false, true) => split!("", "rr"),
        (false, true, false) => split!("_ser", "hdr"),
        (false, true, true) => split!("_ser", "rr"),
        (true, false, false) => split!("_omm", "hdr"),
        (true, false, true) => split!("_omm", "rr"),
        (true, true, false) => split!("_omm_ser", "hdr"),
        (true, true, true) => split!("_omm_ser", "rr"),
    }
}

// std140 嵌套结构体必须从 16 B 边界开始。
const _: () = assert!(std::mem::offset_of!(Params, air) == 208);
const _: () = assert!(std::mem::offset_of!(Params, view_fog) == 272);

/// Guide 后、PT 前的独立视距雾程序；覆盖率和主 PT 共享，廉价命中只返回几何距离。
pub fn view_fog(omm: bool, rr: bool) -> [&'static [u8]; 3] {
    let raygen: &[u8] = match (omm, rr) {
        (false, false) => include_bytes!(concat!(env!("OUT_DIR"), "/raygen_main_fog.spv")),
        (false, true) => include_bytes!(concat!(env!("OUT_DIR"), "/raygen_main_fog_rr.spv")),
        (true, false) => include_bytes!(concat!(env!("OUT_DIR"), "/raygen_main_omm_fog.spv")),
        (true, true) => include_bytes!(concat!(env!("OUT_DIR"), "/raygen_main_omm_fog_rr.spv")),
    };
    [
        raygen,
        include_bytes!(concat!(env!("OUT_DIR"), "/miss_main_fog.spv")),
        include_bytes!(concat!(env!("OUT_DIR"), "/closest_hit_main_fog.spv")),
    ]
}

/// 独立 RR 导引程序，与照明管线共享相同的材质记录及覆盖率规则。
pub fn optical_guides(omm: bool) -> [&'static [u8]; 3] {
    let raygen: &[u8] = if omm {
        include_bytes!(concat!(env!("OUT_DIR"), "/raygen_main_omm_guides.spv"))
    } else {
        include_bytes!(concat!(env!("OUT_DIR"), "/raygen_main_guides.spv"))
    };
    [
        raygen,
        include_bytes!(concat!(env!("OUT_DIR"), "/miss_main_guides.spv")),
        include_bytes!(concat!(env!("OUT_DIR"), "/closest_hit_main_guides.spv")),
    ]
}

#[cfg(test)]
mod tests {
    use super::SamplingStrategies;

    #[test]
    fn specular_chain_is_independent_of_primary_split() {
        for bits in 0..4 {
            let sampling = SamplingStrategies::from_bits(bits).unwrap();
            assert_eq!(sampling.primary_split(), bits & 1 != 0);
            assert_eq!(sampling.constants(), [bits >> 1]);
            assert_eq!(sampling.with_specular_chain().constants()[0], 1);
        }
        assert!(SamplingStrategies::from_bits(4).is_none());
    }

    /// 引擎设备契约未启用 16/64 位标量算术；跨阶段打包不得暗中增加这些能力。
    #[test]
    fn view_fog_does_not_require_extra_scalar_capabilities() {
        for omm in [false, true] {
            let mut shaders = Vec::new();
            for rr in [false, true] {
                shaders.extend(super::view_fog(omm, rr));
            }
            shaders.extend(super::optical_guides(omm));
            for code in shaders {
                let words: Vec<u32> = code
                    .chunks_exact(4)
                    .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
                    .collect();
                assert_eq!(words[0], 0x07230203);
                let mut cursor = 5;
                while cursor < words.len() {
                    let count = (words[cursor] >> 16) as usize;
                    assert!(count > 0);
                    if words[cursor] & 65535 == 17 {
                        assert!(
                            ![9, 10, 11, 22].contains(&words[cursor + 1]),
                            "unexpected scalar SPIR-V capability {}",
                            words[cursor + 1]
                        );
                    }
                    cursor += count;
                }
            }
        }
    }
}

include!(concat!(env!("OUT_DIR"), "/fog_layout.rs"));

/// 单波长全辐射相机，替换 `vcm_program` 的通用相机。发射与探测仍须启用第 3 位，
/// 计数、焦散隔离和分项选择必须关闭。色散和日盘镜面链仍可逐帧设置。
#[cfg(feature = "vcm")]
pub fn vcm_mono_camera(features: laser_vulkan::RayFeatures) -> &'static [&'static [u8]; 1] {
    macro_rules! camera {
        ($tag:literal) => {
            &const { [include_bytes!(concat!(env!("OUT_DIR"), "/vcm_mono", $tag, ".spv")) as &[u8]] }
        };
    }
    match (features.opacity_micromap, features.shader_reorder) {
        (false, false) => camera!(""),
        (false, true) => camera!("_ser"),
        (true, false) => camera!("_omm"),
        (true, true) => camera!("_omm_ser"),
    }
}

/// 分层相机与逐像素归并。两通道依次按四层、单层执行。
#[cfg(feature = "vcm")]
pub fn vcm_layered_camera(features: laser_vulkan::RayFeatures) -> &'static [&'static [u8]; 2] {
    macro_rules! stages {
        ($tag:literal) => {{
            &const {
                [
                    include_bytes!(concat!(env!("OUT_DIR"), "/vcm_layered", $tag, ".spv"))
                        as &[u8],
                    include_bytes!(concat!(env!("OUT_DIR"), "/vcm_resolve.spv")) as &[u8],
                ]
            }
        }};
    }
    match (features.opacity_micromap, features.shader_reorder) {
        (false, false) => stages!(""),
        (false, true) => stages!("_ser"),
        (true, false) => stages!("_omm"),
        (true, true) => stages!("_omm_ser"),
    }
}
