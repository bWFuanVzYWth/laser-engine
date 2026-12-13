module dielectric;
import color;
import materials;
import surface;
import math_fresnel;
import delta_policy;

namespace dielectric {
// w 为绝对折射率。仅玻璃用 xyz 传递 RGB 消光系数，水由固定 IOR 识别并查实测谱。
public static const float WATER_IOR = 1.333;
public static const float4 AIR = float4(0., 0., 0., 1.);
public func medium(float3 unit_transmission, float ior) -> float4 {
    let t = color::LinearBt709(unit_transmission).to_linear_bt2020().value();
    return float4(-log(clamp(t, 1e-6, 1.)), ior);
}
public func water() -> float4 {
    return float4(0., 0., 0., WATER_IOR);
}
public func entry_at(SurfaceSample hit) -> uint {
    if (hit.atlas == WATER_COLOR_SOURCE)
        return 1u << 31;
    uint entry = 0;
    if (params.has_materials != 0 && hit.atlas == 0) {
        let data = params.materials;
        let grid = data[7];
        if (grid != 0) {
            let cell = uint2(hit.pixel) >> data[3];
            entry = data[grid + cell.y * data[2] + cell.x];
        }
    }
    return entry;
}
public func interior(SurfaceSample hit, uint entry) -> float4 {
    if ((entry >> 31) != 0)
        return water();
    // 同一染色玻璃使用 sprite 中点定义一格的透过率。透明中点表示无色玻璃。
    let pixel = entry != 0 ? int2(entry & 0x3fff, (entry >> 16) & 0x3fff) : hit.pixel;
    let reference = hit.atlas == 0
                        ? blockAtlas.Load(int3(pixel, 0))
                        : float4(color::LinearBt709(hit.texel.rgb).to_bt709().value(), hit.texel.a);
    let t = reference.a == 0. ? float3(1.)
                              : color::Bt709(0.6 + 0.4 * reference.rgb).to_linear_bt709().value();
    return medium(t, 1.5);
}
// 只有建网显式配对的玻璃接缝才有空气夹层。零是只在界面采样时使用的
// 标记，路径始终携带真实 IOR。水、外壁和未配对的重复命中仍走普通折射。
public func ratio(float incident, float target, float contact) -> float {
    return contact != 0. && incident == 1.5 && target == 1.5 ? 0. : target / incident;
}
// 平行空气薄层忽略相位和横向位移。先对各偏振分别求和 2F/(1+F)，再平均。
float reflectance(float eta, float cosine, bool gap, out float transmitted) {
    let a = openpbr::kernel::dielectric_amplitudes(eta, cosine, transmitted);
    let f = a * a;
    return saturate(gap ? dot(f / (1. + f), float2(1.)) : 0.5 * (f.x + f.y));
}
/// 玻璃接缝达到临界角时严格全反射。RR 引导与实际路径共用判定。
public func gap_reflection(float cosine) -> float {
    float transmitted;
    return reflectance(1. / 1.5, abs(cosine), true, transmitted);
}
/// direction 为单位入射方向，normal 朝向入射侧。eta 为目标与当前 IOR 之比，0 标记平行夹层。
/// 返回是否透射。weight 已含辐亮度模式的折射修正，pdf 是所选离散事件的质量。
public func scatter(float3 direction, float3 normal, float eta, float u, bool equal_branch_mass,
                    bool sqrt_proposal, out float3 outgoing, out float weight, out float pdf)
    -> bool {
    let gap = eta == 0.;
    let n = gap ? 1. / 1.5 : eta;
    let c = abs(dot(direction, normal));
    float ct;
    let r = reflectance(n, c, gap, ct);
    let p = openpbr::sampling::lossless_probabilities(r, equal_branch_mass, sqrt_proposal);
    let transmit = u < p.y;
    pdf = transmit ? p.y : p.x;
    if (transmit) {
        // Snell 切向分量不变，法向增量 c-ct 有理化。平行夹层的出射方向和净 IOR 不变。
        if (gap || n == 1.)
            outgoing = direction;
        else
            outgoing = normalize(direction + normal * ((1. - n) * (1. + n) / (c + ct)));
        weight = (1. - r) / (pdf * (gap ? 1. : n * n));
    } else {
        outgoing = normalize(reflect(direction, normal));
        weight = r / pdf;
    }
    return transmit;
}
} // namespace dielectric
