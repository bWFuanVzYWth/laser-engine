// RoboCute 来源与 Apache-2.0 许可见 crates/openpbr/assets/NOTICE.md。

#language slang 2026
module openpbr_contract_volume;

import openpbr_contract_flags;

namespace openpbr {
namespace kernel {
public struct Volume {
    public var extinction : float3;
    public var albedo : float3;
    public var anisotropy : float;
    public var ior : float;
    public var medium_id : uint;
    public var ior_encoding : uint;
};

// A ray carries exactly one resolved medium. Zero is the explicit vacuum endpoint.
public func vacuum_volume() -> Volume {
    var medium : Volume = {};
    medium.ior = 1.0;
    return medium;
}
} // namespace kernel
} // namespace openpbr
