// RoboCute 来源与 Apache-2.0 许可见 crates/openpbr/assets/NOTICE.md。

#language slang 2026
module dielectric_sample;

import contract_volume_sample;
import dielectric_contract;
import dielectric_refract;
import dielectric_volume;
import contract_flags;
import contract_volume;
import contract_sample;

namespace openpbr {
namespace kernel {
public func transmission_sample(wi : float3, random_value : float3, state : TransmissionState,
                                sampling_flags : uint, medium : Volume) -> SampleResult {
    var result : SampleResult;
    result.medium = medium;
    result.ray_t = state.ray_t;
    result.proposal = transmission_sample_raw(wi, random_value, transmission_closure_state(state),
                                              sampling_flags);
    apply_transmission_volume_transition(state, result);
    return result;
}
} // namespace kernel
} // namespace openpbr
