implementing vcm;

namespace vcm {
// 与宿主 vcm::Cache::workspace_bytes 对应。键后依次是光路顶点、查询数据及 AABB。
public static const uint VCM_KEY_BYTES = 8u;
public static const uint VCM_VERTEX_BYTES = 80u;
public static const uint VCM_QUERY_BYTES = 16u;
public static const uint VCM_KEY_BITS = 31u;
public static const uint VCM_KEY_LIMIT = 1u << VCM_KEY_BITS;
public static const uint VCM_LEAF_WIDTH = 8u;
public static const uint VCM_BOUNDS_BYTES = 32u;

public func vcm_address(uint sorted_count, uint slot) -> uint {
    return VCM_KEY_BYTES * sorted_count + VCM_VERTEX_BYTES * slot;
}

public func vcm_query_base(uint sorted_count, uint vertex_slots) -> uint {
    return vcm_address(sorted_count, vertex_slots);
}

public func vcm_bounds_base(uint sorted_count, uint vertex_slots) -> uint {
    return vcm_query_base(sorted_count, vertex_slots) + VCM_QUERY_BYTES * vertex_slots;
}

/// 光侧与相机侧按同一相机投影计算局部半径。
public struct RadiusField {
    private float3 origin, gradient;
    private float slope, minimum, maximum;

    public __init(Iteration iteration) {
        let frame = iteration.frame;
        let samples = float(frame.x) + 4294967296. * float(frame.z) + 1.;
        let scale = pow(samples, -1. / 6.);
        origin = iteration.radius_origin.xyz;
        gradient = iteration.radius_gradient.xyz * scale;
        slope = iteration.radius_gradient.w * scale;
        minimum = 0.00025 * scale;
        maximum = 0.064 * scale;
    }

    public func at(float3 position) -> float {
        return clamp(dot(gradient, position - origin), minimum, maximum);
    }

    public func bounds_padding(float3 low, float3 high) -> float {
        let furthest = select(gradient >= 0., high, low);
        // d <= r(receiver) <= r(photon) + slope * d。
        return min(maximum, at(furthest) / max(1. - slope, 1e-6));
    }
};

func vcm_morton_lane(uint value) -> uint {
    value = (value | (value << 16u)) & 0x030000ffu;
    value = (value | (value << 8u)) & 0x0300f00fu;
    value = (value | (value << 4u)) & 0x030c30c3u;
    return (value | (value << 2u)) & 0x09249249u;
}

public func vcm_morton(float3 position, float3 origin, float3 scale) -> uint {
    let p = uint3(clamp((position - origin) * scale, 0., 1023.));
    return vcm_morton_lane(p.x) | (vcm_morton_lane(p.y) << 1u) | (vcm_morton_lane(p.z) << 2u);
}
} // namespace vcm
