implementing vcm;

namespace vcm {
/// 每条探测路径在可连接的散射点中均匀保留一个。零半径表示整条路径没有候选点。
public struct Probe {
    public float4 target;
    private uint count;

    // 跨模块用 {} 聚合初始化只会清零公开字段。计数必须从零开始才能保留首个候选。
    public __init() {
        target = 0.;
        count = 0u;
    }

    [mutating] public func consider(float3 camera, float3 position, float u) {
        count++;
        if (u * float(count) < 1.) {
            // 发射覆盖邻域的宽度与合并核无关。远处保持近似固定的视角。
            target = float4(position, max(0.5, 0.05 * length(position - camera)));
        }
    }
};

/// 每组按自己的混合密度加权，不必遍历全帧探测点。无效成员的概率还给原提议。
public static const uint PROBE_GROUP = 16u;
public static const float PROBE_WEIGHT = 0.75;

public struct SunGuide {
    private uint base;
    private float3 center, u, v;

    public __init(uint address, float3 origin, float3 axis_u, float3 axis_v) {
        base = address;
        center = origin;
        u = axis_u;
        v = axis_v;
    }

    private func disk(RWByteAddressBuffer probes, uint i) -> float3 {
        let point = asfloat(probes.Load4(base + 16u * i));
        let offset = point.xyz - center;
        return float3(dot(offset, u), dot(offset, v), point.w);
    }

    /// 在垂直太阳方向的平面上混合圆盘。不可裁到场景框内，否则密度会改变。
    public func sample(RWByteAddressBuffer probes, float selector, float2 random, float2 fallback)
        -> float2 {
        if (selector >= PROBE_WEIGHT)
            return fallback;
        let i = min(uint(selector * (float(PROBE_GROUP) / PROBE_WEIGHT)), PROBE_GROUP - 1u);
        let d = disk(probes, i);
        let phi = 6.28318530718 * random.y;
        return d.z > 0. ? d.xy + d.z * sqrt(random.x) * float2(cos(phi), sin(phi)) : fallback;
    }

    /// 包含所有重叠圆盘以及退回原分布的分量。
    public func pdf(RWByteAddressBuffer probes, float2 uv, float fallback_pdf) -> float {
        float sum = 0.;
        [loop] for (uint i = 0u; i < PROBE_GROUP; ++i) {
            let d = disk(probes, i);
            let edge = d.xy - uv;
            let r2 = d.z * d.z;
            sum += r2 == 0. ? fallback_pdf : (dot(edge, edge) <= r2 ? 0.31830988618 / r2 : 0.);
        }
        return (1. - PROBE_WEIGHT) * fallback_pdf + (PROBE_WEIGHT / float(PROBE_GROUP)) * sum;
    }
};

/// 面光源向目标邻域发射的均匀圆锥。保留余弦分量以覆盖未探测到的方向。
public struct EmissionCone {
    public float3 axis;
    public float width;

    public __init(float3 origin, float4 target) {
        let delta = target.xyz - origin;
        let r2 = dot(delta, delta);
        axis = delta * rsqrt(max(r2, 1e-20));
        width = target.w > 0. && r2 > 1e-12 ? max(1. - sqrt(r2 / (r2 + target.w * target.w)), 1e-4)
                                            : 0.;
    }

    public func pdf(float3 direction, float cosine_pdf) -> float {
        if (width == 0.)
            return cosine_pdf;
        return 0.5 *
               (cosine_pdf + (dot(axis, direction) >= 1. - width ? 0.15915494309 / width : 0.));
    }
};
} // namespace vcm
