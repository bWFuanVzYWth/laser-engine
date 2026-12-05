module atmosphere_spectrum;

namespace atmosphere {
/// 将四节点辐亮度除以同一求解使用的太空太阳谱，重建传输系数；source必须为有限正数。
/// 辐亮度包含所有已求解的散射阶数，调用方再乘完整D65源谱；不能先转RGB或直接插值D65节点。
/// 各波长输运线性，保留节点响应；log-log插值/外推适用于当前450/510/580/650 nm模型。
public func solar_transfer(float4 radiance, float4 source, float nm) -> float {
    if (!any(radiance > 0.))
        return 0.;
    let transfer = radiance / source;
    let nodes = float4(450., 510., 580., 650.);
    let k = nm < 510. ? 0u : nm < 580. ? 1u : 2u;
    let t = log(nm / nodes[k]) / log(nodes[k + 1u] / nodes[k]);
    return max(
        exp(lerp(log(max(transfer[k], 1e-30)), log(max(transfer[k + 1u], 1e-30)), t)) - 1e-30, 0.);
}
} // namespace atmosphere
