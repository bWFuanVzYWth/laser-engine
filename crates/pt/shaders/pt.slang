module pt;

__include roulette;
__include specular_chain;
__exported import ray_geometry;

namespace pt {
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
