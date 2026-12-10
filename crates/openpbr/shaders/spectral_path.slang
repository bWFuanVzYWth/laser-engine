module spectral_path;
import spectrum_packet;
#include "spectrum_config.slangh"

namespace spectral_path {
func log_pdf(float density) -> float {
    return density > 0. ? log2(density) : asfloat(0xff800000u);
}

/// 按 HWSS 2014 §3.2 的逐波长条件密度更新当前生成前缀。零密度时保留原后验。
/// 波长采样 PDF 留给光谱重建，此处只处理已知波长包的路径采样。
public func advance_density(inout SpectralPacket posterior, SpectralPacket pdf) -> float {
    let density = dot(posterior, pdf);
    if (density > 0.)
        posterior = posterior * pdf / density;
    return density;
}

/// lane 0 是实际用于生成路径的 hero。其余 lane 保留波长索引，但取零权重。
/// 在色散方向分离处调用，先纳入此前所有会影响该选择的采样概率。
/// 非零时返回条件概率并按其倒数补偿吞吐。均匀后验时等效于 PBRT 的 PDF[0] /= N。
/// 重复收缩的概率是 1。零概率时不改状态，由调用方舍弃该路径。
public func collapse_to_hero(inout SpectralPacket throughput, inout SpectralPacket posterior)
    -> float {
    let probability = packet_lane(posterior, 0);
    if (probability > 0.) {
        let hero = packet_lane(throughput, 0);
        throughput = SpectralPacket(0.);
        posterior = SpectralPacket(0.);
        packet_set(throughput, 0, hero / probability);
        packet_set(posterior, 0, 1.);
    }
    return probability;
}

/// 一种生成策略的子路径密度。独立保存各方向的前缀，按各自的生成顺序推进。
/// log_density 是 log2 的标量混合密度，零概率记为负无穷。
public struct PrefixDensity {
    public SpectralPacket posterior;
    public float log_density;

    /// 开始一条子路径，共享的 hero 在 N 个 lane 上均匀选取。
    public __init() {
        posterior = SpectralPacket(1. / float(SPECTRAL_CHANNELS));
        log_density = 0.;
    }
};

/// 乘入该方向下的逐波长条件概率。每步由调用方选择正确的测度，
/// 可在这里计入位置/方向采样、存活概率或已知 delta 事件的概率质量。
public func advance_prefix(inout PrefixDensity prefix, SpectralPacket pdf) -> float {
    let density = advance_density(prefix.posterior, pdf);
    prefix.log_density += log_pdf(density);
    return density;
}

/// 在发生色散的路径前缀中同时记入 hero 选择概率，并补偿贡献权重。
public func collapse_prefix(inout PrefixDensity prefix, inout SpectralPacket throughput) -> float {
    let probability = collapse_to_hero(throughput, prefix.posterior);
    prefix.log_density += log_pdf(probability);
    return probability;
}

/// 在同一个均匀 hero 下独立生成的两个前缀的联合 log2 密度。
/// 两个前缀必须使用同一波长包与 lane 排列。只在相同路径测度下比较返回值。
public func shared_hero_log_density(PrefixDensity camera, PrefixDensity light) -> float {
    let overlap = dot(camera.posterior, light.posterior);
    return camera.log_density + light.log_density + log_pdf(float(SPECTRAL_CHANNELS) * overlap);
}
} // namespace spectral_path
