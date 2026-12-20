// 与 laser_vulkan 的行带调度约定一致，前 96 B 保留给 compute。
struct RayBand {
    [[vk::offset(96)]] uint4 frame;
};
[[vk::push_constant]] ConstantBuffer<RayBand> band;
[[vk::binding(10, 0)]] RWByteAddressBuffer workspace;

#if DISPERSION_PASS == 1
float4 prefix_path(uint2 pixel, sampling::Sobol rng, float u, float4 nm, out DispersionFork fork) {
    fork = {};
    var ray = camera_ray(params.camera, rng.sample_2d(CAMERA_JITTER), pixel, band.frame.xy);
    if (params.camera.origin.w != 0.) {
        fork.info = WATER_BIT | (15u << 10u);
        fork.beta = float4(1.);
        fork.incoming = ray.Direction;
        fork.point.position = ray.Origin;
        fork.sigma = spectral::evaluate_coefficient(spectral::WATER_ABSORPTION, nm);
        return 0.;
    }
    PathState path = {};
    path.wavelength_sample.u = u;
    path.wavelengths = nm;
    path.throughput = path.pdf_weights = float4(0.25);
    path.medium_ior = 1.;
    float4 radiance = 0.;
    [loop] for (uint bounce = 0; bounce < path_ray_limit(); ++bounce) {
        if (!trace_vertex(rng, bounce, 1., path, fork, ray, radiance))
            break;
    }
    return radiance;
}
#elif DISPERSION_PASS == 2
float suffix_path(uint info, uint lane, uint geometry, uint sigma, float beta, float nm,
                  sampling::Sobol rng) {
    if (!(beta > 0.))
        return 0.;
    let start = info & 255u;
    let inside = (info & (TRANSMIT_BIT << lane)) != 0;
    let eta = index_at_wave((info & WATER_BIT) != 0 ? dielectric::WATER_IOR : 1.5, nm);
    PathState path = {};
    path.wavelengths = path.wavelength_sample.u = nm;
    path.chain.state = (info >> 8) & 3u;
    path.in_glass = inside && (info & WATER_BIT) == 0;
    path.medium_ior = inside ? eta : 1.;
    path.extinction = inside ? asfloat(workspace.Load(sigma)) : 0.;
    path.throughput = beta;
    // 轮盘使用交接顶点的绝对深度。水下相机从原始射线开始，没有前一跳。
    if (start != 0 && start >= params.roulette_start) {
        let survival = sqrt(saturate(beta * (path.medium_ior * path.medium_ior)));
        if (rng.sample_1d(((start - 1u) << 3) | ROULETTE) >= survival)
            return 0.;
        path.throughput /= survival;
    }
    let position = asfloat(workspace.Load4(geometry));
    let incoming = asfloat(workspace.Load3(geometry + 28));
    RayDesc ray = {position.xyz, 0.0001, incoming, 1e6};
    if (start != 0) {
        let normal = asfloat(workspace.Load3(geometry + 16));
        let n = dot(incoming, normal) < 0. ? normal : -normal;
        // 前缀已经按实际离散概率加权，这里只恢复所选方向。
        ray.Direction = dielectric::entry_direction(incoming, n, eta, inside);
        pt::SurfacePoint point = {position.xyz, normal, position.w};
        ray.Origin = pt::offset_origin(point, ray.Direction);
        ray.TMin = 0.;
    }
    SpectralPacket radiance = SpectralPacket(0.);
    let initial = start == 0 ? eta : 1.;
    [loop] for (uint bounce = start; bounce < path_ray_limit(); ++bounce) {
        if (!trace_vertex(rng, bounce, initial, path, ray, radiance))
            break;
    }
    return radiance.x * 0.25;
}
#endif

[shader("raygeneration")] func raygen_main() {
    let launch = DispatchRaysIndex().xy;
#if DISPERSION_PASS == 2
    let local = launch >> 1u;
    let lane = (launch.x & 1u) | ((launch.y & 1u) << 1u);
#else
    let local = launch;
#endif
    let width = band.frame.x;
    let pixel = local + uint2(0, band.frame.z);
    let id = local.y * width + local.x;
    let count = width * band.frame.w;
    // 标记连续存放。前缀无条件写辐射，后缀只访问已分裂的记录。
    let geometry = count * 4 + id * 40;
    let sigma = count * 44 + id * 16;
    let slot = count * 60 + id * 16;
    let prefix = count * 76 + id * 16;
#if DISPERSION_PASS == 2
    let info = workspace.Load(id * 4);
    if (info == 0)
        return;
#endif
    let rng = path_sampler(pixel, params.frame);
    let u = wavelength_sample(rng).u;
#if DISPERSION_PASS == 2
    let nm = color::spectrum::sample_visible_wavelength(
        color::spectrum::rotate_cdf<1>(u, float(lane) * 0.25).x);
    let address = slot + lane * 4;
    let beta = asfloat(workspace.Load(address));
    let result = suffix_path(info, lane, geometry, sigma + lane * 4, beta, nm, rng);
    workspace.Store(address, asuint(result));
#else
    let nm = spectral::wavelengths(u);
#if DISPERSION_PASS == 1
    DispersionFork fork;
    let radiance = prefix_path(pixel, rng, u, nm, fork);
    workspace.Store(id * 4, fork.info);
    if (fork.info != 0) {
        workspace.Store4(geometry, asuint(float4(fork.point.position, fork.point.offset)));
        workspace.Store3(geometry + 16, asuint(fork.point.normal));
        workspace.Store3(geometry + 28, asuint(fork.incoming));
        workspace.Store4(sigma, asuint(fork.sigma));
        workspace.Store4(slot, asuint(fork.beta));
    }
    workspace.Store4(prefix, asuint(radiance));
#else
    // 仅此处访问雾和 film，让相机、材质与太阳链阶段不承担合成所需的状态。
    var radiance = asfloat(workspace.Load4(prefix));
    if (workspace.Load(id * 4) != 0)
        radiance += asfloat(workspace.Load4(slot));
    let target = uint2(pixel.x, band.frame.y - 1u - pixel.y);
    let linear = spectral::sampled_to_linear_bt709(apply_view_fog(radiance, pixel, width), nm, u);
    offline_pt::accumulate(film, target, uint2(params.history_frames, 0), linear);
#endif
#endif
}
