// SPDX-License-Identifier: GPL-3.0-only AND Apache-2.0
/// 合并响应/PDF 之前的独立组合，保留为 GPU 数值 oracle。
module opaque_reference;
import opaque_state;
import opaque_lobes;
import contract_flags;
import contract_sample;
import math_fresnel;
import service_conversion;
namespace openpbr::reference {
// 保留优化前的分支和独立 eval / PDF 组合，校验随机数映射与完整边缘测度。
public func sample(float3 wi, float3 u, kernel::OpaqueState state) -> kernel::Proposal {
    var result : kernel::Proposal;
    if (state.metalness > 0. && state.metalness < 1.) {
        let pm = state.metal_proposal.second_sample_weight;
        let pd = state.metal_proposal.first_sample_weight;
        if (pm + pd == 0.)
            return kernel::empty_proposal();
        result = pm > 0. && (u.z <= pm || pd == 0.)
                     ? kernel::conductor_sample(wi, float3(u.xy, u.z / pm), state, kernel::LOBE_ALL)
                     : kernel::opaque_layer_sample(wi, float3(u.xy, (u.z - pm) / pd), state, false);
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
                     : kernel::opaque_layer_sample(wi, u, state, false);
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
        result.response = kernel::mix_eval(
            kernel::opaque_layer_eval(wi, wo, state, kernel::LOBE_ALL),
            kernel::conductor_eval(wi, wo, state, kernel::LOBE_ALL), state.metalness);
        result.pdf =
            state.metal_proposal.first_sample_weight * kernel::opaque_layer_pdf(wi, wo, state) +
            state.metal_proposal.second_sample_weight *
                kernel::conductor_pdf(wi, wo, state, kernel::LOBE_ALL);
        return result;
    }
    result.response = state.kind == kernel::FULL_COMPACT_OPAQUE_CONDUCTOR
                          ? kernel::conductor_eval(wi, wo, state, kernel::LOBE_ALL)
                          : kernel::opaque_layer_eval(wi, wo, state, kernel::LOBE_ALL);
    result.pdf = state.kind == kernel::FULL_COMPACT_OPAQUE_CONDUCTOR
                     ? kernel::conductor_pdf(wi, wo, state, kernel::LOBE_ALL)
                     : kernel::opaque_layer_pdf(wi, wo, state);
    return result;
}
} // namespace openpbr::reference
