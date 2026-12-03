// RoboCute 来源与 Apache-2.0 许可见 crates/openpbr/assets/NOTICE.md。
#language slang 2026
module compact_opaque;
import compact_lobes;
import opaque_state;
import math_microfacet_energy;
import math_spectrum;
import subsurface;

namespace openpbr::kernel {
/// metallic_state 的持久表示：19 个 32-bit 标量，76 B；不是硬件寄存器/RT stack 大小。
/// 仅支持本入口的各向同性不透明 metallic 材料。全部概率原样保留，包含零总能量状态。
/// 只在 prepare 时访问 LUT；expand 不持有资源，也不查询 LUT。
/// wi/wo 遵守 kernel 的局部坐标契约；frame 由调用方重建，不属于此表示。
public struct CompactOpaqueState {
    public float3 color;
    public float3 subsurface_color;
    public float alpha, ior, metalness, subsurface;
    public float2 dielectric_energy;
    public float conductor_ess;
    public MixState metal_proposal, diffuse_mix;
    public float2 layer_weights;
};

/// 准备并收缩一次入射方向的状态；纯金属和匹配 IOR 保留原实现不查表的快路。
public func prepare_compact_opaque<EnergyLut>(EnergyLut energy, float3 color, float3 sss_color,
                                              float roughness, float ior, float subsurface,
                                              float metalness, float3 wi)
    -> CompactOpaqueState where EnergyLut : openpbr::IEnergyLut {
    let expanded =
        metallic_state(energy, color, sss_color, roughness, ior, subsurface, metalness, wi);
    CompactOpaqueState state;
    state.color = color;
    state.subsurface_color = expanded.subsurface_color;
    state.alpha = expanded.microfacet.alpha.x;
    state.ior = ior;
    state.metalness = expanded.metalness;
    state.subsurface = expanded.subsurface_weight;
    state.dielectric_energy = expanded.dielectric_multiple_scattering.xz;
    state.conductor_ess = expanded.conductor_ess;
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
        state.conductor_ess = source.conductor_ess;
    }
    if (conductor)
        return state;
    state.base_color = source.color;
    state.subsurface_color = source.subsurface_color;
    state.subsurface_weight = source.subsurface;
    state.subsurface_anisotropy = FULL_PT_SUBSURFACE_ANISOTROPY;
    state.dielectric_fresnel.ior = source.ior;
    state.dielectric_fresnel.energy_ior = ior_adjustment(source.ior, 1.);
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
