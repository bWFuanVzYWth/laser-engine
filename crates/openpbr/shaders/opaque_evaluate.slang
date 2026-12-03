// RoboCute 来源与 Apache-2.0 许可见 crates/openpbr/assets/NOTICE.md。

#language slang 2026
module opaque_evaluate;

import opaque_state;
import opaque_lobes;
import contract_flags;
import math_microfacet_distribution;

namespace openpbr {
namespace kernel {
public func opaque_evaluate(wi : float3, wo : float3, state : OpaqueState) -> LocalEvaluation {
    return opaque_evaluate_impl<false>(wi, wo, state);
}

/// continuous 仅在资源已证明没有离散反射时启用。
public func opaque_evaluate_impl<let continuous : bool, let mixed_metal : bool = true>(
    wi : float3, wo : float3, state : OpaqueState) -> LocalEvaluation {
    // 响应、PDF 及金属混合共享同一半向量、GGX 分布和遮蔽几何。
    let reflection = evaluate_reflection_impl<continuous, true>(wi, wo, state.microfacet, LOBE_ALL,
                                                                LOBE_REFLECTION);
    if (mixed_metal && state.metalness > 0.0 && state.metalness < 1.0) {
        let layer = opaque_layer_evaluate_from_base<continuous>(wi, wo, state, reflection);
        let metal = conductor_eval_from_base<continuous>(reflection, state);
        return {mix_eval(layer.response, metal, state.metalness),
                state.metal_proposal.first_sample_weight * layer.pdf +
                    state.metal_proposal.second_sample_weight * reflection.pdf};
    }
    if (state.kind == FULL_COMPACT_OPAQUE_CONDUCTOR)
        return {conductor_eval_from_base<continuous>(reflection, state), reflection.pdf};
    return opaque_layer_evaluate_from_base<continuous>(wi, wo, state, reflection);
}

public func opaque_evaluate_components(wi : float3, wo : float3, state : OpaqueState)
    -> OpaqueComponents {
    var result : OpaqueComponents;
    result.diffuse = float3(0.0);
    result.specular = float3(0.0);
    if (state.metalness > 0.0 && state.metalness < 1.0) {
        result.diffuse =
            (1.0 - state.metalness) * opaque_layer_eval(wi, wo, state, LOBE_DIFFUSE).value;
        result.specular = lerp(opaque_layer_eval(wi, wo, state, LOBE_SPECULAR | LOBE_DELTA).value,
                               conductor_eval(wi, wo, state, LOBE_ALL).value, state.metalness);
        result.pdf = opaque_evaluate(wi, wo, state).pdf;
        return result;
    }
    if (state.kind == FULL_COMPACT_OPAQUE_CONDUCTOR) {
        result.specular = conductor_eval(wi, wo, state, LOBE_SPECULAR | LOBE_DELTA).value;
        result.pdf = conductor_pdf(wi, wo, state, LOBE_ALL);
        return result;
    }
    result.diffuse = opaque_layer_eval(wi, wo, state, LOBE_DIFFUSE).value;
    result.specular = opaque_layer_eval(wi, wo, state, LOBE_SPECULAR | LOBE_DELTA).value;
    result.pdf = opaque_layer_pdf(wi, wo, state);
    return result;
}
} // namespace kernel
} // namespace openpbr
