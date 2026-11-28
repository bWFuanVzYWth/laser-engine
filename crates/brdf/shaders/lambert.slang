implementing brdf;

import math;

namespace brdf {
// Lambert f = ρ/π；Malley 投影给出 pω = cosθ/π，因此一次散射的 f·cosθ/pω = ρ。
// 此处用极坐标均匀采圆盘，PBRT 的对应实现用同心圆盘映射。
// https://pbr-book.org/4ed/Sampling_Algorithms/Sampling_Multidimensional_Functions
/// 返回给定反射率的 Lambert BRDF 值。
public func lambertian_eval(albedo : float3) -> float3 {
    return albedo * math::FRAC_1_PI;
}

/// 根据法线与入射方向的点积计算余弦加权半球的立体角概率密度。
public func lambertian_pdf(cosine : float) -> float {
    return saturate(cosine) * math::FRAC_1_PI;
}

/// 返回余弦加权半球采样的立体角概率密度。
public func lambertian_pdf(normal : float3, wi : float3) -> float {
    return lambertian_pdf(dot(normal, wi));
}

func hemisphere_direction(normal : float3, radius : float, height : float, phi : float) -> float3 {
    let helper = abs(normal.z) < 0.999 ? float3(0, 0, 1) : float3(1, 0, 0);
    let tangent = normalize(cross(helper, normal));
    let bitangent = cross(normal, tangent);
    float sine, cosine;
    sincos(phi, sine, cosine);
    let disk = radius * float2(cosine, sine);
    return normalize(tangent * disk.x + bitangent * disk.y + normal * height);
}
/// 将二维均匀样本映射到法线一侧的余弦加权方向。
public func lambertian_sample(normal : float3, u2 : float2) -> float3 {
    return hemisphere_direction(normal, sqrt(u2.x), sqrt(1.0 - u2.x), 2.0 * math::PI * u2.y);
}

/// 将二维均匀样本映射到法线一侧的均匀半球方向。
public func uniform_hemisphere_sample(normal : float3, u2 : float2) -> float3 {
    let height = 1.0 - u2.x;
    return hemisphere_direction(normal, sqrt(u2.x * (1.0 + height)), height, 2.0 * math::PI * u2.y);
}
} // namespace brdf
