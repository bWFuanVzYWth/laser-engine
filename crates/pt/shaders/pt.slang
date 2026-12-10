module pt;

__include roulette;
__include self_intersection_avoidance;

namespace pt {
/// 把方向 PDF 转成目标表面面积 PDF 时使用的 Jacobian。
/// displacement 指向目标，normal 是目标的单位几何法线。仅用于有限的连续表面连接。
public func surface_density_jacobian(float3 displacement, float3 normal) -> float {
    let distance_squared = dot(displacement, displacement);
    if (distance_squared <= 0.)
        return 0.;
    let direction = displacement * rsqrt(distance_squared);
    return abs(dot(direction, normal)) / distance_squared;
}

/// 光源子路径 Importance 模式的着色法线伴随修正。只乘响应，不乘 PDF。
/// wi 指向上一顶点，wo 指向下一顶点。几何支持域由调用方检查。
public func importance_shading_normal_factor(float3 wi, float3 wo, float3 geometric, float3 shading)
    -> float {
    let denominator = abs(dot(wi, geometric) * dot(wo, shading));
    return denominator > 0. ? abs(dot(wi, shading) * dot(wo, geometric)) / denominator : 0.;
}

/// 两个同量度的非负 PDF 各采一次时的平方幂权重。先取比值，避免平方溢出。
public func power_heuristic(float sampled, float other) -> float {
    if (sampled <= 0)
        return 0;
    if (sampled >= other) {
        let ratio = other / sampled;
        return rcp(1 + ratio * ratio);
    }
    let ratio = sampled / other;
    let squared = ratio * ratio;
    return squared / (1 + squared);
}
} // namespace pt
