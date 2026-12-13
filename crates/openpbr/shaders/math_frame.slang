// RoboCute 来源与 Apache-2.0 许可见 crates/openpbr/assets/NOTICE.md。

#language slang 2026
module math_frame;

namespace openpbr {
namespace kernel {
/// 表面方向转换所用的正交坐标系。
public struct Frame {
    public var tangent : float3;
    public var bitangent : float3;
    public var normal : float3;
};

/// 由单位法线构造正交基，符号选择使分母的绝对值不小于 1。
public func frame_from_normal(normal : float3) -> Frame {
    let sign_z = select(normal.z >= 0., 1., -1.);
    let a = -rcp(sign_z + normal.z);
    let b = normal.x * normal.y * a;
    let diag = fma(float2(sign_z, 1.) * normal.xy * normal.xy, a, float2(1., sign_z));
    return {float3(diag.x, sign_z * b, -sign_z * normal.x), float3(b, diag.y, -normal.y), normal};
}

public func to_world(frame : Frame, value : float3) -> float3 {
    return fma(value.z, frame.normal, fma(value.x, frame.tangent, value.y * frame.bitangent));
}

public func to_local(frame : Frame, value : float3) -> float3 {
    return float3(dot(frame.tangent, value), dot(frame.bitangent, value), dot(frame.normal, value));
}
} // namespace kernel
} // namespace openpbr
