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
/// 八节点非负物理系数的 log-log 插值，零谱返回零；可用于消光光学深度。
/// 辐亮度须先转为太阳传输系数，不能直接插值 D65 辐亮度节点。
/// 各波长输运线性，保留全部八节点响应；360..830 nm仍以端点区间log-log外推覆盖。
public func interpolate_spectrum(Spectrum radiance, float nm) -> float {
    if (!any(radiance.low > 0.) && !any(radiance.high > 0.))
        return 0.;
    // Rust、D65源谱与此数组均从同一物理表provenance生成；不使用RGB求积权重。
    uint k = 0;
    [unroll] for (uint i = 1; i < 7; ++i) k += uint(nm >= SPECTRAL_NODES_NM[i]);
    let a = SPECTRAL_NODES_NM[k];
    let t = log(nm / a) / log(SPECTRAL_NODES_NM[k + 1u] / a);
    let left = spectrum_lane(radiance, k);
    let right = spectrum_lane(radiance, k + 1u);
    // 零节点没有对数斜率。用系数的线性延续，不能把任意 epsilon 当作物理节点来外推。
    if (left <= 0. || right <= 0.)
        return max(lerp(left, right, t), 0.);
    return exp(lerp(log(max(left, 1.17549435e-38)), log(max(right, 1.17549435e-38)), t));
}
/// 辐亮度先除求解时的光源谱，再重建连续传输系数；调用方乘完整 D65。
public func solar_transfer(Spectrum radiance, Spectrum source, float nm) -> float {
    Spectrum transfer = {radiance.low / source.low, radiance.high / source.high};
    return interpolate_spectrum(transfer, nm);
}
} // namespace atmosphere
