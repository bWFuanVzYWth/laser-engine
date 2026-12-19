module lighting;

import emitter;
import emitter_alias;
import light_tree;
import math;
import materials;
import pt;
import sampling;
import surface;

namespace lighting {
public static const float FAR_DISTANCE = 1e6;
static const uint LIGHT_SELECT = 1, LIGHT_AREA = 4, SUN_AREA = 6;

/// 光树选中实例中的全局三角形编号与重心坐标。跨阴影查询不保存几何地址或纹理引用。
public struct EmitterPoint {
    public uint instance, primitive;
    public float2 bary;
    /// 仅可见样本需要加载该帧的 UV、纹理和材质。与提案共享同一确定性的 UV 选择规则。
    public func radiance() -> float3 {
        return emitter::radiance(load_face(instance, primitive), instance, primitive, bary);
    }
};
public struct ShadowSample {
    public float3 origin, direction;
    public EmitterPoint emitter;
    public float limit;
};

public func sun_pdf() -> float {
    return rcp(2. * math::PI * params.air.disk);
}

/// 按命中处的发光面积密度和上一跳的 BSDF 密度计算 MIS。
public func emission_weight(pt::SurfacePoint hit, float area, uint quad, uint instance,
                            float3 previous, float bsdf_pdf) -> float {
    if (bsdf_pdf <= 0.)
        return 1.;
    let choice = light_tree::light_pmf(previous, instance, quad);
    if (choice <= 0.)
        return 1.;
    let delta = previous - hit.position;
    let r2 = dot(delta, delta);
    if (r2 <= 0.)
        return 1.;
    let cosine = abs(dot(hit.normal, delta * rsqrt(r2)));
    return pt::power_heuristic(bsdf_pdf * cosine * area, choice * r2);
}

/// 在指定单位方向的圆盘内均匀采样。直接列出两个候选坐标轴与 sun 的叉积。
public func sun_direction(float3 sun, sampling::CyclesPure rng, uint domain) -> float3 {
    let uv = rng.sample_2d(domain | SUN_AREA);
    let height = uv.x * params.air.disk;
    let radius = sqrt(height * (2. - height));
    let tangent = normalize(
        select(bool3(abs(sun.y) < 0.9), float3(sun.z, 0., -sun.x), float3(0., -sun.z, sun.y)));
    let phi = 2. * math::PI * uv.y;
    let radial = fma(cos(phi), tangent, sin(phi) * cross(sun, tangent));
    return fma(radius, radial, sun * (1. - height));
}

/// 返回 BSDF 所见的未偏移方向。只有 pdf 为正时 shadow 才是可追踪的可见性射线。
public func sample_local(pt::SurfacePoint from, sampling::CyclesPure rng, uint domain,
                         out ShadowSample light) -> pt::LightDirection {
    light = {};
    if (!light_tree::has_lights())
        return {};
    let selected =
        light_tree::select_light_bits(from.position, rng.sample_bits(domain | LIGHT_SELECT));
    if (selected.pmf <= 0.)
        return {};
    // 单位方形的两个半区各映射到一个真实三角形。用该三角形的雅可比换算面积密度。
    var q = rng.sample_2d(domain | LIGHT_AREA);
    let face = load_face(selected.instance, 2 * selected.quad);
    let density =
        emitter_alias::proposal<true>(face, selected.instance, q, rng.sample_2d(domain | 7),
                                      rng.sample_2d(0x80000000u | domain | LIGHT_AREA));
    if (density <= 0.)
        return {};
    let first = q.x >= q.y;
    let bary = first ? float2(q.x - q.y, q.y) : float2(q.x, q.y - q.x);
    let b = first ? selected.b : selected.c;
    let c = first ? selected.c : selected.d;
    let twice_area = length(cross(b - selected.a, c - selected.a));
    let target = pt::triangle_endpoint(selected.a, b, c, bary);
    let delta = target.position - from.position;
    let r2 = dot(delta, delta);
    if (r2 <= 0.)
        return {};
    let wi = delta * rsqrt(r2);
    let primitive = 2 * selected.quad + uint(!first);
    let facing = selected.winding * dot(target.normal, -wi);
    let projected = ((selected.userData & SINGLE_SIDED) != 0 ? facing : abs(facing)) * twice_area;
    if (projected <= 0.)
        return {};
    let shadow = pt::connection_ray(from, target);
    if (!shadow.hasValue)
        return {};
    let ray = shadow.value;
    light = {ray.origin, ray.direction, {selected.instance, primitive, bary}, ray.t_max};
    return {wi, selected.pmf * density * r2 / projected};
}
} // namespace lighting
