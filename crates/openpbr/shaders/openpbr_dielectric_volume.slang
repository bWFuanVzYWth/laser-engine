// RoboCute 来源与 Apache-2.0 许可见 crates/openpbr/assets/NOTICE.md。

#language slang 2026
module openpbr_dielectric_volume;

import openpbr_contract_volume_sample;
import openpbr_contract_flags;
import openpbr_contract_sample;
import openpbr_contract_volume;
import openpbr_dielectric_contract;

namespace openpbr {
namespace kernel {
public func apply_transmission_volume_transition(state : TransmissionState,
                                                 inout result : SampleResult) -> void {
    if (state.geometry_thin_walled != 0u || !is_transmissive(result.proposal.response.flags)) {
        return;
    }
    result.medium = state.transmission_volume;
    if (state.entering == 0u)
        result.ray_t = 0.0;
}
} // namespace kernel
} // namespace openpbr
