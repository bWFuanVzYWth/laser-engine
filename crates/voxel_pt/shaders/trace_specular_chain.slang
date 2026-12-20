// 只在连续散射点另外估计「至少一个光滑介质事件后命中太阳盘」。
// 方向提案、雅可比及互斥分工见引擎 pt::AxisSpecularChain / ChainCoverage。
// 为每个起点预留独立的绝对反弹维度，辅助路径长短不扰动主路径和首表面路径分裂。
uint chain_domain(uint bounce) {
    // 低 3 位是采样用途，接着 8 位是链上绝对深度 d，再往上才是起点。
    return 0x80000000u | (bounce << 11);
}

pt::LightDirection sample_chain(pt::AxisSpecularChain light, pt::SurfacePoint point, float3 view,
                                float ior, bool fold, sampling::Sobol rng, uint bounce) {
    let domain = chain_domain(bounce);
    let disk = lighting::sun_direction(params.sun, rng, domain);
    let normal = dot(point.normal, view) < 0. ? -point.normal : point.normal;
    return light.sample(disk, rng.sample_2d(domain | 1u), ior, normal, fold);
}

MaterialHit chain_intersection(RayDesc ray) {
    MaterialHit hit = {};
    for (uint overlay = 0; overlay < 32; ++overlay) {
        hit.status = PathStatus.SpecularChain;
        hit.emission_mis = 0;
        // 链也会命中不同的材质特化。和主路径一样按命中对象重排后再解码。
        trace_material(ray, hit);
        if (hit.status != PathStatus.Overlay)
            break;
        ray.TMin = asfloat(asuint(hit.distance) + 1);
    }
    return hit;
}

// 逆推只提出起始方向。真实几何决定拓扑，包含水、全反射、裁切纹素与染色吸收。
// 只消费终点太阳盘，因此无需计算中间发光或沿途天空，也不需要保存顶点数组。
SpectralPacket trace_specular_chain(pt::AxisSpecularChain light, pt::SurfacePoint point,
                                    float3 direction, SpectralPacket beta, PathState path,
                                    sampling::Sobol rng, uint bounce) {
    var ray = RayDesc(pt::offset_origin(point, direction), 0., direction, lighting::FAR_DISTANCE);
    var ior = path.medium_ior;
    var extinction = path.extinction;
    [loop] for (uint d = bounce + 1; d < path_ray_limit(); ++d) {
        let hit = chain_intersection(ray);
        let escaped = hit.status == PathStatus.Miss && d > bounce + 1 &&
                      ray.Direction.y > params.air.horizon && light.hits_light(ray.Direction);
        if (hit.status != PathStatus.Dielectric && !escaped)
            break;
        beta = beta * spectral::transmittance(extinction, path.wavelengths, hit.distance);
        if (escaped)
            return beta * params.air.sun_spectrum(path.wavelengths);
        let n = dot(ray.Direction, hit.endpoint.normal) < 0. ? hit.endpoint.normal
                                                             : -hit.endpoint.normal;
        // n 朝向入射侧。若太阳也在这侧，折射将保留错误的法向符号，轴对齐
        // 链迟早需要在同轴反射。此时用 sqrt(F) 多抽反射，另一侧仍用 F，
        // 避免长直穿链连乘透射补偿。只改变提案，两个分支都按实际概率加权。
        let favor_reflection = dot(n, light.center) > 0.;
        let u = rng.sample_1d(chain_domain(bounce) | (d << 3) | BSDF_COMPONENT);
        float3 next;
        float weight, pdf;
        if (dielectric::scatter(ray.Direction, n, dielectric::ratio(ior, hit.ior, hit.thin), u,
                                false, favor_reflection, next, weight, pdf)) {
            beta = beta * pigment_filter(hit, path.wavelengths);
            ior = hit.ior;
            extinction = medium_extinction(hit.normal_or_extinction, hit.ior);
        }
        // 辅助链只估计镜面事件，直接乘玻璃份额，不采样漫反射分支。
        let a = hit.pigment_alpha();
        beta = beta * (weight * (1. - a * a));
        if (!any(beta > 0.))
            break;
        ray = RayDesc(pt::offset_origin(hit.endpoint, next), 0., next, lighting::FAR_DISTANCE);
    }
    return SpectralPacket(0.);
}
