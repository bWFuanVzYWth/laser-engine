// RoboCute 来源与 Apache-2.0 许可见 crates/openpbr/assets/NOTICE.md。

#language slang 2026
module openpbr_dielectric_thin_wall;

import openpbr_dielectric_contract;
import openpbr_contract_sample;
import openpbr_math_fresnel;
import openpbr_math_spectrum;

__exported import openpbr_math_delta;

namespace openpbr {
namespace kernel {
public func transmission_thin_wall_rt(cosine_theta : float, state : TransmissionState)
    -> InterfaceResponse {
    return thin_wall_rt(cosine_theta, state.specular_fresnel, state.transmission_tint,
                        state.transmission_volume.extinction);
}
} // namespace kernel
} // namespace openpbr
