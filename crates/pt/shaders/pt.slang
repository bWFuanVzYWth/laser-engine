module pt;

__include roulette;
__include specular_chain;
__exported import ray_geometry;

namespace pt {
/// 散射点所在介质中的单位入射光方向和立体角密度。pdf 为零表示没有有效提案。
public struct LightDirection {
    public float3 direction;
    public float pdf;
};

/// 两个同量度的非负 PDF 各采一次时的平方幂权重。先取比值，避免平方溢出。
public func power_heuristic(float sampled, float other) -> float {
    if (sampled <= 0)
        return 0;
    let ratio = min(sampled, other) / max(sampled, other);
    let squared = ratio * ratio;
    return select(sampled >= other, 1., squared) / (1. + squared);
}
} // namespace pt
