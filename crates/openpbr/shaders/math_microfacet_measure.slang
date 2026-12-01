// RoboCute 来源与 Apache-2.0 许可见 crates/openpbr/assets/NOTICE.md。

#language slang 2026
module math_microfacet_measure;

import contract_sample;
import math_spectrum;

namespace openpbr {
namespace kernel {
public func microfacet_effectively_smooth(microfacet : Microfacet) -> bool {
    return reduce_max(microfacet.alpha) < 1.0e-4;
}
} // namespace kernel
} // namespace openpbr
