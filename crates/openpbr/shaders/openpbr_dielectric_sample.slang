// RoboCute 来源与 Apache-2.0 许可见 crates/openpbr/assets/NOTICE.md。

#language slang 2026
module openpbr_dielectric_sample;

import openpbr_contract_volume_sample;
import openpbr_dielectric_contract;
import openpbr_dielectric_refract;
import openpbr_dielectric_volume;
import openpbr_contract_flags;
import openpbr_contract_volume;
import openpbr_contract_sample;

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
