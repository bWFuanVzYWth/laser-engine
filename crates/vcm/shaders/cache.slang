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

public func vcm_radius(uint4 frame, uint4 cache) -> float {
    let iteration = float(frame.x) + 4294967296. * float(frame.z) + 1.;
    return asfloat(cache.z) * pow(iteration, -1. / 6.);
}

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
