func stage_arrival(MaterialHit hit, inout PathState path) -> SpectralPacket {
    path.throughput =
        path.throughput * spectral::transmittance(path.extinction, path.wavelengths, hit.distance);
    if (hit.intensity <= 0.)
        return SpectralPacket(0.);
    let weight = lighting::emission_weight(hit.endpoint, hit.area, hit.quad, hit.instance,
                                           path.previous_point, path.bsdf_pdf);
    return path.throughput * spectral::emission(hit.color * hit.intensity, path.wavelengths) *
           weight;
}
func stage_dielectric(bool primary_split, MaterialHit hit, sampling::CyclesPure rng, uint bounce,
                      inout PathState path, inout RayDesc ray) {
    DielectricCall data = {};
    data.incoming = ray.Direction;
    data.normal =
        dot(ray.Direction, hit.endpoint.normal) < 0. ? hit.endpoint.normal : -hit.endpoint.normal;
    data.ratio = dielectric::ratio(path.medium_ior, hit.ior, hit.thin);
    // 与粗糙表面一致，第 0 路反射，第 1 路进入材质。离散事件只需选半区，不消耗随机维度。
    data.random = primary_split ? (PRIMARY_SPLIT_LANE == 0 ? 0.75 : 0.25)
                                : rng.sample_1d((bounce << 3) | BSDF_COMPONENT);

    if (primary_split)
        execute_dielectric<true>(data);
    else
        execute_dielectric(data);

    if (data.transmitted != 0) {
        path.extinction = medium_extinction(hit.normal_or_extinction, hit.ior);
        path.medium_ior = hit.ior;
    }
    path.throughput = path.throughput * data.weight;
    path.bsdf_pdf = 0.;
    ray.Origin = pt::offset_origin(hit.endpoint, data.outgoing);
    ray.Direction = data.outgoing;
    ray.TMin = 0.;
}
func stage_surface(bool primary_split, MaterialHit hit, sampling::CyclesPure rng, uint bounce,
                   inout PathState path, inout RayDesc ray, inout SpectralPacket radiance) -> bool {
    let view = -ray.Direction;
    // 不透明 delta 导体无连续 NEE；在创建 BSDF 前即可作同一支持域判定。
    let delta_metal = hit.ior > 0. && hit.metalness == 1. && hit.roughness * hit.roughness < 1e-4;
    DirectLightWork local = {};
    if (!delta_metal)
        local.density =
            lighting::sample_local(hit.endpoint, rng, bounce << 3, local.light, local.wi);
    DirectLightWork sun = {};
    if (!delta_metal && params.air.sun_enabled != 0. &&
        (hit.thin > 0. ||
         dot(hit.normal_or_extinction, params.sun) >= -sqrt(2. * params.air.disk))) {
        sun.wi = lighting::sun_direction(params.sun, rng, bounce << 3);
        if (sun.wi.y > params.air.horizon) {
            sun.density = lighting::sun_pdf();
            sun.light = {
                pt::offset_origin(hit.endpoint, sun.wi), sun.wi, {}, lighting::FAR_DISTANCE};
        }
    }
    VertexCall vertex = {};
    vertex.surface = {{hit.endpoint, hit.normal_or_extinction, view},
                      hit.color,
                      hit.roughness,
                      hit.ior,
                      hit.metalness,
                      hit.thin};
    vertex.nm = path.wavelengths;
    vertex.posterior = path.pdf_weights;
    vertex.lamp_direction = local.wi;
    vertex.lamp_pdf = local.density;
    vertex.sun_direction = sun.wi;
    vertex.sun_pdf = sun.density;
    vertex.random = float3(rng.sample_2d((bounce << 3) | BSDF_UV),
                           rng.sample_1d((bounce << 3) | BSDF_COMPONENT));
    vertex.keep_sampling = uint(bounce + 1 < path_ray_limit());
    // 至少还要容纳一次介质命中和一次 miss。开关同时控制采样与主路径分工，
    // 不能以本次辅助样本是否命中来决定是否扣除主路径的太阳盘。
    pt::AxisSpecularChain disk = {params.sun, params.air.disk};
    let use_chain = specular_chain_enabled() && !delta_metal && params.air.sun_enabled > 0. &&
                    disk.height > 0. && bounce + 2 < path_ray_limit();
    pt::ChainSample chain = {};
    if (use_chain)
        chain =
            sample_chain(disk, hit.endpoint, view, path.medium_ior, hit.thin <= 0., rng, bounce);
    SpectralPacket factor;
    execute_vertex(primary_split, vertex, chain, factor);
    if (specular_chain_enabled()) {
        if (vertex.continuing != 0)
            path.chain.scatter(use_chain && vertex.next_pdf > 0. &&
                               disk.covers(vertex.outgoing, path.medium_ior));
    }
    // 链从本顶点出发，使用散射前的吞吐。先消费两个阴影样本，避免它们跨越整条链。
    let chain_beta = path.throughput * factor;
    SpectralShadow lamp = {
        local.light.origin, local.light.direction,
        path.throughput * vertex.lamp *
            spectral::transmittance(path.extinction, path.wavelengths,
                                    local.light.limit * length(local.light.direction)),
        local.light.limit};
    SpectralShadow solar = {
        sun.light.origin, sun.light.direction,
        path.throughput * vertex.sun *
            spectral::transmittance(path.extinction, path.wavelengths, lighting::FAR_DISTANCE),
        sun.light.limit};
    let continuing = vertex.continuing != 0;
    if (continuing) {
        path.throughput = path.throughput * vertex.scatter_factor;
        path.pdf_weights = vertex.posterior;
        path.bsdf_pdf = vertex.next_pdf;
        path.previous_point = hit.endpoint.position;
        ray.Origin = pt::offset_origin(hit.endpoint, vertex.outgoing);
        ray.Direction = vertex.outgoing;
        ray.TMin = 0.;
    }
    // 灯面解码和光源谱只在可见且有非零贡献时展开；不让展开 BSDF 或其提案跨光追调用。
    radiance = radiance + visible_emitter(lamp, path.wavelength_sample, local.light.emitter);
    radiance = radiance + visible_light(solar, path.wavelength_sample, true);
    if (specular_chain_enabled() && any(factor > 0.))
        radiance = radiance + trace_specular_chain(disk, hit.endpoint, chain.direction, chain_beta,
                                                   path, rng, bounce);
    return continuing;
}
