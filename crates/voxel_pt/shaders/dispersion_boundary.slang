// 前缀在空气中共享几何。只有发生透射，才需要发布独立方向。
float index_at_wave(float nd, float nm) {
    if (nd == dielectric::WATER_IOR)
        return openpbr::cauchy_ior(dielectric::WATER_IOR, 55.8, 1., nm);
    return nd == 1.5 ? openpbr::cauchy_ior(1.5, 64.2, 1., nm) : nd;
}

// 相同介质的两次 Cauchy 求值可能差一个 ULP。接缝拓扑只依赖场景给出的介质身份。
float dispersed_ratio(MaterialHit hit, bool in_glass, float current, float target) {
    let gap = hit.thin != 0. && hit.ior == 1.5 && in_glass;
    return gap ? 0. : target / current;
}

static const uint WATER_BIT = 1u << 14;
static const uint TRANSMIT_BIT = 1u << 10;

#if DISPERSION_PASS == 1
struct DispersionFork {
    uint info;
    pt::SurfacePoint point;
    float3 incoming;
    float4 beta, sigma;
};

bool split_boundary(MaterialHit hit, sampling::Sobol sampler, uint bounce, inout PathState path,
                    inout RayDesc ray, inout DispersionFork fork) {
    let normal =
        dot(ray.Direction, hit.endpoint.normal) < 0. ? hit.endpoint.normal : -hit.endpoint.normal;
    let u = sampler.sample_1d((bounce << 3) | BSDF_COMPONENT);
    float4 weights;
    float3 outgoing;
    uint mask = 0;
    [unroll] for (uint i = 0; i < 4; ++i) {
        let eta = index_at_wave(hit.ior, path.wavelengths[i]);
        float pdf, weight;
        if (dielectric::scatter(ray.Direction, normal, eta, u, false, true, outgoing, weight, pdf))
            mask |= 1u << i;
        weights[i] = weight;
    }
    path.throughput *= weights;
    if (mask != 0 && hit.ior != 1.) {
        fork.info = (bounce + 1u) | (path.chain.state << 8u) | (mask << 10u);
        if (hit.ior == dielectric::WATER_IOR)
            fork.info |= WATER_BIT;
        fork.point = hit.endpoint;
        fork.incoming = ray.Direction;
        let filter = pigment_filter(hit, path.wavelengths);
        fork.beta =
            path.throughput * 4. * select((uint4(1, 2, 4, 8) & mask) != 0, filter, float4(1.));
        let medium = medium_extinction(hit.normal_or_extinction, hit.ior);
        fork.sigma = spectral::evaluate_coefficient(medium, path.wavelengths);
        return true;
    }
    ray.Origin = pt::offset_origin(hit.endpoint, outgoing);
    ray.Direction = outgoing;
    ray.TMin = 0.;
    path.bsdf_pdf = 0.;
    return false;
}
#endif
