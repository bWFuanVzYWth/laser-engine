// RoboCute 来源与 Apache-2.0 许可见 crates/openpbr/assets/NOTICE.md。

#language slang 2026
module math_delta;

import contract_sample;
import contract_flags;
import math_fresnel;
import math_spectrum;
import delta_policy;

namespace openpbr {
namespace kernel {
public func guarded_thin_wall_series_reciprocal(round_trip : float3) -> float3 {
    return float3(1.0) / max(float3(denominator_tolerance), float3(1.0) - square(round_trip));
}

public func thin_wall_rt(cosine_theta : float, specular_fresnel : SpecularFresnel,
                         transmission_tint : float3, extinction : float3) -> InterfaceResponse {
    let fresnel : InterfaceResponse = specular_interface_response(specular_fresnel, cosine_theta);
    let t0 : float = specular_fresnel.ior == 1.0
                         ? cosine_theta * cosine_theta
                         : 1.0 - (1.0 - cosine_theta * cosine_theta) / square(specular_fresnel.ior);
    if (t0 <= 0.0) {
        return fresnel;
    }
    let cosine_theta_i : float = sqrt(t0);
    let absorption : float3 = transmission_tint * exp(-extinction / cosine_theta_i);
    let inverse_series : float3 =
                             guarded_thin_wall_series_reciprocal(fresnel.reflection * absorption);
    var result : InterfaceResponse;
    result.transmission = square(fresnel.transmission) * absorption * inverse_series;
    result.reflection = fresnel.reflection * (float3(1.0) + result.transmission * absorption);
    return result;
}

func refractive_delta_weights(InterfaceResponse rt, bool can_refract, uint sampling_flags,
                              bool sqrt_proposal) -> float2 {
    let r = is_reflective(sampling_flags) ? spectrum_to_weight(rt.reflection) : 0.;
    let t =
        can_refract && is_transmissive(sampling_flags) ? spectrum_to_weight(rt.transmission) : 0.;
    return sqrt_proposal ? openpbr::sampling::delta_probabilities(r, t) : float2(r, t);
}

/// 给已验证满足镜面方向约束的反射或透射事件返回概率质量，次序为 R、T。
/// wi 指向上一顶点，在固定材料法线坐标中用 z 的符号表示介质侧。
public func refractive_delta_mass(float3 wi, SpecularFresnel fresnel, uint sampling_flags,
                                  bool sqrt_proposal = true) -> float2 {
    if (wi.z == 0.)
        return float2(0.);
    let rt = specular_interface_response(fresnel, wi.z);
    let refracted = specular_fresnel_refract(fresnel, -wi, float3(0., 0., 1.));
    let weights =
        refractive_delta_weights(rt, refracted.valid != 0u, sampling_flags, sqrt_proposal);
    let total = weights.x + weights.y;
    return total > 0. ? weights / total : float2(0.);
}

/// 模式在编译期选择。固体透射的 eta 修正只影响响应，离散概率保持一致。
public func refractive_delta_sample<let balanced : bool = false,
                                    let mode : TransportMode = TransportMode.Radiance>(
    wi : float3, random_event : float, specular_fresnel : SpecularFresnel, sampling_flags : uint,
    sqrt_proposal : bool = true) -> Proposal {
    let rt = specular_interface_response(specular_fresnel, wi.z);
    var reflection : float3 = rt.reflection;
    let transmission : float3 = rt.transmission;
    let refracted : RefractResult =
                        specular_fresnel_refract(specular_fresnel, -wi, float3(0.0, 0.0, 1.0));
    let weights =
        refractive_delta_weights(rt, refracted.valid != 0u, sampling_flags, sqrt_proposal);
    let reflection_probability = weights.x;
    let transmission_probability = weights.y;
    if (refracted.valid == 0u)
        reflection = float3(1.0);
    let probability_sum : float = reflection_probability + transmission_probability;
    if (probability_sum == 0.0) {
        return empty_proposal();
    }
    var result : Proposal = empty_proposal();
    if (random_event < transmission_probability / probability_sum) {
        var wo : float3 = refracted.wo;
        if (wi.z * wo.z >= 0.0) {
            return empty_proposal();
        }
        result.wo = wo;
        result.eta = refracted.relative_ior;
        result.response.value = transmission;
        if (mode == TransportMode.Radiance)
            result.response.value /= square(refracted.relative_ior);
        result.response.flags = LOBE_DELTA_TRANSMISSION;
        result.pdf = transmission_probability / probability_sum;
    } else {
        var wo : float3 = reflect(-wi, float3(0.0, 0.0, 1.0));
        if (wi.z * wo.z < 0.0) {
            return empty_proposal();
        }
        result.wo = wo;
        result.response.value = reflection;
        result.response.flags = LOBE_DELTA_REFLECTION;
        result.pdf = reflection_probability / probability_sum;
    }
    return result;
}

public func thin_wall_delta_sample<let balanced : bool = false>(wi : float3, random_event : float,
                                                                specular_fresnel : SpecularFresnel,
                                                                transmission_tint : float3,
                                                                extinction : float3,
                                                                sampling_flags : uint) -> Proposal {
    var result : Proposal = empty_proposal();
    if (wi.z <= 0.0 || !is_delta(sampling_flags)) {
        return result;
    }
    let rt : InterfaceResponse =
                 thin_wall_rt(wi.z, specular_fresnel, transmission_tint, extinction);
    var reflection_probability : float = spectrum_to_weight(rt.reflection);
    var transmission_probability : float = spectrum_to_weight(rt.transmission);
    if (!is_reflective(sampling_flags)) {
        reflection_probability = 0.0;
    }
    if (!is_transmissive(sampling_flags)) {
        transmission_probability = 0.0;
    }
    // 所有 delta T/R 共用平方根提案，包括深层界面；balanced 只再影响连续闭包。
    let probabilities =
        openpbr::sampling::delta_probabilities(reflection_probability, transmission_probability);
    reflection_probability = probabilities.x;
    transmission_probability = probabilities.y;
    let probability_sum : float = reflection_probability + transmission_probability;
    if (probability_sum == 0.0) {
        return result;
    }
    result.wo = reflect(-wi, float3(0.0, 0.0, 1.0));
    result.pdf = 1.0;
    if (random_event < transmission_probability / probability_sum) {
        result.response.value = rt.transmission;
        result.pdf *= transmission_probability / probability_sum;
        result.response.flags = LOBE_DELTA_TRANSMISSION;
        result.wo.z = -result.wo.z;
    } else {
        result.response.value = rt.reflection;
        result.pdf *= reflection_probability / probability_sum;
        result.response.flags = LOBE_DELTA_REFLECTION;
    }
    return result;
}
} // namespace kernel
} // namespace openpbr
