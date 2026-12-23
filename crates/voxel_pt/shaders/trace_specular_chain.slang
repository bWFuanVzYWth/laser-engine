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
        trace_material(ray, hit, 0x7fu);
        if (hit.status != PathStatus.Overlay)
            break;
        ray.TMin = asfloat(asuint(hit.distance) + 1);
    }
    return hit;
}

// 离线镜面链在首个介质事件后只延续一个波长。避免让四份吞吐与消光跨越查询。
#if DISPERSION_PASS
typealias ChainValue = float;
float chain_value(SpectralPacket v) {
    return packet_lane(v, 0);
}
#else
typealias ChainValue = SpectralPacket;
SpectralPacket chain_value(SpectralPacket v) {
    return v;
}
#endif

// 逆推只提出起始方向。真实几何决定拓扑，包含水、全反射、裁切纹素与染色吸收。
// 只消费终点太阳盘，因此无需计算中间发光或沿途天空，也不需要保存顶点数组。
ChainValue follow_chain(pt::AxisSpecularChain light, pt::SurfacePoint point, float3 direction,
                        ChainValue beta, PathState path,
#if DISPERSION_PASS == 1
                        MaterialHit first,
#endif
                        sampling::Sobol rng, uint bounce) {
    var ray = RayDesc(pt::offset_origin(point, direction), 0., direction, lighting::FAR_DISTANCE);
    var ior = path.medium_ior;
#if DISPERSION_PASS == 2
    var in_glass = path.in_glass;
    var extinction = path.extinction;
#elif DISPERSION_PASS
    bool in_glass = false;
    float extinction = 0.;
#else
    var extinction = path.extinction;
#endif
    [loop] for (uint d = bounce + 1; d < path_ray_limit(); ++d) {
#if DISPERSION_PASS == 1
        MaterialHit hit;
        if (d == bounce + 1)
            hit = first;
        else
            hit = chain_intersection(ray);
#else
        let hit = chain_intersection(ray);
#endif
        let escaped = hit.status == PathStatus.Miss && d > bounce + 1 &&
                      ray.Direction.y > params.air.horizon && light.hits_light(ray.Direction);
        if (hit.status != PathStatus.Dielectric && !escaped)
            break;
#if DISPERSION_PASS
        beta *= exp(-extinction * hit.distance);
#else
        beta = beta * spectral::transmittance(extinction, path.wavelengths, hit.distance);
#endif
        if (escaped)
            return beta * chain_value(params.air.sun_spectrum(path.wavelengths));
        let n = dot(ray.Direction, hit.endpoint.normal) < 0. ? hit.endpoint.normal
                                                             : -hit.endpoint.normal;
        // n 朝向入射侧。若太阳也在这侧，折射将保留错误的法向符号，轴对齐
        // 链迟早需要在同轴反射。此时用 sqrt(F) 多抽反射，另一侧仍用 F，
        // 避免长直穿链连乘透射补偿。只改变提案，两个分支都按实际概率加权。
        let favor_reflection = dot(n, light.center) > 0.;
        let u = rng.sample_1d(chain_domain(bounce) | (d << 3) | BSDF_COMPONENT);
        float3 next;
        float weight, pdf;
#if DISPERSION_PASS
        let target = index_at_wave(hit.ior, packet_lane(path.wavelengths, 0));
        let ratio = dispersed_ratio(hit, in_glass, ior, target);
#else
        let target = hit.ior;
        let ratio = dielectric::ratio(ior, target, hit.thin);
#endif
        if (dielectric::scatter(ray.Direction, n, ratio, u, false, favor_reflection, next, weight,
                                pdf, target)) {
            beta = beta * chain_value(pigment_filter(hit, path.wavelengths));
            ior = target;
#if DISPERSION_PASS
            in_glass = hit.ior == 1.5;
#endif
            let medium = medium_extinction(hit.normal_or_extinction, hit.ior);
#if DISPERSION_PASS
            extinction = chain_value(spectral::evaluate_coefficient(medium, path.wavelengths));
#else
            extinction = medium;
#endif
        }
        // 辅助链只估计镜面事件，直接乘玻璃份额，不采样漫反射分支。
        let a = hit.pigment_alpha();
        beta = beta * (weight * (1. - a * a));
        if (!any(beta > 0.))
            break;
        ray = RayDesc(pt::offset_origin(hit.endpoint, next), 0., next, lighting::FAR_DISTANCE);
    }
    return ChainValue(0.);
}

SpectralPacket trace_specular_chain(pt::AxisSpecularChain light, pt::SurfacePoint point,
                                    float3 direction, SpectralPacket beta, PathState path,
                                    sampling::Sobol rng, uint bounce) {
#if DISPERSION_PASS == 1
    // 共享首次可见性，只有命中真实界面时才逐波长追踪辅助链。
    let ray = RayDesc(pt::offset_origin(point, direction), 0., direction, lighting::FAR_DISTANCE);
    let first = chain_intersection(ray);
    if (first.status != PathStatus.Dielectric)
        return 0.;
    float4 result;
    [loop] for (uint i = 0; i < 4; ++i) {
        PathState lane = {};
        lane.medium_ior = 1.;
        lane.wavelengths = float4(path.wavelengths[i]);
        result[i] = follow_chain(light, point, direction, beta[i], lane, first, rng, bounce);
    }
    return result;
#else
    return follow_chain(light, point, direction, beta, path, rng, bounce);
#endif
}
