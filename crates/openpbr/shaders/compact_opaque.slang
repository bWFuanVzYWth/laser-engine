// RoboCute 来源与 Apache-2.0 许可见 crates/openpbr/assets/NOTICE.md。
#language slang 2026
module compact_opaque;
import compact_lobes;
import opaque_state;
import contract_energy_lut;
import subsurface;

namespace openpbr::kernel {
/// 覆盖 MERS 不透明表面的持久表示：17 个 FP32 标量，68 B；不是硬件寄存器/RT stack 大小。
/// 标量粗糙度、白色介电 Fresnel，薄层颜色由底色等比导出；不接受独立 SSS 颜色。
/// 全部提案概率原样保留，包含零总能量状态。
/// 只在 prepare 时访问 LUT；expand 不持有资源，也不查询 LUT。
/// wi/wo 遵守 kernel 的局部坐标契约；frame 由调用方重建，不属于此表示。
public struct CompactOpaqueState {
    public float3 color;
    public float subsurface_scale;
    public float alpha, energy_ior, metalness, subsurface;
    public float2 dielectric_energy;
    public float conductor_ratio;
    public MixState metal_proposal, diffuse_mix;
    public float2 layer_weights;
};

/// MERS 底色表示期望的薄层反射颜色；按 2/3 反射份额反推反照率并等比封顶。
/// 输入 color 是有限的 [0,1] RGB；调用方用 saturate(color * scale) 重建薄层反照率。
public func mers_subsurface_scale(float3 color) -> float {
    return 1.5 / max(1., 1.5 * max(color.x, max(color.y, color.z)));
}

/// 输入颜色/权重/粗糙度位于 [0,1]，IOR 位于 MERS 的 [1,2.5]；wi 为局部单位方向。
/// 准备时缓存有效 IOR 和导体补偿比例；纯金属和匹配 IOR 保留零次查表快路。
public func prepare_compact_opaque<EnergyLut>(EnergyLut energy, float3 color, float roughness,
                                              float ior, float subsurface, float metalness,
                                              float3 wi) -> CompactOpaqueState where EnergyLut
    : openpbr::IEnergyLut {
    let scale = metalness < 1. && subsurface > 0. ? mers_subsurface_scale(color) : 1.;
    let sss_color = saturate(color * scale);
    let expanded =
        metallic_state(energy, color, sss_color, roughness, ior, subsurface, metalness, wi);
    CompactOpaqueState state;
    state.color = color;
    state.subsurface_scale = scale;
    state.alpha = expanded.microfacet.alpha.x;
    // 导体不消费 IOR；正值仍标识 PBR，零值留给调用方的 Lambert 回退。
    state.energy_ior = metalness == 1. ? 1. : expanded.dielectric_fresnel.energy_ior;
    state.metalness = expanded.metalness;
    state.subsurface = expanded.subsurface_weight;
    state.dielectric_energy = expanded.dielectric_multiple_scattering.xz;
    state.conductor_ratio = expanded.conductor_ratio;
    state.metal_proposal = expanded.metal_proposal;
    state.diffuse_mix = expanded.diffuse_mix;
    state.layer_weights =
        float2(expanded.layer.base_sample_weight, expanded.layer.specular_sample_weight);
    return state;
}

/// 只重建常量、重复字段及透过率。结果只在一个 evaluate/sample 阶段内存活。
public func expand_compact_opaque(CompactOpaqueState source) -> OpaqueState {
    OpaqueState state = {};
    let conductor = source.metalness == 1.;
    state.kind = conductor                 ? FULL_COMPACT_OPAQUE_CONDUCTOR
                 : source.subsurface == 1. ? FULL_COMPACT_OPAQUE_SUBSURFACE
                 : source.subsurface > 0.  ? FULL_COMPACT_OPAQUE_MIXED_SUBSURFACE
                                           : FULL_COMPACT_OPAQUE_DIELECTRIC;
    state.metalness = source.metalness;
    state.metal_proposal = source.metal_proposal;
    state.microfacet.alpha = float2(source.alpha);
    if (source.metalness > 0.) {
        state.conductor_fresnel.f0 = saturate(source.color);
        state.conductor_fresnel.f82 = 1.;
        state.conductor_fresnel.f90 = 1.;
        state.conductor_fresnel.weight = 1.;
        state.conductor_fresnel.energy_f0 = saturate(source.color);
        state.conductor_ratio = source.conductor_ratio;
    }
    if (conductor)
        return state;
    state.base_color = source.color;
    state.subsurface_color = saturate(source.color * source.subsurface_scale);
    state.subsurface_weight = source.subsurface;
    state.subsurface_anisotropy = FULL_PT_SUBSURFACE_ANISOTROPY;
    // opaque 核对原始 IOR 只检查是否匹配；在 MERS 域内与有效 IOR 的匹配判定相同。
    state.dielectric_fresnel.ior = source.energy_ior;
    state.dielectric_fresnel.energy_ior = source.energy_ior;
    state.dielectric_fresnel.color = 1.;
    // opaque 核只消费反射补偿 x 与方向反射率 z，透射补偿不进入此契约。
    state.dielectric_multiple_scattering =
        float3(source.dielectric_energy.x, 0., source.dielectric_energy.y);
    state.diffuse_mix = source.diffuse_mix;
    state.layer.transmittance_in = float3(1. - source.dielectric_energy.y);
    state.layer.base_sample_weight = source.layer_weights.x;
    state.layer.specular_sample_weight = source.layer_weights.y;
    return state;
}
} // namespace openpbr::kernel
