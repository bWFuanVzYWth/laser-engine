implementing pt;

namespace pt {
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
