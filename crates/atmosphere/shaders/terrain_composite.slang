// 极线深度重建参考 Intel Outdoor Light Scattering (Copyright 2017 Intel Corporation, Apache-2.0)。
// 使用相机到首命中的射线距离，为相邻极线上的可见空气段分配双边权重。
module atmosphere_terrain_composite;
import atmosphere_sampling;
import atmosphere_terrain_frame;
import atmosphere_epipolar;
import color;
namespace atmosphere {
struct TerrainFilter {
    var radial : float2;
    var slices : int2;
    var weights : float2;
};
func terrain_filter(f : TerrainFrame, first_hits : StructuredBuffer<uint>, uv : float2,
                    metres : float, sky : bool) -> TerrainFilter {
    var filter : TerrainFilter;
    let ndc = float2(2 * uv.x - 1, 1 - 2 * uv.y);
    let range = terrain_range(f);
    var fraction : float;
    filter.slices =
        terrain_slices(ndc, f.projection.xy, range, TERRAIN_SLICES, int(f.source.sample_stride),
                       int(f.source.sample_offset), fraction);
    filter.weights = float2(1. - fraction, fraction);
    for (var k = 0; k < 2; ++k) {
        let slice : int = filter.slices[k];
        let segment = epipolar_slice_segment(f.projection.xy, range, slice, TERRAIN_SLICES);
        let x = epipolar_radial_coordinate(ndc, segment) * float(TERRAIN_RADIAL) - 0.5;
        let left = int(floor(x));
        let lanes = clamp(int2(left, left + 1), 0, int(TERRAIN_RADIAL) - 1);
        let base = uint(slice) * TERRAIN_RADIAL;
        let depth : float2 = asfloat(uint2(first_hits[base + lanes.x], first_hits[base + lanes.y]) &
                                     0x7fffffffu);
        // 近似同深度的射线优先。即使窄表面落在四条极线之间，邻线到目标距离的空气仍有贡献。
        // 较短的邻线在自身首命中处已停止积分。天空的遮挡量须来自能达到近场边界的射线。
        let difference = (depth - metres) / (0.03 * max(min(depth, metres), 1.0));
        let support = sky ? float2(depth >= TERRAIN_RANGE_M) : 1. / (1. + difference * difference);
        let weights = float2(1. - frac(x), frac(x)) * support;
        let sum = weights.x + weights.y;
        filter.radial[k] =
            (lerp(float(lanes.x), float(lanes.y), weights.y / max(sum, 1e-10)) + 0.5) /
            float(TERRAIN_RADIAL);
        filter.weights[k] *= segment.valid ? sum : 0;
    }
    let total = filter.weights.x + filter.weights.y;
    filter.weights = total > 0. ? filter.weights / total : float2(0);
    return filter;
}
func terrain_sample(volume : Texture3D<float4>, sampler : SamplerState, filter : TerrainFilter,
                    z : float) -> float4 {
    var sum : float4 = 0;
    for (var k = 0; k < 2; ++k)
        sum +=
            filter.weights[k] *
            volume.SampleLevel(sampler,
                               float3(filter.radial[k],
                                      (float(filter.slices[k]) + 0.5) / float(TERRAIN_SLICES), z),
                               0);
    return sum;
}
/// 晴空Aerial合成；不接收地形资源，无表面命中时保留原天空背景。
public func composite_clear_aerial_bt709(clear_light : Texture3D<float4>,
                                         transmittance : Texture3D<float4>, sampler : SamplerState,
                                         uv : float2, metres : float, max_distance_km : float,
                                         surface : bool, background : color::LinearBt709)
    -> color::LinearBt709 {
    if (metres <= 0 || !surface)
        return background;
    let air =
        aerial_sample(clear_light, transmittance, sampler, uv, metres * 0.001, max_distance_km);
    return color::LinearBt2020(composite_aerial(air, background.to_linear_bt2020().value()))
        .to_linear_bt709();
}
/// 已启用地形遮挡的空气段合成；frame与volume须来自本次owner所选的同一已录制/提交状态。
/// 有限命中按实际像素深度取受光积分，天空使用达到近场边界的遮挡量。
public func composite_shadowed_terrain_bt709(
    clear_light : Texture3D<float4>, transmittance : Texture3D<float4>, volume : Texture3D<float4>,
    first_hits : StructuredBuffer<uint>, sampler : SamplerState, frame : TerrainFrame, uv : float2,
    metres : float, max_distance_km : float, surface : bool, background : color::LinearBt709)
    -> color::LinearBt709 {
    if (metres <= 0)
        return background;
    let beyond = !surface || metres > TERRAIN_RANGE_M;
    let filter = terrain_filter(frame, first_hits, uv, min(metres, TERRAIN_RANGE_M), !surface);
    let layer_count = float(TERRAIN_DEPTH + 1u);
    var boundary : float4 = 0;
    if (beyond)
        boundary =
            terrain_sample(volume, sampler, filter, (float(TERRAIN_DEPTH) + 0.5) / layer_count);
    if (!surface)
        return color::LinearBt709(background.value() -
                                  color::LinearBt2020(boundary.xyz).to_linear_bt709().value());
    let clear =
        aerial_sample(clear_light, transmittance, sampler, uv, metres * 0.001, max_distance_km);
    // 介质积分在实际距离上插值。零距离为解析的零，最后一个普通深度节点正好到覆盖边界。
    let squared = saturate(metres / TERRAIN_RANGE_M) * float(TERRAIN_DEPTH * TERRAIN_DEPTH);
    let lower = min(floor(sqrt(squared)), float(TERRAIN_DEPTH - 1u));
    let node = lower + (squared - lower * lower) / (2. * lower + 1.);
    let z = (max(node, 1.) - 0.5) / layer_count;
    var radiance : float3 = terrain_sample(volume, sampler, filter, z).xyz * saturate(node);
    if (beyond) {
        let near_clear = aerial_sample(clear_light, transmittance, sampler, uv,
                                       TERRAIN_RANGE_M * 0.001, max_distance_km);
        // 五级网格之外按最后有覆盖的区间延续可见度，封闭洞穴不会重新得到无条件的远场晴空散射。
        radiance += max(clear.radiance - near_clear.radiance, 0) * saturate(boundary.w);
    }
    return color::LinearBt2020(radiance +
                               clear.transmittance * background.to_linear_bt2020().value())
        .to_linear_bt709();
}
/// 兼容/参考入口；生产调用者按TerrainLight所选模式绑定对应固定叶子。
public func composite_terrain_bt709(clear_light : Texture3D<float4>,
                                    transmittance : Texture3D<float4>, volume : Texture3D<float4>,
                                    first_hits : StructuredBuffer<uint>, sampler : SamplerState,
                                    frame : TerrainFrame, uv : float2, metres : float,
                                    max_distance_km : float, surface : bool,
                                    background : color::LinearBt709) -> color::LinearBt709 {
    if (frame.source.active == 0)
        return composite_clear_aerial_bt709(clear_light, transmittance, sampler, uv, metres,
                                            max_distance_km, surface, background);
    return composite_shadowed_terrain_bt709(clear_light, transmittance, volume, first_hits, sampler,
                                            frame, uv, metres, max_distance_km, surface,
                                            background);
}
} // namespace atmosphere
