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
            // 独立的边缘贴图可引用同一块玻璃的正面中心。
            if (entry != 0 && (entry >> 30) == 0)
                entry = data[entry + uint(params.seamless_glass != 0)];
        }
    }
    return entry;
}
/// 光学目录的 x 坐标占低 14 位，其上一位标记带表面颜料的玻璃。
public func stained(uint entry) -> bool {
    return (entry & (1u << 14)) != 0;
}
// 以黑色颜料的白底合成为基准，把光学厚度按 1:3 分给一格体吸收和表面染色。
// 这是美术标定，非实测吸收率。
static const float BULK_SHARE = 0.25;
/// 从当前纹素的 alpha 求表面份额。透明和不透明端点分别保持 0 和 1。
public func surface_coverage(float alpha) -> float {
    return 1. - pow(1. - alpha, 1. - BULK_SHARE);
}
/// 返回透射目标介质和当前界面的线性颜料。出射也要计算色层，两面使用同一取色规则。
public func boundary(SurfaceSample hit, uint entry, bool entering, out float4 pigment) -> float4 {
    pigment = hit.texel;
    if ((entry >> 31) != 0)
        return entering ? water() : AIR;
    let uniform_color = stained(entry) && params.seamless_glass != 0;
    if (!entering && !uniform_color)
        return AIR;
    // 体吸收只用精灵中点，避免边框改变整条介质段的密度。
    let pixel = entry != 0 ? int2(entry & 0x3fff, (entry >> 16) & 0x3fff) : hit.pixel;
    let reference = hit.atlas == 0
                        ? blockAtlas.Load(int3(pixel, 0))
                        : float4(color::LinearBt709(hit.texel.rgb).to_bt709().value(), hit.texel.a);
    if (uniform_color)
        pigment = float4(color::Bt709(reference.rgb).to_linear_bt709().value(), reference.a);
    if (!entering)
        return AIR;
    let a = stained(entry) ? reference.a : 0.4;
    let t = reference.a == 0.
                ? float3(1.)
                : color::Bt709((1. - a) + a * reference.rgb).to_linear_bt709().value();
    var glass = medium(t, 1.5);
    if (stained(entry))
        glass.xyz *= BULK_SHARE;
    return glass;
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
// Snell 切向分量不变，法向增量 c-ct 有理化。ct 是 eta*cos(theta_t)。
float3 refracted(float3 direction, float3 normal, float eta, float c, float ct) {
    return normalize(direction + normal * ((1. - eta) * (1. + eta) / (c + ct)));
}

/// 从空气进入水或玻璃时按已选事件恢复方向。eta > 1，无全反射。
public float3 entry_direction(float3 direction, float3 normal, float eta, bool transmit) {
    if (!transmit)
        return normalize(reflect(direction, normal));
    let c = abs(dot(direction, normal));
    let ct = sqrt(fma(c, c, (eta - 1.) * (eta + 1.)));
    return refracted(direction, normal, eta, c, ct);
}

/// direction 为单位入射方向，normal 朝向入射侧。eta 为目标与当前 IOR 之比，0 标记平行夹层。
/// 返回是否透射。weight 已含辐亮度模式的折射修正，pdf 是所选离散事件的质量。
public func scatter(float3 direction, float3 normal, float eta, float u, bool equal_branch_mass,
                    bool sqrt_proposal, out float3 outgoing, out float weight, out float pdf,
                    float gap_ior = 1.5) -> bool {
    let gap = eta == 0.;
    let n = gap ? 1. / gap_ior : eta;
    let c = abs(dot(direction, normal));
    float ct;
    let r = reflectance(n, c, gap, ct);
    let p = openpbr::sampling::lossless_probabilities(r, equal_branch_mass, sqrt_proposal);
    let transmit = u < p.y;
    pdf = transmit ? p.y : p.x;
    if (transmit) {
        // 平行夹层的出射方向和净 IOR 不变。
        if (gap || n == 1.)
            outgoing = direction;
        else
            outgoing = refracted(direction, normal, n, c, ct);
        weight = (1. - r) / (pdf * (gap ? 1. : n * n));
    } else {
        outgoing = normalize(reflect(direction, normal));
        weight = r / pdf;
    }
    return transmit;
}
} // namespace dielectric
