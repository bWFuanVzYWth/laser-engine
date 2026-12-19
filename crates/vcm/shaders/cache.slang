implementing vcm;

namespace vcm {
// 与宿主 Cache 对应。顶点、连接附加数据和 AABB 分表，同一槽号可直接寻址。
public static const uint VCM_VERTEX_BYTES = 64u;
public static const uint VCM_CONNECTION_BYTES = 16u;
public static const uint VCM_BOUNDS_BYTES = 24u;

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
/// 与相机合并共用的单段光束投影。长轴为查询半径，短轴至少为长轴的一半。
public struct MergeEllipse {
    public float3 minor;
    public float minor_ratio;

    public __init(float3 normal, float3 incoming, float cosine) {
        minor = cross(normal, incoming);
        minor_ratio = clamp(abs(cosine), 0.5, 1.);
    }

    public func squared_radius(float3 displacement, float distance_squared, float height) -> float {
        let along_minor = dot(minor, displacement);
        let stretch_squared = rcp(minor_ratio * minor_ratio) - 1.;
        return distance_squared - height * height +
               stretch_squared * along_minor * along_minor / max(dot(minor, minor), 1e-12);
    }
};

/// 固定对齐的头槽与最多四个通量优先尾槽。槽位内容由场景按返回的地址写入。
public struct LightSlots {
    public uint base, capacity, count;
    public uint first_info;
    private uint head, tail;
    private float4 priority, flux;
    private float threshold;

    /// 容量在管线中固定时可展开槽位选择。必须与宿主的每路径槽数一致。
    public __init(uint slots, uint path) {
        capacity = slots;
        base = path * capacity;
        count = 0u;
        first_info = 0xffffffffu;
        tail = min(4u, capacity);
        head = capacity - tail;
        priority = flux = 0.;
        threshold = 0.;
    }

    /// 选定有效槽地址。返回 0xffffffff 时本顶点未保留。
    [mutating] public func reserve(float throughput, float random, uint info) -> uint {
        var slot = count;
        if (count >= head) {
            let candidate = throughput / max(1. - random, 5.96046448e-8);
            if (count == capacity) {
                uint lowest = 0u;
                [unroll] for (uint i = 1u; i < 4u; ++i) {
                    if (i < tail && priority[i] < priority[lowest])
                        lowest = i;
                }
                threshold = max(threshold, min(candidate, priority[lowest]));
                if (candidate > priority[lowest])
                    slot = head + lowest;
            }
            if (slot < capacity) {
                priority[slot - head] = candidate;
                flux[slot - head] = throughput;
            }
        }
        if (slot == capacity)
            return 0xffffffffu;
        if (slot == 0u)
            first_info = info;
        count = min(count + 1u, capacity);
        return base + slot;
    }

    /// 提交通量逆保留概率权重、首槽中的有效槽数及空槽的非活动 AABB。
    public func finish(RWByteAddressBuffer workspace, Iteration iteration) {
        if (threshold > 0.) {
            [unroll] for (uint i = 0u; i < 4u; ++i) {
                if (i < tail)
                    workspace.Store(vcm_address(base + head + i) + 12u,
                                    asuint(max(flux[i], threshold)));
            }
        }
        workspace.Store(vcm_address(base) + 44u, first_info | (count << 16u));
        [loop] for (uint i = count; i < capacity; ++i) {
            let slot = base + i;
            // Vulkan 以 min.x 为 NaN 标记非活动 AABB。
            workspace.Store(iteration.cache.w + VCM_BOUNDS_BYTES * slot, 0x7fc00000u);
        }
    }
};

} // namespace vcm
