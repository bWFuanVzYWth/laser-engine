// RoboCute 来源与 Apache-2.0 许可见 crates/openpbr/assets/NOTICE.md。

#language slang 2026
module openpbr_contract_volume_sample;

import openpbr_contract_sample;
import openpbr_contract_volume;

namespace openpbr {
namespace kernel {
public struct SampleResult {
    public var proposal : Proposal;
    public var medium : Volume;
    public var ray_t : float;
};
} // namespace kernel
} // namespace openpbr
