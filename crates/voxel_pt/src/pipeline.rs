//! 为同一帧选择匹配的主光追、导引、视距雾和覆盖率程序。
use crate::Params;
use laser_vulkan::{RayDispatch, RayFeatures, RayProgram, RayProgramVariants, Result};
use voxel_surface::DecodeKey;

/// 主光追的样本与输出契约。只有双路径模式使用绑定 10 作为临时辐射缓冲。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameMode {
    /// 单路径。原生输出由 history_frames 控制累积，RR 的时域历史由 SDK 管理。
    Single,
    /// 首表面路径分裂。两路共用相机点和波长包，后续各自沿普通路径传播。
    PrimarySplit,
}

impl FrameMode {
    /// 创建管线和输出尺寸变化后调用。RR 的输入不大于输出，切换质量时复用该缓冲。
    /// 失败时不可用新尺寸提交。宿主应重试或销毁会话。
    pub fn prepare_extent(self, gpu: &mut RayDispatch) -> Result<()> {
        if self == Self::PrimarySplit {
            let (width, height) = gpu.extent();
            let bytes = (width as u64)
                .checked_mul(height as u64)
                .and_then(|n| n.checked_mul(16))
                .ok_or(laser_vulkan::Error::InvalidInput(
                    "primary radiance extent overflow",
                ))?;
            gpu.allocate_shader_history(bytes)?;
        }
        Ok(())
    }
}

/// 程序字节码及特化常量仅借用至管线创建完成。离屏探针可按相同 ABI 替换阶段。
pub struct Stages<'a> {
    pub program: RayProgram<'a>,
    pub any_hit: &'a [u8],
    pub following: &'a [&'a [u8]],
    pub guides: Option<[&'a [u8]; 3]>,
    /// 雾的 closest-hit 仅读取命中距离，不依赖材质特化常量。
    pub fog: Option<[&'a [u8]; 3]>,
}

impl<'a> Stages<'a> {
    /// 在场景的材质目录确定后生成 SBT 常量。每个键仍占原来的一行，不能再排序或去重。
    /// 合并只影响着色器选择。建网、属性布局和选灯仍使用原始 DecodeKey。
    pub fn hit_constants(keys: &[DecodeKey]) -> Vec<[u32; 4]> {
        use voxel_material::features::{
            DIELECTRIC, FALLBACK, MASK_EMISSION, METALLIC, NATIVE_EMISSION, NONMETAL, PRESET,
            STATIC_GEOMETRY, SUBSURFACE,
        };

        // 静态寻址、薄层和介质决定解码路径。保留无发光组以便完全裁掉反向灯面 PDF。
        // 其余能力取组内并集，避免给整个场景打开不存在的动画、法线或插值。
        let class = |[source, base, overlay, material]: [u32; 4]| {
            let kind = material & (STATIC_GEOMETRY | SUBSURFACE | DIELECTRIC);
            let emits = material & (MASK_EMISSION | NATIVE_EMISSION) != 0;
            // 未提供图集分类的记录不能因合并开始寻址静态预设平面。
            let classified = material & (PRESET | FALLBACK) != 0;
            (source, base, overlay, kind, emits, classified)
        };
        let mut groups = std::collections::BTreeMap::new();
        for key in keys {
            let row = key.constants();
            *groups.entry(class(row)).or_insert(0) |= row[3];
        }
        keys.iter()
            .map(|key| {
                let mut row = key.constants();
                row[3] = groups[&class(row)];
                // 单独的缺省纹素没有金属度标志。与纯金属合并时仍须读取逐纹素金属度。
                if row[3] & (FALLBACK | METALLIC) == FALLBACK | METALLIC {
                    row[3] |= NONMETAL;
                }
                row
            })
            .collect()
    }

    /// 按设备实际启用的特性选取变体。单路径和双路径共用命中载荷。
    pub fn path_trace(features: RayFeatures, mode: FrameMode, rr: bool, fog: bool) -> Self {
        let RayFeatures {
            opacity_micromap: omm,
            shader_reorder: ser,
        } = features;
        let mut program = crate::program(omm, ser);
        if rr {
            program.raygen = crate::rr_raygen(omm, ser);
        }
        let following = if mode == FrameMode::PrimarySplit {
            let shader = crate::primary_split_raygen(omm, ser, rr);
            program.raygen = shader[0];
            program.specialization = &[0];
            &shader[..]
        } else {
            &[][..]
        };
        Self {
            program,
            following,
            any_hit: if omm {
                crate::ANY_HIT_OMM
            } else {
                crate::ANY_HIT
            },
            guides: rr.then(|| crate::optical_guides(omm)),
            fog: fog.then(|| crate::view_fog(omm, rr)),
        }
    }

    /// 离线 PT 共用四波长前缀，进入色散介质后每个波长独立延续，最后合成一次。
    /// 雾和命中布局沿用原生 PT。行带工作区由会话随分辨率准备。
    pub fn offline(
        features: RayFeatures,
        sampling: &'a [u32; 1],
        keys: &'a [[u32; 4]],
        fog: bool,
    ) -> (RayProgramVariants<'a>, Option<&'a [u8]>) {
        const RESOLVE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/dispersion_resolve.spv"));
        macro_rules! pair {
            ($tag:literal) => {{
                const PREFIX: &[u8] =
                    include_bytes!(concat!(env!("OUT_DIR"), "/dispersion_prefix", $tag, ".spv"));
                const SUFFIX: &[u8] =
                    include_bytes!(concat!(env!("OUT_DIR"), "/dispersion_suffix", $tag, ".spv"));
                (PREFIX, &[SUFFIX, RESOLVE])
            }};
        }
        let (prefix, following) = match (features.opacity_micromap, features.shader_reorder) {
            (false, false) => pair!(""),
            (false, true) => pair!("_ser"),
            (true, false) => pair!("_omm"),
            (true, true) => pair!("_omm_ser"),
        };
        let mut stages = Self::path_trace(features, FrameMode::Single, false, fog);
        stages.program.specialization = sampling;
        stages.program.raygen = prefix;
        stages.program.miss = include_bytes!(concat!(env!("OUT_DIR"), "/dispersion_miss.spv"));
        let (program, any_hit) = stages.specialize(keys);
        // 4K 以内尽量整帧派发。更大的目标按每带 8 Mi 像素或设备上限均分。
        (
            program.with_banded_ray_passes(following, [[2, 2], [1, 1]], 8 * 1024 * 1024, 92),
            any_hit,
        )
    }

    /// 为实时窗口同时准备双路径和单路径入口。单路径复用相同的命中、导引和雾阶段。
    /// 无 RR 时两者均用 HDR 载荷，单路径直接显示须将 history_frames 置零。
    /// 默认执行双路径，提交前使用 FrameMode::PrimarySplit.prepare_extent 准备临时辐射缓冲。
    pub fn interactive(
        features: RayFeatures,
        rr: bool,
        sampling: &'a [u32; 1],
        keys: &'a [[u32; 4]],
    ) -> (RayProgramVariants<'a>, Option<&'a [u8]>) {
        let mut stages = Self::path_trace(features, FrameMode::PrimarySplit, rr, true);
        stages.program.specialization = sampling;
        let single = if rr {
            crate::rr_raygen(features.opacity_micromap, features.shader_reorder)
        } else {
            crate::program(features.opacity_micromap, features.shader_reorder).raygen
        };
        let (program, any_hit) = stages.specialize(keys);
        (program.with_single_pass(single), any_hit)
    }

    /// 一行常量对应一个 SBT 槽位。closest-hit 共享相同行，any-hit 仅使用 UV 前缀。
    pub fn specialize(self, keys: &'a [[u32; 4]]) -> (RayProgramVariants<'a>, Option<&'a [u8]>) {
        let program = self.program.with_hit_constants(keys);
        let program = if self.following.is_empty() {
            program
        } else {
            program.with_indexed_ray_passes(self.following)
        };
        (
            program
                .with_guide_stages(self.guides)
                .with_uniform_pre_trace_pass(self.fog)
                .specialize_any_hit_prefix(DecodeKey::UV_CONSTANTS),
            Some(self.any_hit),
        )
    }
}

/// 将材质目录和发光采样表一次性提交。返回设备地址和表的字偏移，零偏移保留给空表。
/// 地址归 dispatch 所有，只可用于下次成功替换之前提交的帧。
pub fn upload_materials(
    dispatch: &mut RayDispatch,
    atlas: Option<&voxel_material::Atlas>,
    aliases: &[u32],
) -> Result<(u64, u32)> {
    let mut words = atlas.map_or_else(|| vec![0], voxel_material::Atlas::gpu_words);
    let offset = if aliases.is_empty() {
        0
    } else {
        u32::try_from(words.len())
            .map_err(|_| laser_vulkan::Error::InvalidInput("material offset overflow"))?
    };
    words.extend_from_slice(aliases);
    let address = dispatch.replace_shader_resources(bytemuck::cast_slice(&words))?;
    Ok((address, offset))
}

impl Params {
    /// 从无历史的实时单样本帧开始，默认每条路径最多追踪 16 条射线。首帧前由宿主绑定场景材质和大气。
    pub fn new(camera: voxel_surface::Camera, sun: [f32; 3], frame: u32) -> Self {
        use bytemuck::Zeroable;
        Self {
            camera,
            previous_camera: camera,
            sun,
            frame,
            sample_group: 1,
            max_path_rays: 16,
            seamless_glass: 1,
            roulette_start: 2,
            ..Self::zeroed()
        }
    }

    /// 在确定本帧输入尺寸后绑定临时雾记录。没有雾通道时清除地址与开关。
    pub fn prepare_fog(&mut self, dispatch: &mut RayDispatch) -> Result<()> {
        self.view_fog = dispatch.prepare_pre_trace_storage(crate::VIEW_FOG_BYTES_PER_PIXEL)?;
        self.view_fog_enabled = u32::from(self.view_fog != 0);
        Ok(())
    }

    /// 为当前相机和上次成功提交的相机设置 RR。采样固定时仍使用独立递增的提交序号。
    /// 失败时放弃本帧，在再次准备之前不得提交。
    /// # Safety
    /// 调用者独占进程 Streamline 生命周期，借入设备必须启用 SDK 所需扩展和特性。
    #[cfg(all(windows, feature = "streamline"))]
    pub unsafe fn prepare_rr(
        &mut self,
        dispatch: &mut RayDispatch,
        application: laser_engine::streamline::Application<'_>,
        quality: laser_engine::streamline::Quality,
        serial: u32,
        fixed_jitter: Option<[f32; 2]>,
    ) -> Result<()> {
        let input = unsafe { dispatch.prepare_reconstruction(application, quality)? };
        let (frame, jitter) = laser_engine::streamline::perspective_frame(
            self.camera,
            self.previous_camera,
            serial,
            self.history_frames == 0,
            dispatch.extent().0 as u32,
            input[0],
            fixed_jitter,
        )
        .ok_or(laser_vulkan::Error::InvalidInput("invalid RR camera"))?;
        dispatch.set_reconstruction_frame(frame)?;
        self.rr_jitter = jitter;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use voxel_material::features::*;
    use voxel_surface::UvRule;

    #[test]
    fn hit_classes_use_only_reachable_features_and_preserve_slots() {
        let rect = DecodeKey::tiled(UvRule::RECTANGLE, None);
        let static_key = |mask| rect.with_material(mask, true, false);
        let plain = static_key(PRESET | NONMETAL);
        let animated = static_key(PRESET | NONMETAL | ANIMATED | INTERPOLATED);
        let native = static_key(PRESET | NONMETAL | NATIVE_EMISSION);
        let mask = static_key(PRESET | NONMETAL | MASK_EMISSION);
        let keys = [
            plain,
            native,
            animated,
            mask,
            static_key(PRESET | NONMETAL | SUBSURFACE),
            static_key(FALLBACK | DIELECTRIC),
            static_key(0),
            DecodeKey::tiled(UvRule::QUAD, None).with_material(FALLBACK, false, false),
            DecodeKey::tiled(UvRule::RECTANGLE, Some(UvRule::RECTANGLE))
                .with_material(FALLBACK, false, false),
            rect,
            rect.with_material(ALL_DECODE, true, false),
            DecodeKey::BLOCK.with_material(FALLBACK, false, false),
        ];
        let rows = Stages::hit_constants(&keys);
        let mut expected = keys.map(DecodeKey::constants);
        expected[0] = animated.constants();
        expected[1][3] |= MASK_EMISSION;
        expected[3] = expected[1];
        assert_eq!(rows, expected);
        assert!(plain.direct_mers());
        assert!(!animated.direct_mers());
        assert_eq!(Stages::hit_constants(&[plain]), [plain.constants()]);
        assert!(Stages::hit_constants(&[]).is_empty());
    }

    #[test]
    fn metallic_preset_does_not_force_fallback_to_metal() {
        let rect = DecodeKey::tiled(UvRule::RECTANGLE, None);
        let metal = rect.with_material(PRESET | METALLIC, false, false);
        let fallback = rect.with_material(FALLBACK, false, false);
        let rows = Stages::hit_constants(&[metal, fallback]);
        assert_eq!(rows[0], rows[1]);
        assert_eq!(
            rows[0][3],
            STATIC_GEOMETRY | PRESET | FALLBACK | METALLIC | NONMETAL
        );
        assert_eq!(Stages::hit_constants(&[metal]), [metal.constants()]);
    }
}
