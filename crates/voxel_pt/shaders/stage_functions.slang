func execute_finish(inout FinishCall data) {
    data.rgb =
        spectral::sampled_to_linear_bt709(apply_view_fog(data.radiance), data.nm, data.sample_u);
}

func execute_local(inout LocalCall data) {
    data.work = {};
    data.work.density =
        lighting::sample_local(data.point, data.rng, data.domain, data.work.light, data.work.wi);
}

func execute_mis(inout EmissionMisCall data) {
    data.weight = lighting::emission_weight(data.point, data.area, data.quad, data.instance,
                                            data.previous, data.pdf);
}

func execute_vertex<let primary_split : bool = false>(inout VertexCall data, pt::ChainSample chain,
                                                      out SpectralPacket chain_factor) {
    chain_factor = SpectralPacket(0.);
    let input = data.surface;
    MaterialHit hit = {};
    hit.endpoint = input.point.endpoint;
    hit.normal_or_extinction = input.point.normal;
    hit.color = input.color;
    hit.roughness = input.roughness;
    hit.ior = input.ior;
    hit.metalness = input.metalness;
    hit.thin = input.thin;
    let prepared = prepare_surface(hit, input.point.view, data.nm);
    let bsdf = prepared.bsdf;
    let frame = openpbr::kernel::frame_from_normal(input.point.normal);
    let wi = openpbr::kernel::to_local(frame, input.point.view);
    openpbr::hwss::DirectionSample proposal = {};
    if (data.keep_sampling != 0)
        proposal = openpbr::hwss::sample_direction<primary_split>(wi, data.random, bsdf,
                                                                  PRIMARY_SPLIT_LANE == 1);
    let geometric = dot(input.point.endpoint.normal, input.point.view) < 0.
                        ? -input.point.endpoint.normal
                        : input.point.endpoint.normal;
    data.lamp = data.sun = data.scatter_factor = SpectralPacket(0.);
    data.continuing = 0;
    // 镜面链复用同一份材质和连续求值体。第四个方向独占其路径子集，不用更新后的波长后验。
    [loop] for (uint slot = 0; slot < (chain.pdf > 0. ? 4u : 3u); ++slot) {
        let scatter = slot == 2;
        if (scatter && (!proposal.valid || data.keep_sampling == 0))
            continue;
        let world_direction = slot == 3   ? chain.direction
                              : slot == 0 ? data.lamp_direction
                                          : data.sun_direction;
        let light_pdf = slot == 3 ? chain.pdf : slot == 0 ? data.lamp_pdf : data.sun_pdf;
        if (!scatter &&
            (light_pdf <= 0. ||
             dot(input.point.normal, world_direction) * dot(geometric, world_direction) <= 0. ||
             (bsdf.subsurface <= 0. && dot(geometric, world_direction) <= 0.)))
            continue;
        let wo = scatter ? proposal.direction : openpbr::kernel::to_local(frame, world_direction);
        // 离散质量与 VNDF 导体结果来自方向选择阶段，其余方向只进入这一处连续 evaluate。
        let value = scatter && proposal.evaluated
                        ? proposal.value
                        : openpbr::hwss::evaluate<primary_split>(wi, wo, bsdf);
        if (slot == 3) {
            if ((openpbr::kernel::to_bsdf_event_flags(value.flags) & openpbr::DISCRETE) == 0)
                chain_factor = value.response / light_pdf;
            continue;
        }
        if (!scatter) {
            let density = dot(data.posterior, value.pdf);
            let response =
                value.response *
                ((data.keep_sampling != 0 ? lighting::mis_weight(light_pdf, density) : 1.) /
                 light_pdf);
            if (slot == 0)
                data.lamp = response;
            else
                data.sun = response;
            continue;
        }
        let events = openpbr::kernel::to_bsdf_event_flags(value.flags);
        let outgoing = (events & openpbr::DISCRETE) != 0
                           ? normalize(reflect(-input.point.view, input.point.normal))
                           : openpbr::kernel::to_world(frame, wo);
        if (events == 0 || !all(isfinite(value.response)) || any(value.response < 0.) ||
            !all(isfinite(value.pdf)) || !all(isfinite(outgoing)) ||
            !openpbr::kernel::geometric_event_support(geometric, input.point.view, outgoing,
                                                      events))
            continue;
        let density = spectral::advance_density(data.posterior, value.pdf);
        if (!(density > 0.))
            continue;
        data.scatter_factor = value.response / density;
        data.next_pdf = (events & openpbr::DISCRETE) == 0 ? density : 0.;
        data.outgoing = outgoing;
        data.continuing = 1;
    }
}

func execute_dielectric<let equal_branch_mass : bool = false>(inout DielectricCall data) {
    float3 weight;
    data.transmitted = uint(dielectric::scatter<equal_branch_mass>(
        data.incoming, data.normal, data.ratio, data.random, data.outgoing, weight));
    data.weight = weight.x;
}

func execute_source(inout SourceCall data) {
    data.value = data.kind == 2 ? spectral::coefficient(data.rgb, data.nm)
                                : spectral::emission(data.rgb, data.nm);
}
