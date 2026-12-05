module atmosphere_spectrum;
import atmosphere_spectrum_nodes;

namespace atmosphere {
/// 连续两组原生四通道，按SPECTRAL_NODES_NM排列；普通值类型，不持有资源。
public struct Spectrum {
    public float4 low, high;
};
/// 获取八波段中的一个分量；调用方保证lane<8。
public func spectrum_lane(Spectrum value, uint lane) -> float {
    return lane < 4u ? value.low[lane & 3u] : value.high[lane & 3u];
}
/// 将八节点辐亮度除以同一求解使用的太空太阳谱，重建传输系数；source必须为有限正数。
/// 辐亮度包含所有已求解的散射阶数，调用方再乘完整D65源谱；不能先转RGB或直接插值D65节点。
/// 各波长输运线性，保留全部八节点响应；360..830 nm仍以端点区间log-log外推覆盖。
public func solar_transfer(Spectrum radiance, Spectrum source, float nm) -> float {
    if (!any(radiance.low > 0.) && !any(radiance.high > 0.))
        return 0.;
    // Rust、D65源谱与此数组均从同一物理表provenance生成；不使用RGB求积权重。
    uint k = 0;
    [unroll] for (uint i = 1; i < 7; ++i) k += uint(nm >= SPECTRAL_NODES_NM[i]);
    let a = SPECTRAL_NODES_NM[k];
    let t = log(nm / a) / log(SPECTRAL_NODES_NM[k + 1u] / a);
    let left = spectrum_lane(radiance, k) / spectrum_lane(source, k);
    let right = spectrum_lane(radiance, k + 1u) / spectrum_lane(source, k + 1u);
    return max(exp(lerp(log(max(left, 1e-30)), log(max(right, 1e-30)), t)) - 1e-30, 0.);
}
} // namespace atmosphere
