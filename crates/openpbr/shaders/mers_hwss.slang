// SPDX-License-Identifier: GPL-3.0-only AND Apache-2.0
/// MERS 的四波长共路径核；方向只由 lane0 决定，返回全部 lane 的响应和边缘 PDF。
module mers_hwss;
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
/// 17个FP32标量/68 B：两份反射谱、标量材质及共享能量；无资源或展开提案权重。
/// wi 为面向观察者的局部单位方向；颜色是同一波长包的[0,1]反射率，IOR非色散。
public struct State {
    public float4 color, subsurface_color;
    public float alpha, ior, metalness, subsurface;
    public float2 dielectric_energy, conductor_ab;
    public float conductor_ratio;
};
/// 连续或离散事件的四波长响应和完整边缘密度/概率质量；flags是全部lane的事件并集。
public struct Evaluation {
    public float4 response, pdf;
    public uint flags;
};
/// 四波长共享一个出射方向；拒绝样本的flags为零。
public struct Sample {
    public float3 direction;
    public Evaluation value;
};
struct Pair {
    float4 first, second;
};
struct Weights {
    // 源码上24个FP32标量/96 B，仅在一次评估/选样内存在，不跨阴影查询。
    Pair metal, diffuse, layer;
};
func normalize_pair(float4 a, float4 b) -> Pair {
    let sum = a + b;
    let divisor = max(sum, float4(1e-30));
    return {select(sum > 0., a / divisor, float4(0)), select(sum > 0., b / divisor, float4(0))};
}
func mix_pair(float weight, float4 a, float4 b) -> Pair {
    if (weight == 0.)
        return {float4(1), float4(0)};
    if (weight == 1.)
        return {float4(0), float4(1)};
    return normalize_pair((1. - weight) * a, weight * b);
}
func weights(State s) -> Weights {
    let base = lerp(s.color, s.subsurface_color, s.subsurface);
    let R = s.dielectric_energy.y;
    let metal =
        (s.color * s.conductor_ab.x + s.conductor_ab.y) * (1. + s.color * s.conductor_ratio);
    return {mix_pair(s.metalness, R + (1. - R) * base, metal),
            mix_pair(s.subsurface, s.color, s.subsurface_color),
            normalize_pair((1. - R) * base, float4(R))};
}
/// 四波长共享一次能量表查询；导体与匹配IOR零查询。提案概率只在消费阶段重建。
public func prepare<Energy : openpbr::IEnergyLut>(Energy energy, float4 color, float4 sss,
                                                  float roughness, float ior, float metalness,
                                                  float subsurface, float3 wi) -> State {
    State s = {};
    s.color = color;
    s.subsurface_color = sss;
    s.alpha = roughness * roughness;
    s.ior = kernel::ior_adjustment(ior, 1.);
    s.metalness = metalness;
    s.subsurface = subsurface;
    kernel::Microfacet distribution = {float2(s.alpha)};
    if (metalness < 1.)
        s.dielectric_energy = kernel::dielectric_energy<false, true, false, true>(
                                  energy, distribution, wi.z, s.ior, roughness)
                                  .xz;
    if (metalness > 0.) {
        s.conductor_ab =
            kernel::microfacet_directional_albedo_coefficients<true>(distribution, wi.z);
        let ess = s.alpha < 1e-4 ? 1. : s.conductor_ab.x + s.conductor_ab.y;
        s.conductor_ratio = (1. - ess) / ess;
    }
    return s;
}
func conductor_fresnel(State s, float cosine) -> float4 {
    return saturate(lerp(s.color, float4(1), kernel::pow5(1. - cosine)));
}
/// 共用一次反射几何；每个波长保留自身的lobe提案概率，供HWSS路径密度更新。
public func evaluate(float3 wi, float3 wo, State s) -> Evaluation {
    if (s.ior == 0.) {
        let density = wi.z >= 0. && wo.z > 0. ? wo.z * math::FRAC_1_PI : 0.;
        return {s.color * density, float4(density), kernel::LOBE_DIFFUSE_REFLECTION};
    }
    kernel::Microfacet distribution = {float2(s.alpha)};
    let r = kernel::evaluate_reflection_impl<false, true>(wi, wo, distribution, kernel::LOBE_ALL,
                                                          kernel::LOBE_REFLECTION);
    let metal =
        conductor_fresnel(s, r.micro_cosine) * r.factor * (1. + s.color * s.conductor_ratio);
    if (s.metalness == 1.)
        return {metal, float4(r.pdf), r.flags};
    let w = weights(s);
    let reflected = wi.z * wo.z > 0.;
    let cosine = abs(wo.z) * math::FRAC_1_PI;
    let lambert = wi.z >= 0. && wo.z > 0. ? cosine : 0.;
    let side = reflected ? 0.6666666865348816 : 0.3333333134651184;
    let base = (1. - s.subsurface) * s.color * lambert +
               s.subsurface * s.subsurface_color * (cosine * side);
    let base_pdf = w.diffuse.first * lambert + w.diffuse.second * (cosine * side);
    let specular =
        kernel::dielectric_reflectance(s.ior, r.micro_cosine) * r.factor * s.dielectric_energy.x;
    let layer = (1. - s.dielectric_energy.y) * base + specular;
    let layer_pdf = w.layer.first * base_pdf + w.layer.second * r.pdf;
    let flags = r.flags | (any((1. - s.dielectric_energy.y) * base > 0.)
                               ? (reflected ? kernel::LOBE_DIFFUSE_REFLECTION
                                            : kernel::LOBE_DIFFUSE_TRANSMISSION)
                               : 0u);
    return {lerp(layer, metal, s.metalness), w.metal.first * layer_pdf + w.metal.second * r.pdf,
            flags};
}
/// 只有hero lane0决定分支和方向；不分别追踪四条射线，不用RGB/四lane平均决定分支。
public func sample(float3 wi, float3 u, State s) -> Sample {
    Sample result = {};
    if (wi.z < 0.)
        return result;
    if (s.ior == 0.) {
        result.direction = kernel::cosine_sample_hemisphere(u.xy);
        result.value = evaluate(wi, result.direction, s);
        return result;
    }
    let w = weights(s);
    var z = u.z;
    var specular = s.metalness == 1.;
    if (s.metalness > 0. && s.metalness < 1.) {
        if (w.metal.first.x + w.metal.second.x == 0.)
            return result;
        specular = w.metal.second.x > 0. && (z <= w.metal.second.x || w.metal.first.x == 0.);
        z = specular ? z / w.metal.second.x : (z - w.metal.second.x) / w.metal.first.x;
    }
    if (!specular) {
        if (w.layer.first.x + w.layer.second.x == 0.)
            return result;
        specular = z <= w.layer.second.x && w.layer.second.x > 0.;
        if (!specular) {
            z = (z - w.layer.second.x) / w.layer.first.x;
            var sss = s.subsurface == 1.;
            if (s.subsurface > 0. && s.subsurface < 1.) {
                if (w.diffuse.first.x + w.diffuse.second.x == 0.)
                    return result;
                sss = z <= w.diffuse.second.x && w.diffuse.second.x > 0.;
                if (sss)
                    z /= w.diffuse.second.x;
            }
            result.direction = kernel::cosine_sample_hemisphere(u.xy);
            if (sss && z <= 0.3333333134651184)
                result.direction.z = -result.direction.z;
            result.value = evaluate(wi, result.direction, s);
            return result;
        }
    }
    kernel::Microfacet distribution = {float2(s.alpha)};
    let reflection = kernel::sample_reflection_impl<false, true>(
        wi, u, distribution, kernel::LOBE_ALL, kernel::LOBE_REFLECTION);
    if (reflection.proposal.response.flags == 0)
        return result;
    result.direction = reflection.proposal.wo;
    if (s.alpha < 1e-4) {
        result.value = {lerp(float4(kernel::dielectric_reflectance(s.ior, wi.z)),
                             conductor_fresnel(s, wi.z), s.metalness),
                        w.metal.second + w.metal.first * w.layer.second,
                        kernel::LOBE_DELTA_REFLECTION};
    } else if (s.metalness == 1.) {
        // 保留VNDF采样时的半向量，窄高光不能经wi+wo重建后再计算另一份PDF。
        result.value = {conductor_fresnel(s, reflection.micro_cosine) *
                            reflection.proposal.response.value.x *
                            (1. + s.color * s.conductor_ratio),
                        float4(reflection.proposal.pdf), reflection.proposal.response.flags};
    } else
        result.value = evaluate(wi, result.direction, s);
    return result;
}
} // namespace openpbr::hwss
