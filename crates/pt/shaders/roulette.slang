implementing pt;

namespace pt {
// 非负吞吐量下对应 Cycles path_state_continuation_probability 的 sqrt(max) 规则。
// etaScale 沿用 PBRT-v4 PathIntegrator 的折射补偿，PBRT 使用另一条存活曲线。
// p > 0 时存活分支除以 p，条件期望为 p × (β/p) = β。只有剩余贡献为零时才可取 p = 0。
// https://github.com/blender/blender/blob/0dc747e6a92/intern/cycles/kernel/integrator/path_state.h
/// 根据路径吞吐量和折射缩放计算俄罗斯轮盘赌的存活概率。
/// 透射路径可通过 etaScale 补偿折射缩放。
public func rouletteProbability(throughput : float3, etaScale : float) -> float {
    let peak = max(max(throughput.x, throughput.y), throughput.z);
    return sqrt(saturate(peak * etaScale));
}

/// 计算纯反射 RGB 路径的存活概率。
public func rouletteProbability(throughput : float3) -> float {
    return rouletteProbability(throughput, 1.0);
}

/// 计算四个光谱通道共享的纯反射路径存活概率。
public func rouletteProbability(throughput : float4) -> float {
    let peak = max(max(throughput.x, throughput.y), max(throughput.z, throughput.w));
    return sqrt(saturate(peak));
}
} // namespace pt
