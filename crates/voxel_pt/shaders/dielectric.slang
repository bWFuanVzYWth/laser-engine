module dielectric;
import color;
import materials;
import surface;
import math_frame;
import math_delta;
import math_fresnel;
import delta_policy;
import closure_reflection;
import contract_flags;

namespace dielectric {
[[vk::constant_id(2)]] const uint FRESNEL_LINEAR = 0;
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
// 只有建网显式配对的玻璃接缝才有空气夹层。零是只在 callable 参数中使用的
// 标记，路径始终携带真实 IOR。水、外壁和未配对的重复命中仍走普通折射。
public func ratio(float incident, float target, float contact) -> float {
    return contact != 0. && incident == 1.5 && target == 1.5 ? 0. : target / incident;
}
// 平行空气薄层，不计相位和横向位移。对每个偏振分量求和
// F + (1-F)^2 F / (1-F^2) = 2F/(1+F)，最后再取非偏振平均。
// 玻璃到空气达到临界角时 F=1，透射严格为零。
public func gap_reflection(float cosine) -> float {
    let f = openpbr::kernel::dielectric_polarized_reflectance(1. / 1.5, saturate(abs(cosine)));
    return saturate(f.s / (1. + f.s) + f.p / (1. + f.p));
}
public func sample_gap<let equal_branch_mass : bool = false>(float3 direction, float3 normal,
                                                             float u, bool sqrt_proposal,
                                                             out float3 outgoing, out float weight,
                                                             out float pdf) -> bool {
    let r = gap_reflection(dot(direction, normal));
    let p = equal_branch_mass || sqrt_proposal
                ? openpbr::sampling::delta_probabilities(r, 1. - r, equal_branch_mass)
                : float2(r, 1. - r);
    let transmit = u < p.y;
    outgoing = transmit ? direction : reflect(direction, normal);
    pdf = transmit ? p.y : p.x;
    weight = (transmit ? 1. - r : r) / pdf;
    return transmit;
}
public func scatter<let equal_branch_mass : bool = false>(float3 direction, float3 normal,
                                                          float eta, float u, out float3 outgoing,
                                                          out float3 weight,
                                                          bool sqrt_proposal = FRESNEL_LINEAR == 0)
    -> bool {
    if (eta == 0.) {
        float w, pdf;
        let transmit =
            sample_gap<equal_branch_mass>(direction, normal, u, sqrt_proposal, outgoing, w, pdf);
        weight = w;
        return transmit;
    }
    let basis = openpbr::kernel::frame_from_normal(normal);
    let wi = openpbr::kernel::to_local(basis, -direction);
    let sample = openpbr::kernel::refractive_delta_sample<equal_branch_mass>(
        wi, u, openpbr::closure::dielectric_fresnel(eta), openpbr::kernel::LOBE_ALL, sqrt_proposal);
    weight = sample.pdf > 0. ? sample.response.value / sample.pdf : float3(0.);
    outgoing = normalize(openpbr::kernel::to_world(basis, sample.wo));
    return sample.wo.z < 0.;
}
} // namespace dielectric
