module atmosphere_spectrum;
import atmosphere_spectrum_nodes;

namespace atmosphere {
/// 连续两组原生四通道，按SPECTRAL_NODES_NM排列；普通值类型，不持有资源。
public struct Spectrum {
    public float4 low, high;
};
/// 获取八波段中的一个分量；调用方保证lane<8。
public func spectrum_lane(Spectrum value, uint lane) -> float {
    let group = select(bool4(lane < 4u), value.low, value.high);
    let pair = select(bool2((lane & 2u) == 0u), group.xy, group.zw);
    return select((lane & 1u) == 0u, pair.x, pair.y);
}
/// 同一连续波长可供光学深度和入射光共享；不保存被插值的光谱。
public struct SpectrumInterval {
    public uint index;
    public float weight;
};
// 固定下标让节点比值的 log 在编译期求值，不在每个波长上构建/索引常量数组。
func interval_constants(uint index) -> float2 {
#define RANGE(i)                                                                                   \
    float2(SPECTRAL_NODES_NM[i], rcp(log(SPECTRAL_NODES_NM[i + 1] / SPECTRAL_NODES_NM[i])))
    let low = select(bool2(index < 2u), select(bool2(index == 0u), RANGE(0), RANGE(1)),
                     select(bool2(index == 2u), RANGE(2), RANGE(3)));
    let high = select(bool2(index < 6u), select(bool2(index == 4u), RANGE(4), RANGE(5)), RANGE(6));
    return select(bool2(index < 4u), low, high);
#undef RANGE
}
/// 保留原端点外推与稳定的 log(nm/a)，只预计算固定节点区间的倒数跨度。
public func spectrum_interval(float nm) -> SpectrumInterval {
    uint k = 0;
    [unroll] for (uint i = 1; i < 7; ++i) k += uint(nm >= SPECTRAL_NODES_NM[i]);
    let span = interval_constants(k);
    return {k, log(nm / span.x) * span.y};
}
// 相邻两个值一起选择；不把动态向量下标降成 local memory 的索引访问。
func adjacent_values(Spectrum value, uint index) -> float2 {
    let low = select(bool2(index < 2u), select(bool2(index == 0u), value.low.xy, value.low.yz),
                     select(bool2(index == 2u), value.low.zw, float2(value.low.w, value.high.x)));
    let high = select(bool2(index < 6u), select(bool2(index == 4u), value.high.xy, value.high.yz),
                      value.high.zw);
    return select(bool2(index < 4u), low, high);
}
/// 调用方已确认至少一个正节点；零端点仍沿用线性延续，不能以 epsilon 替代。
public func interpolate_nonzero_spectrum(Spectrum radiance, SpectrumInterval interval) -> float {
    let pair = adjacent_values(radiance, interval.index);
    if (pair.x <= 0. || pair.y <= 0.)
        return max(lerp(pair.x, pair.y, interval.weight), 0.);
    return exp(
        lerp(log(max(pair.x, 1.17549435e-38)), log(max(pair.y, 1.17549435e-38)), interval.weight));
}
/// 八节点非负物理系数的 log-log 插值，零谱返回零；可用于消光光学深度。
/// 辐亮度须先转为太阳传输系数，不能直接插值 D65 辐亮度节点。
/// 各波长输运线性，保留全部八节点响应；360..830 nm仍以端点区间log-log外推覆盖。
public func interpolate_spectrum(Spectrum radiance, float nm) -> float {
    if (!any(radiance.low > 0.) && !any(radiance.high > 0.))
        return 0.;
    return interpolate_nonzero_spectrum(radiance, spectrum_interval(nm));
}
/// 辐亮度先除求解时的光源谱，再重建连续传输系数；调用方乘完整 D65。
public func solar_transfer(Spectrum radiance, Spectrum source, float nm) -> float {
    Spectrum transfer = {radiance.low / source.low, radiance.high / source.high};
    return interpolate_spectrum(transfer, nm);
}
} // namespace atmosphere
