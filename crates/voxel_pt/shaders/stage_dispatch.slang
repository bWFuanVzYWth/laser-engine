func surface_emission(MaterialHit hit, PathState path) -> SpectralPacket {
    if (hit.intensity <= 0.)
        return SpectralPacket(0.);
    let weight = lighting::emission_weight(hit.endpoint, hit.area, hit.quad, hit.instance,
                                           path.previous_point, path.bsdf_pdf);
    return path.throughput * spectral::emission(hit.color * hit.intensity, path.wavelengths) *
           weight;
}
func stage_dielectric(bool primary_split, MaterialHit hit, sampling::Sobol rng, uint bounce,
                      inout PathState path, inout RayDesc ray) {
    let normal =
        dot(ray.Direction, hit.endpoint.normal) < 0. ? hit.endpoint.normal : -hit.endpoint.normal;
#if DISPERSION_PASS == 2
    let target = index_at_wave(hit.ior, path.wavelengths);
    let ratio = dispersed_ratio(hit, path.in_glass, path.medium_ior, target);
#else
    let target = hit.ior;
    let ratio = dielectric::ratio(path.medium_ior, hit.ior, hit.thin);
#endif
    // 与粗糙表面一致，第 0 路反射，第 1 路进入材质。离散事件只需选半区，不消耗随机维度。
    let u = primary_split ? (PRIMARY_SPLIT_LANE == 0 ? 0.75 : 0.25)
                          : rng.sample_1d((bounce << 3) | BSDF_COMPONENT);

    float3 outgoing;
    float weight, pdf;
    if (dielectric::scatter(ray.Direction, normal, ratio, u, primary_split, true, outgoing, weight,
                            pdf, target)) {
        path.throughput = path.throughput * pigment_filter(hit, path.wavelengths);
        let medium = medium_extinction(hit.normal_or_extinction, hit.ior);
#if DISPERSION_PASS == 2
        path.in_glass = hit.ior == 1.5;
        path.extinction = spectral::evaluate_coefficient(medium, path.wavelengths);
#else
        path.extinction = medium;
#endif
        path.medium_ior = target;
    }
    path.throughput = path.throughput * weight;
    path.bsdf_pdf = 0.;
    ray.Origin = pt::offset_origin(hit.endpoint, outgoing);
    ray.Direction = outgoing;
    ray.TMin = 0.;
}
func stage_surface(bool primary_split, MaterialHit hit, sampling::Sobol rng, uint bounce,
                   inout PathState path, inout RayDesc ray, inout SpectralPacket radiance) -> bool {
    let view = -ray.Direction;
    // 不透明 delta 导体无连续 NEE；在创建 BSDF 前即可作同一支持域判定。
    let delta_metal = hit.ior > 0. && hit.metalness == 1. && hit.roughness * hit.roughness < 1e-4;
    lighting::ShadowSample shadow = {};
    pt::LightDirection lamp = {}, sun = {}, chain = {};
    if (!delta_metal)
        lamp = lighting::sample_local(hit.endpoint, rng, bounce << 3, shadow);
    let sun_enabled = !delta_metal && params.air.sun_enabled > 0.;
    if (sun_enabled && (hit.thin > 0. ||
                        dot(hit.normal_or_extinction, params.sun) >= -sqrt(2. * params.air.disk))) {
        sun.direction = lighting::sun_direction(params.sun, rng, bounce << 3);
        if (sun.direction.y > params.air.horizon)
            sun.pdf = lighting::sun_pdf();
    }
    // 至少还要容纳一次介质命中和一次 miss。开关同时控制采样与主路径分工，
    // 不能以本次辅助样本是否命中来决定是否扣除主路径的太阳盘。
    pt::AxisSpecularChain disk = {params.sun, params.air.disk};
    let use_chain = specular_chain_enabled() && sun_enabled && disk.height > 0. &&
                    bounce + 2 < path_ray_limit();
    if (use_chain)
        chain =
            sample_chain(disk, hit.endpoint, view, path.medium_ior, hit.thin <= 0., rng, bounce);
    let vertex = execute_vertex(primary_split, hit, view, path.wavelengths, lamp, sun, chain, rng,
                                bounce, path.pdf_weights);
    // 链从本顶点出发，使用散射前的吞吐。先消费两个阴影样本，避免它们跨越整条链。
    let chain_beta = path.throughput * vertex.chain;
    var lamp_beta = path.throughput * vertex.lamp;
    var sun_beta = path.throughput * vertex.sun;
#if DISPERSION_PASS == 2
    if (path.extinction != 0.) {
        let sigma = path.extinction;
#else
    if (path.extinction.scale != 0.) {
        let sigma = spectral::evaluate_coefficient(path.extinction, path.wavelengths);
#endif
        let distance = shadow.limit * length(shadow.direction);
        lamp_beta = lamp_beta * exp(-sigma * distance);
        sun_beta = sun_beta * exp(-sigma * lighting::FAR_DISTANCE);
    }
    SpectralShadow local = {shadow.origin, shadow.direction, lamp_beta, shadow.limit};
    SpectralShadow solar = {pt::offset_origin(hit.endpoint, sun.direction), sun.direction, sun_beta,
                            lighting::FAR_DISTANCE};
    // 终止时调用方丢弃下一跳，直接覆盖旧状态可避免它跨阴影查询存活。
    // 镜面链只读取不变的介质、波长和上面已加权的贡献。
    if (specular_chain_enabled())
        path.chain.scatter(use_chain && vertex.next_pdf > 0. &&
                           disk.covers(vertex.outgoing, path.medium_ior));
    path.throughput = path.throughput * vertex.scatter_factor;
    path.bsdf_pdf = vertex.next_pdf;
    path.previous_point = hit.endpoint.position;
    ray.Origin = pt::offset_origin(hit.endpoint, vertex.outgoing);
    ray.Direction = vertex.outgoing;
    ray.TMin = 0.;
    // 灯面解码和光源谱只在可见且有非零贡献时展开；不让展开 BSDF 或其提案跨光追调用。
    radiance = radiance + visible_emitter(local, path.wavelength_sample, shadow.emitter);
    radiance = radiance + visible_light(solar, path.wavelength_sample, true);
    if (specular_chain_enabled() && any(vertex.chain > 0.))
        radiance = radiance + trace_specular_chain(disk, hit.endpoint, chain.direction, chain_beta,
                                                   path, rng, bounce);
    return vertex.continuing;
}
