implementing pt;

namespace pt {
// 透射路径可通过 etaScale 补偿折射缩放，纯反射路径取 1。

public func rouletteProbability(throughput : float3, etaScale : float) -> float {
    let peak = max(max(throughput.x, throughput.y), throughput.z);
    return sqrt(saturate(peak * etaScale));
}
} // namespace pt
