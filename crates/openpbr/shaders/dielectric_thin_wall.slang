// RoboCute 来源与 Apache-2.0 许可见 crates/openpbr/assets/NOTICE.md。

#language slang 2026
module dielectric_thin_wall;

import dielectric_contract;
import contract_sample;
import math_fresnel;
import math_spectrum;

__exported import math_delta;

namespace openpbr {
namespace kernel {
public func transmission_thin_wall_rt(cosine_theta : float, state : TransmissionState)
    -> InterfaceResponse {
    return thin_wall_rt(cosine_theta, state.specular_fresnel, state.transmission_tint,
                        state.transmission_volume.extinction);
}
} // namespace kernel
} // namespace openpbr
