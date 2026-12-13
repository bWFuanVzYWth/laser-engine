// SPDX-License-Identifier: GPL-3.0-only AND Apache-2.0
/// MERS 的固定波长包共路径核；方向只由 lane0 决定，返回全部 lane 的响应和边缘 PDF。
module mers_hwss;
import spectrum_packet;
import compact_lobes;
import contract_energy_lut;
import math_microfacet_distribution;
import math_microfacet_energy;
import math_microfacet_measure;
import math_fresnel;
import math_spectrum;
import contract_flags;
import contract_sample;
import math;

namespace openpbr::hwss {
/// 2*N+9个FP32标量（默认N=4时68 B）：两份反射谱、标量材质及共享能量；无资源或展开提案权重。
/// wi 为面向观察者的局部单位方向；颜色是同一波长包的[0,1]反射率，IOR非色散。
public struct State {
    public SpectralPacket color, subsurface_color;
    public float alpha, ior, metalness, subsurface;
    public float2 dielectric_energy, conductor_ab;
    public float conductor_ratio;
};
/// 连续或离散事件的逐波长响应和完整边缘密度/概率质量；flags是全部lane的事件并集。
public struct Evaluation {
    public SpectralPacket response, pdf;
    public uint flags;
};
/// 全部波长共享一个出射方向；拒绝样本的flags为零。
public struct Sample {
    public float3 direction;
    public Evaluation value;
};
struct Pair {
    SpectralPacket first, second;
};
func normalize_pair(SpectralPacket a, SpectralPacket b) -> Pair {
    // 两项均非负。零和意味着分子同时为零，分母下界已覆盖该情况。
    let inverse = SpectralPacket(1.) / max(a + b, SpectralPacket(1e-30));
    return {a * inverse, b * inverse};
}
func mix_pair(float weight, SpectralPacket a, SpectralPacket b) -> Pair {
    if (weight == 0.)
        return {SpectralPacket(1), SpectralPacket(0)};
    if (weight == 1.)
        return {SpectralPacket(0), SpectralPacket(1)};
    return normalize_pair((1. - weight) * a, weight * b);
}
func metal_weights(State s) -> Pair {
    let base = lerp(s.color, s.subsurface_color, s.subsurface);
    let R = s.dielectric_energy.y;
    let metal =
        (s.color * s.conductor_ab.x + s.conductor_ab.y) * (1. + s.color * s.conductor_ratio);
    return normalize_pair((1. - s.metalness) * (R + (1. - R) * base), s.metalness * metal);
}
func layer_weights(State s) -> Pair {
    let base = lerp(s.color, s.subsurface_color, s.subsurface);
    return normalize_pair((1. - s.dielectric_energy.y) * base,
                          SpectralPacket(s.dielectric_energy.y));
}
// 方向选择只读 hero，不构造 6*N 个全包权重；零和及极小和的规则与 normalize_pair 相同。
func hero_normalize(float a, float b) -> float2 {
    return float2(a, b) / max(a + b, 1e-30);
}
func hero_metal_weights(State s) -> float2 {
    let color = packet_lane(s.color, 0);
    let base = lerp(color, packet_lane(s.subsurface_color, 0), s.subsurface);
    let R = s.dielectric_energy.y;
    let metal = (color * s.conductor_ab.x + s.conductor_ab.y) * (1. + color * s.conductor_ratio);
    return hero_normalize((1. - s.metalness) * (R + (1. - R) * base), s.metalness * metal);
}
func hero_layer_weights(State s) -> float2 {
    let base = lerp(packet_lane(s.color, 0), packet_lane(s.subsurface_color, 0), s.subsurface);
    return hero_normalize((1. - s.dielectric_energy.y) * base, s.dielectric_energy.y);
}
func primary_has_reflection(State s) -> bool {
    return s.metalness > 0. || s.dielectric_energy.y > 0.;
}
// 两条首表面路径合计的边缘概率。单一有效族由两条路径共同采样。
func primary_reflection_mass(State s) -> SpectralPacket {
    if (!primary_has_reflection(s))
        return SpectralPacket(0.);
    let base = (1. - s.dielectric_energy.y) * lerp(s.color, s.subsurface_color, s.subsurface);
    return select(base > 0., SpectralPacket(0.5), SpectralPacket(1.));
}
func prepare_energy<Energy : openpbr::IEnergyLut>(Energy energy, State s, float roughness,
                                                  float3 wi) -> State {
    var s = s;
    kernel::Microfacet distribution = {float2(s.alpha)};
    if (s.metalness < 1.)
        s.dielectric_energy = kernel::dielectric_energy<false, true, false, true>(
                                  energy, distribution, wi.z, s.ior, roughness)
                                  .xz;
    if (s.metalness > 0.) {
        s.conductor_ab =
            kernel::microfacet_directional_albedo_coefficients<true>(distribution, wi.z);
        let ess = s.alpha < 1e-4 ? 1. : s.conductor_ab.x + s.conductor_ab.y;
        s.conductor_ratio = (1. - ess) / ess;
    }
    return s;
}

/// 全部波长共享一次能量表查询；导体与匹配IOR零查询。提案概率只在消费阶段重建。
public func prepare<Energy : openpbr::IEnergyLut>(Energy energy, SpectralPacket color,
                                                  SpectralPacket sss, float roughness, float ior,
                                                  float metalness, float subsurface, float3 wi)
    -> State {
    State s = {};
    s.color = color;
    s.subsurface_color = sss;
    s.alpha = roughness * roughness;
    s.ior = kernel::ior_adjustment(ior, 1.);
    s.metalness = metalness;
    s.subsurface = subsurface;
    return prepare_energy(energy, s, roughness, wi);
}
func conductor_fresnel(State s, float cosine) -> SpectralPacket {
    return saturate(lerp(s.color, SpectralPacket(1), kernel::pow5(1. - cosine)));
}
/// 每个顶点的连续提案权重。只可配合同一 State 和分裂模式使用，不能跨顶点复用。
/// Lambert 不读此结构。纯导体只有高光，理想镜面质量与连续提案共用 glossy 权重。
public struct DirectionWeights {
    public SpectralPacket interior, glossy;
};
/// 合并金属与介电层的方向权重。漫反射和次表面的条件概率留到实际求值时计算。
/// 金属与涂层的粗糙反射使用同一个 VNDF，因此两者的边缘概率可以直接相加。
public func direction_weights(State s, bool primary_split) -> DirectionWeights {
    if (s.ior == 0.)
        return {};
    if (s.metalness == 1.)
        return {SpectralPacket(0.), SpectralPacket(1.)};
    if (primary_split) {
        let q = primary_reflection_mass(s);
        return {1. - q, q};
    }
    let layer = layer_weights(s);
    if (s.metalness == 0.)
        return {layer.first, layer.second};
    let metal = metal_weights(s);
    return {metal.first * layer.first, metal.first * layer.second + metal.second};
}
/// 共用一次反射几何；每个波长保留自身的lobe提案概率，供HWSS路径密度更新。
public func evaluate(float3 wi, float3 wo, State s, DirectionWeights weights) -> Evaluation {
    if (s.ior == 0.) {
        let density = wi.z >= 0. && wo.z > 0. ? wo.z * math::FRAC_1_PI : 0.;
        return {s.color * density, SpectralPacket(density), kernel::LOBE_DIFFUSE_REFLECTION};
    }
    kernel::Microfacet distribution = {float2(s.alpha)};
    let r = kernel::evaluate_reflection_impl<false, true>(wi, wo, distribution, kernel::LOBE_ALL,
                                                          kernel::LOBE_REFLECTION);
    Evaluation result = {};
    if (s.metalness < 1.) {
        let reflected = wi.z * wo.z > 0.;
        let cosine = abs(wo.z) * math::FRAC_1_PI;
        let lambert = wi.z >= 0. && wo.z > 0. ? cosine : 0.;
        let side = reflected ? 0.6666666865348816 : 0.3333333134651184;
        var base = s.color * lambert;
        var base_pdf = SpectralPacket(lambert);
        if (s.subsurface > 0.) {
            let subsurface_pdf = cosine * side;
            base = (1. - s.subsurface) * base + s.subsurface * s.subsurface_color * subsurface_pdf;
            let diffuse = mix_pair(s.subsurface, s.color, s.subsurface_color);
            base_pdf = diffuse.first * lambert + diffuse.second * subsurface_pdf;
        }
        result.pdf = weights.interior * base_pdf + weights.glossy * r.pdf;
        let specular = kernel::dielectric_reflectance(s.ior, r.micro_cosine) * r.factor *
                       s.dielectric_energy.x;
        let interior = (1. - s.dielectric_energy.y) * base;
        result.response = interior + specular;
        let lobe =
            select(reflected, kernel::LOBE_DIFFUSE_REFLECTION, kernel::LOBE_DIFFUSE_TRANSMISSION);
        result.flags = r.flags | select(any(interior > 0.), lobe, 0u);
    }
    // 导体只在需要时求值，不能让多通道 metal 响应跨整个介电层计算存活。
    if (s.metalness > 0.) {
        let metal =
            conductor_fresnel(s, r.micro_cosine) * r.factor * (1. + s.color * s.conductor_ratio);
        if (s.metalness == 1.)
            return {metal, SpectralPacket(r.pdf), r.flags};
        result.response = lerp(result.response, metal, s.metalness);
    }
    return result;
}

/// 单方向调用只构造自己的分支权重。
public func evaluate(float3 wi, float3 wo, State s, bool primary_split = false) -> Evaluation {
    return evaluate(wi, wo, s, direction_weights(s, primary_split));
}
/// 普通 HWSS 提案的逐波长反向 PDF。准备反向状态时重算方向能量和混合权重。
/// wi/wo 使用正向采样的局部帧，wi 在正半球。discrete 只给已确认的理想镜面事件置真，
/// 此时返回离散概率质量。首表面双采样使用另外的提案分布，不调用此接口。
public func reverse_pdf<Energy : openpbr::IEnergyLut>(Energy energy, float3 wi, float3 wo,
                                                      State forward, bool discrete)
    -> SpectralPacket {
    if (wi.z <= 0. || wo.z == 0.)
        return SpectralPacket(0.);
    // 薄表面透射的反向入射侧用翻转后的帧，保持反向入射在正半球。
    let side = wo.z > 0. ? float3(1.) : float3(-1., 1., -1.);
    let backward = prepare_energy(energy, forward, sqrt(forward.alpha), wo * side);
    if (discrete)
        return wo.z > 0. && backward.ior != 0. && backward.alpha < 1e-4
                   ? direction_weights(backward, false).glossy
                   : SpectralPacket(0.);
    return evaluate(wo * side, wi * side, backward).pdf;
}
/// 只有hero lane0决定分支和方向；不逐波长追踪射线，不用RGB或lane平均决定分支。
/// 理论：Wilkie/Nawaz/Droske/Weidlich/Hanika, Hero Wavelength Spectral Sampling,
/// Computer Graphics Forum 33(4), 2014, §3；https://doi.org/10.1111/cgf.12419 。
/// 此处只实现逐 lane 条件响应/PDF；调用方须按 §3.2 组合整条路径密度，不能仅用 hero PDF。
/// 方向选择阶段不调用连续 evaluate；离散质量与 VNDF 导体响应保留采样时的精确结果。
public struct DirectionSample {
    public float3 direction;
    public Evaluation value;
    public bool valid, evaluated;
};
func sample_interior(float2 u, float selection, State s) -> DirectionSample {
    DirectionSample result = {};
    var z = selection;
    var sss = s.subsurface == 1.;
    if (s.subsurface > 0. && s.subsurface < 1.) {
        let diffuse = hero_normalize((1. - s.subsurface) * packet_lane(s.color, 0),
                                     s.subsurface * packet_lane(s.subsurface_color, 0));
        if (diffuse.x + diffuse.y == 0.)
            return result;
        sss = z <= diffuse.y && diffuse.y > 0.;
        if (sss)
            z /= diffuse.y;
    }
    result.direction = kernel::cosine_sample_hemisphere(u);
    if (sss && z <= 0.3333333134651184)
        result.direction.z = -result.direction.z;
    result.valid = true;
    return result;
}
/// 单路径与后续反弹使用混合提案。首表面分裂时仅替换方向选择及对应的密度。
public enum DirectionProposal {
    Mixture,
    PrimaryReflection,
    PrimaryInterior
};

/// 只选择方向；valid=false 时不求值，evaluated=true 时禁止重建 VNDF/离散响应。
/// 分裂时若指定的分支不存在，另一分支仍有完整支持。
public func sample_direction(float3 wi, float3 u, State s,
                             DirectionProposal route = DirectionProposal.Mixture)
    -> DirectionSample {
    let primary_split = route != DirectionProposal.Mixture;
    DirectionSample result = {};
    if (wi.z < 0.)
        return result;
    if (s.ior == 0.) {
        result.direction = kernel::cosine_sample_hemisphere(u.xy);
        result.valid = true;
        return result;
    }
    if (primary_split) {
        let reflection = primary_has_reflection(s);
        let base = lerp(packet_lane(s.color, 0), packet_lane(s.subsurface_color, 0), s.subsurface);
        let interior = s.metalness < 1. && (1. - s.dielectric_energy.y) * base > 0.;
        if (!reflection && !interior)
            return result;
        if (!reflection || (route == DirectionProposal.PrimaryInterior && interior))
            return sample_interior(u.xy, u.z, s);
    } else {
        var z = u.z;
        var specular = s.metalness == 1.;
        if (s.metalness > 0. && s.metalness < 1.) {
            let metal = hero_metal_weights(s);
            if (metal.x + metal.y == 0.)
                return result;
            specular = metal.y > 0. && (z <= metal.y || metal.x == 0.);
            z = specular ? z / metal.y : (z - metal.y) / metal.x;
        }
        if (!specular) {
            let layer = hero_layer_weights(s);
            if (layer.x + layer.y == 0.)
                return result;
            specular = z <= layer.y && layer.y > 0.;
            if (!specular)
                return sample_interior(u.xy, (z - layer.y) / layer.x, s);
        }
    }
    kernel::Microfacet distribution = {float2(s.alpha)};
    let reflection = kernel::sample_reflection_impl<false, true>(
        wi, u, distribution, kernel::LOBE_ALL, kernel::LOBE_REFLECTION);
    if (reflection.proposal.response.flags == 0)
        return result;
    result.direction = reflection.proposal.wo;
    result.valid = true;
    if (s.alpha < 1e-4) {
        result.evaluated = true;
        result.value = {lerp(SpectralPacket(kernel::dielectric_reflectance(s.ior, wi.z)),
                             conductor_fresnel(s, wi.z), s.metalness),
                        direction_weights(s, primary_split).glossy, kernel::LOBE_DELTA_REFLECTION};
    } else if (s.metalness == 1.) {
        result.evaluated = true;
        // 保留VNDF采样时的半向量，窄高光不能经wi+wo重建后再计算另一份PDF。
        result.value = {
            conductor_fresnel(s, reflection.micro_cosine) * reflection.proposal.response.value.x *
                (1. + s.color * s.conductor_ratio),
            SpectralPacket(reflection.proposal.pdf), reflection.proposal.response.flags};
    }
    return result;
}
/// 普通入口复用方向选择；批量求值入口可让多个方向共用一份连续 evaluate 代码。
public func sample(float3 wi, float3 u, State s) -> Sample {
    let proposal = sample_direction(wi, u, s);
    if (!proposal.valid)
        return {};
    return {proposal.direction,
            proposal.evaluated ? proposal.value : evaluate(wi, proposal.direction, s)};
}
} // namespace openpbr::hwss
