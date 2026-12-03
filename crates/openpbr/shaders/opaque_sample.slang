// RoboCute 来源与 Apache-2.0 许可见 crates/openpbr/assets/NOTICE.md。

#language slang 2026
module opaque_sample;

import opaque_state;
import opaque_lobes;
import contract_flags;
import contract_sample;
import opaque_evaluate;
import math_spectrum;
import math_fresnel;
import service_conversion;

namespace openpbr {
namespace kernel {
func metallic_sample(wi : float3, random_value : float3, state : OpaqueState,
                     use_eon_diffuse_mapping : bool) -> Proposal {
    return metallic_sample_impl<false>(wi, random_value, state, use_eon_diffuse_mapping);
}

func metallic_sample_impl<let continuous : bool>(wi : float3, random_value : float3,
                                                 state : OpaqueState,
                                                 use_eon_diffuse_mapping : bool) -> Proposal {
    let m : float = state.metalness;
    let pm = state.metal_proposal.second_sample_weight;
    let pd = state.metal_proposal.first_sample_weight;
    if (pm + pd == 0)
        return empty_proposal();
    var result : Proposal =
                     pm > 0 && (random_value.z <= pm || pd == 0)
                         ? conductor_sample_impl<continuous>(
                               wi, float3(random_value.xy, random_value.z / pm), state, LOBE_ALL)
                         : opaque_layer_sample_impl<continuous>(
                               wi, float3(random_value.xy, (random_value.z - pm) / pd), state,
                               use_eon_diffuse_mapping);
    if (!has_sample(result))
        return result;
    if (is_delta(result.response.flags)) {
        // Both smooth specular lobes put mass on the same reflection direction.
        // Diffuse response/density must never enter this discrete measure.
        result.response.value = lerp(specular_reflectance(state.dielectric_fresnel, wi.z),
                                     conductor_reflectance(state.conductor_fresnel, wi.z), m);
        result.response.flags = LOBE_DELTA_REFLECTION;
        result.pdf = pm + pd * state.layer.specular_sample_weight;
    } else {
        let evaluated : LocalEvaluation = opaque_evaluate_impl<continuous>(wi, result.wo, state);
        result.response = evaluated.response;
        result.pdf = evaluated.pdf;
    }
    return result;
}

public func opaque_sample(wi : float3, random_value : float3, state : OpaqueState) -> Proposal {
    return opaque_sample_impl<false>(wi, random_value, state);
}

/// mixed_metal=false 仅接受端点金属度；continuous=true 仅接受连续微表面。
public func opaque_sample_impl<let continuous : bool, let mixed_metal : bool = true>(
    wi : float3, random_value : float3, state : OpaqueState) -> Proposal {
    if (mixed_metal && state.metalness > 0.0 && state.metalness < 1.0)
        return metallic_sample_impl<continuous>(wi, random_value, state, false);
    return state.kind == FULL_COMPACT_OPAQUE_CONDUCTOR
               ? conductor_sample_impl<continuous>(wi, random_value, state, LOBE_ALL)
               : opaque_layer_sample_impl<continuous>(wi, random_value, state, false);
}

public func opaque_sample_with_eon_diffuse(wi : float3, random_value : float3, state : OpaqueState)
    -> Proposal {
    if (state.metalness > 0.0 && state.metalness < 1.0)
        return metallic_sample(wi, random_value, state, true);
    return state.kind == FULL_COMPACT_OPAQUE_CONDUCTOR
               ? conductor_sample(wi, random_value, state, LOBE_ALL)
               : opaque_layer_sample(wi, random_value, state, true);
}
} // namespace kernel
} // namespace openpbr
