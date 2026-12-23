// 仅成功构造下一条射线时返回 true。原点、波长与雾投影在两条首面路径中一致。
func trace_vertex(sampling::Sobol sampler, uint bounce, float initial_ior, inout PathState path,
#if DISPERSION_PASS == 1
                  inout DispersionFork fork,
#endif
                  inout RayDesc ray, inout SpectralPacket radiance) -> bool {
#if PRIMARY_SPLIT
    let primary_split = bounce == 0;
#else
    let primary_split = false;
#endif
    MaterialHit hit = {PathStatus.Scatter};
    // 光柱叠加辐射，继续同一条射线，不改变遮挡、BSDF 或介质状态。
    for (uint overlay = 0;; ++overlay) {
        hit.status = PathStatus.Scatter;
        hit.emission_mis = uint(path.bsdf_pdf > 0.);
        // 非空介质链之后 bsdf_pdf 已归零，负值仅通知 miss 保留天空、跳过太阳盘。
        let sky_only = specular_chain_enabled() && path.chain.replaces_disk();
        set_environment_query(hit, path.wavelength_sample, sky_only ? -1. : path.bsdf_pdf);
        // 最高位留给仅相机可见的几何。间接光与阴影使用低七位。
        trace_material(ray, hit, bounce == 0 ? 0xffu : 0x7fu);
        // 叠加层从同一起点量距，只衰减本层贡献。最终命中或环境才提交本段吞吐。
#if DISPERSION_PASS == 2
        let arrived = path.throughput * exp(-path.extinction * hit.distance);
#else
        let arrived = path.throughput *
                      spectral::transmittance(path.extinction, path.wavelengths, hit.distance);
#endif
        if (hit.status != PathStatus.Overlay || overlay == 31) {
            path.throughput = arrived;
            break;
        }
        radiance = radiance + arrived * spectral::emission(hit.color, path.wavelengths);
        ray.TMin = asfloat(asuint(hit.distance) + 1);
    }
    if (hit.status == PathStatus.Miss) {
        radiance = radiance + path.throughput * load_environment(hit);
        return false;
    }
    if (hit.status == PathStatus.Overlay)
        return false;
    radiance = radiance + surface_emission(hit, path);
    let a = hit.pigment_alpha();
    if (a > 0.) {
        let u = sampler.sample_1d(0x40001000u | bounce);
        if (!primary_split) {
            if (u < a * a)
                select_pigment(hit, -ray.Direction);
        } else if (PRIMARY_SPLIT_LANE != 0) {
            path.throughput = path.throughput * (1. - a * a);
        } else if (u < a) {
            // 两条首面路径最后取均值。反射路以 a 的概率承担全部颜料，2a·a/2=a²。
            select_pigment(hit, -ray.Direction);
            path.throughput = path.throughput * (2. * a);
        } else {
            path.throughput = path.throughput * (1. + a);
        }
    }
    if (hit.status == PathStatus.Dielectric) {
        if (bounce + 1 == path_ray_limit())
            return false;
        if (specular_chain_enabled())
            path.chain.dielectric();
#if DISPERSION_PASS == 1
        if (split_boundary(hit, sampler, bounce, path, ray, fork))
            return false;
#else
        stage_dielectric(primary_split, hit, sampler, bounce, path, ray);
#endif
    } else {
        if (!stage_surface(primary_split, hit, sampler, bounce, path, ray, radiance))
            return false;
    }
    if (!any(path.throughput > 0.))
        return false;
    let start = params.roulette_start;
    if (bounce + 1 >= start) {
        let eta = path.medium_ior / initial_ior;
        let importance =
            saturate(float(SPECTRAL_CHANNELS) * packet_peak(path.throughput) * (eta * eta));
        let survival = sqrt(importance);
        if (sampler.sample_1d((bounce << 3) | ROULETTE) >= survival)
            return false;
        path.throughput = path.throughput / survival;
    }
    return true;
}
