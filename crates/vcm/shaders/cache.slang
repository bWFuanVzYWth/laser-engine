implementing vcm;

namespace vcm {
// 与宿主 Cache 对应。顶点、连接附加数据和 AABB 分表，同一槽号可直接寻址。
public static const uint VCM_VERTEX_BYTES = 64u;
public static const uint VCM_CONNECTION_BYTES = 16u;
public static const uint VCM_BOUNDS_BYTES = 32u;

public func vcm_address(uint slot) -> uint {
    return VCM_VERTEX_BYTES * slot;
}

/// 光侧与相机侧按同一相机投影计算局部半径。
public struct RadiusField {
    private float3 origin, gradient;
    private float slope, minimum, maximum;

    public __init(Iteration iteration) {
        let frame = iteration.frame;
        let samples = float(frame.x) + 4294967296. * float(frame.z) + 1.;
        let scale = pow(samples, -1. / 8.);
        origin = iteration.radius_origin.xyz;
        gradient = iteration.radius_gradient.xyz * scale;
        slope = iteration.radius_gradient.w * scale;
        minimum = 0.00025 * scale;
        maximum = 0.064 * scale;
    }

    public func at(float3 position) -> float {
        return clamp(dot(gradient, position - origin), minimum, maximum);
    }

    /// 查询半径由接收点决定。根据 d <= r(receiver) <= r(photon) + slope * d 保守扩边。
    public func bounds_padding(float photon_radius) -> float {
        return min(maximum, photon_radius / max(1. - slope, 1e-6));
    }
};
} // namespace vcm
