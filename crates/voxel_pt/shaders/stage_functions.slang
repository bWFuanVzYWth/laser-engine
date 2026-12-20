// 直接光与链使用本跳吞吐，散射因子仅用于下一跳。未继续时 scatter_factor 为零。
struct VertexResult {
    SpectralPacket lamp, sun, chain, scatter_factor;
    float3 outgoing;
    float next_pdf;
    bool continuing;
};

bool accepts_direct(MaterialHit hit, float3 geometric, pt::LightDirection light) {
    let side = dot(geometric, light.direction);
    let same_side = dot(hit.normal_or_extinction, light.direction) * side > 0.;
    return all(bool3(light.pdf > 0., same_side, any(bool2(hit.thin > 0., side > 0.))));
}

func execute_vertex(bool primary_split, MaterialHit hit, float3 view, SpectralPacket nm,
                    pt::LightDirection lamp, pt::LightDirection sun, pt::LightDirection chain,
                    sampling::Sobol rng, uint bounce, inout SpectralPacket posterior)
    -> VertexResult {
    VertexResult result = {};
    let frame = openpbr::kernel::frame_from_normal(hit.normal_or_extinction);
    let wi = openpbr::kernel::to_local(frame, view);
    let bsdf = prepare_bsdf(hit, wi, nm);
    openpbr::hwss::DirectionSample proposal = {};
    let keep_sampling = bounce + 1 < path_ray_limit();
    if (keep_sampling) {
        let random = float3(rng.sample_2d((bounce << 3) | BSDF_UV),
                            rng.sample_1d((bounce << 3) | BSDF_COMPONENT));
        let route = !primary_split            ? openpbr::hwss::DirectionProposal.Mixture
                    : PRIMARY_SPLIT_LANE == 0 ? openpbr::hwss::DirectionProposal.PrimaryReflection
                                              : openpbr::hwss::DirectionProposal.PrimaryInterior;
        proposal = openpbr::hwss::sample_direction(wi, random, bsdf, route);
    }
    let g = hit.endpoint.normal;
    let geometric = select(bool3(dot(g, view) < 0.), -g, g);
    // 低位优先。两种直接光先消费旧 posterior，链的独占贡献与更新后的 PDF 无关。
    var mask = uint(accepts_direct(hit, geometric, lamp)) |
               (uint(accepts_direct(hit, geometric, sun)) << 1) | (uint(proposal.valid) << 2) |
               (uint(accepts_direct(hit, geometric, chain)) << 3);
    let weights = openpbr::hwss::direction_weights(bsdf, primary_split);
    [loop] while (mask != 0u) {
        let slot = uint(firstbitlow(mask));
        mask &= mask - 1u;
        let scatter = slot == 2;
        let light = slot == 3 ? chain : slot == 0 ? lamp : sun;
        let wo = scatter ? proposal.direction : openpbr::kernel::to_local(frame, light.direction);
        // 离散质量与 VNDF 导体结果来自方向选择阶段，其余方向只进入这一处连续 evaluate。
        let value = scatter && proposal.evaluated ? proposal.value
                                                  : openpbr::hwss::evaluate(wi, wo, bsdf, weights);
        if (slot == 3) {
            // 此处只走连续 evaluate。镜面链独占对应路径，不与直接光做 MIS。
            result.chain = value.response / chain.pdf;
            continue;
        }
        if (!scatter) {
#if DISPERSION_PASS == 2
            let density = value.pdf;
#else
            let density = dot(posterior, value.pdf);
#endif
            let mis = keep_sampling ? pt::power_heuristic(light.pdf, density) : 1.;
            let response = value.response * (mis / light.pdf);
            if (slot == 0)
                result.lamp = response;
            else
                result.sun = response;
            continue;
        }
        let events = openpbr::kernel::to_bsdf_event_flags(value.flags);
        let outgoing = (events & openpbr::DISCRETE) != 0
                           ? normalize(reflect(-view, hit.normal_or_extinction))
                           : openpbr::kernel::to_world(frame, wo);
        let valid = all(bool4(all(isfinite(value.response)), !any(value.response < 0.),
                              all(isfinite(value.pdf)), all(isfinite(outgoing))));
        let support = openpbr::kernel::geometric_event_support(geometric, view, outgoing, events);
        if (!all(bool2(valid, support)))
            continue;
#if DISPERSION_PASS == 2
        let density = value.pdf;
#else
        let density = spectral::advance_density(posterior, value.pdf);
#endif
        if (!(density > 0.))
            continue;
        result.scatter_factor = value.response / density;
        result.next_pdf = (events & openpbr::DISCRETE) == 0 ? density : 0.;
        result.outgoing = outgoing;
        result.continuing = true;
    }
    return result;
}
