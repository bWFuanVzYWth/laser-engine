implementing brdf;

import math;

namespace brdf {
public func lambertian_eval(albedo : float3) -> float3 {
    return albedo * math::FRAC_1_PI;
}

public func lambertian_pdf(normal : float3, wi : float3) -> float {
    return saturate(dot(normal, wi)) * math::FRAC_1_PI;
}

func hemisphere_direction(normal : float3, radius : float, height : float, phi : float) -> float3 {
    let helper = abs(normal.z) < 0.999 ? float3(0, 0, 1) : float3(1, 0, 0);
    let tangent = normalize(cross(helper, normal));
    let bitangent = cross(normal, tangent);
    let disk = radius * float2(cos(phi), sin(phi));
    return normalize(tangent * disk.x + bitangent * disk.y + normal * height);
}
public func lambertian_sample(normal : float3, u2 : float2) -> float3 {
    return hemisphere_direction(normal, sqrt(u2.x), sqrt(1.0 - u2.x), 2.0 * math::PI * u2.y);
}

public func uniform_hemisphere_sample(normal : float3, u2 : float2) -> float3 {
    let height = 1.0 - u2.x;
    return hemisphere_direction(normal, sqrt(u2.x * (1.0 + height)), height, 2.0 * math::PI * u2.y);
}
} // namespace brdf
