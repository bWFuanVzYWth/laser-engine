// SPDX-License-Identifier: GPL-3.0-only AND Apache-2.0
/// 合并响应/PDF 之前的独立组合，保留为 GPU 数值 oracle。
module opaque_reference;
import opaque_state;
import opaque_lobes;
import contract_flags;
import contract_sample;
import math_fresnel;
import service_conversion;
import math_microfacet_distribution;
import math_microfacet_energy;
namespace openpbr::reference {
// 对照保留通用二维 GGX 公式及未缓存的导体补偿算序，不能与生产各向同性入口共用。
func conductor(float3 wi, float3 wo, kernel::OpaqueState state) -> kernel::LocalEvaluation {
    let reflection = kernel::evaluate_reflection_impl<false, false>(
        wi, wo, state.microfacet, kernel::LOBE_ALL, kernel::LOBE_REFLECTION);
    if (reflection.flags == 0)
        return {};
    let ess = kernel::microfacet_directional_albedo_reflection(state.microfacet, wi.z, float3(1),
                                                               float3(1))
                  .x;
    let value = kernel::conductor_reflectance(state.conductor_fresnel, reflection.micro_cosine) *
                reflection.factor * (1. + state.conductor_fresnel.f0 * (1. - ess) / ess);
    return {{value, reflection.flags}, reflection.pdf};
}

func layer(float3 wi, float3 wo, kernel::OpaqueState state) -> kernel::LocalEvaluation {
    let reflection = kernel::evaluate_reflection_impl<false, false>(
        wi, wo, state.microfacet, kernel::LOBE_ALL, kernel::LOBE_REFLECTION);
    let base = state.kind == kernel::FULL_COMPACT_OPAQUE_MIXED_SUBSURFACE
                   ? kernel::mixed_diffuse_eval(wi, wo, state, kernel::LOBE_ALL)
               : state.kind == kernel::FULL_COMPACT_OPAQUE_SUBSURFACE
                   ? kernel::subsurface_eval(wi, wo, state, kernel::LOBE_ALL)
                   : kernel::lambert_eval(wi, wo, state, kernel::LOBE_ALL);
    let pdf = state.kind == kernel::FULL_COMPACT_OPAQUE_MIXED_SUBSURFACE
                  ? kernel::mixed_diffuse_pdf(wi, wo, state, kernel::LOBE_ALL)
              : state.kind == kernel::FULL_COMPACT_OPAQUE_SUBSURFACE
                  ? kernel::subsurface_pdf(wi, wo, state, kernel::LOBE_ALL)
                  : kernel::lambert_pdf(wi, wo);
    let specular = kernel::dielectric_eval_from_base<false>(reflection, state);
    return {kernel::layer_eval(base, specular, state.layer),
            state.layer.base_sample_weight + state.layer.specular_sample_weight <= 0.
                ? 0.
                : lerp(pdf, reflection.pdf, state.layer.specular_sample_weight)};
}

// 保留独立 eval / PDF 组合；漫反射映射已统一为 MERS 余弦采样，不要求复现旧 EON 方向。
public func sample(float3 wi, float3 u, kernel::OpaqueState state) -> kernel::Proposal {
    var result : kernel::Proposal;
    if (state.metalness > 0. && state.metalness < 1.) {
        let pm = state.metal_proposal.second_sample_weight;
        let pd = state.metal_proposal.first_sample_weight;
        if (pm + pd == 0.)
            return kernel::empty_proposal();
        result = pm > 0. && (u.z <= pm || pd == 0.)
                     ? kernel::conductor_sample(wi, float3(u.xy, u.z / pm), state, kernel::LOBE_ALL)
                     : kernel::opaque_layer_sample(wi, float3(u.xy, (u.z - pm) / pd), state);
        if (!kernel::has_sample(result))
            return result;
        if (kernel::is_delta(result.response.flags)) {
            result.response.value =
                lerp(kernel::specular_reflectance(state.dielectric_fresnel, wi.z),
                     kernel::conductor_reflectance(state.conductor_fresnel, wi.z), state.metalness);
            result.response.flags = kernel::LOBE_DELTA_REFLECTION;
            result.pdf = pm + pd * state.layer.specular_sample_weight;
        } else {
            let e = evaluate(wi, result.wo, state);
            result.response = e.response;
            result.pdf = e.pdf;
        }
    } else {
        result = state.kind == kernel::FULL_COMPACT_OPAQUE_CONDUCTOR
                     ? kernel::conductor_sample(wi, u, state, kernel::LOBE_ALL)
                     : kernel::opaque_layer_sample(wi, u, state);
    }
    if (state.metalness == 0. && kernel::has_sample(result) &&
        !kernel::is_delta(result.response.flags)) {
        let e = evaluate(wi, result.wo, state);
        result.response.value = e.response.value;
        result.pdf = e.pdf;
    }
    return result;
}
public func evaluate(wi : float3, wo : float3, state : kernel::OpaqueState)
    -> kernel::LocalEvaluation {
    var result : kernel::LocalEvaluation;
    if (state.metalness > 0.0 && state.metalness < 1.0) {
        let dielectric = layer(wi, wo, state);
        let metal = conductor(wi, wo, state);
        result.response = kernel::mix_eval(dielectric.response, metal.response, state.metalness);
        result.pdf = state.metal_proposal.first_sample_weight * dielectric.pdf +
                     state.metal_proposal.second_sample_weight * metal.pdf;
        return result;
    }
    return state.kind == kernel::FULL_COMPACT_OPAQUE_CONDUCTOR ? conductor(wi, wo, state)
                                                               : layer(wi, wo, state);
}
} // namespace openpbr::reference
