// 由 path_trace.slang 引入。阶段函数的返回值限定跨阶段保留的数据。
func path_sampler(uint2 pixel, uint frame) -> sampling::Sobol {
    return sampling::Sobol::for_pixel(pixel, uint2(frame, 0u), 0xc6c9dc26u ^ params.seed,
                                      params.sample_group);
}
func path_sampler(uint frame) -> sampling::Sobol {
    return path_sampler(DispatchRaysIndex().xy, frame);
}
func path_sampler() -> sampling::Sobol {
    return path_sampler(params.frame);
}
// PT 与 Fog 使用相同维度和同一样本编号；分支、阴影与反弹不推进波长样本。
func wavelength_sample(sampling::Sobol sampler) -> WavelengthSample {
    return {sampler.wavelength_packet()};
}

// 当前光滑介质仅有空气、水和玻璃。水以标记引用实测光谱。
func medium_extinction(float3 rgb, float ior) -> spectral::CoefficientSpectrum {
    if (ior == dielectric::WATER_IOR)
        return spectral::WATER_ABSORPTION;
    return spectral::unbounded_coefficients(rgb);
}

// 以平方近似从显示混合到线性能量的转换，黑底上的颜料份额为 a²。
// 选中后复用 Lambert 的灯光、MIS 和后续反弹，保持入射介质。
void select_pigment(inout MaterialHit hit, float3 view) {
    hit.status = PathStatus.Scatter;
    let n = hit.endpoint.normal;
    hit.normal_or_extinction = dot(n, view) < 0. ? -n : n;
    hit.ior = hit.roughness = 0.;
}

// 仅透射穿过色层。白底混色的线性透射率由两面分摊，扣除已分给漫反射的覆盖率。
// 对剩余能量取上限，任意波长上玻璃与漫反射的总权重均不超过 1。
func pigment_filter(MaterialHit hit, SpectralPacket nm) -> SpectralPacket {
    let a = hit.pigment_alpha();
    if (a == 0.)
        return SpectralPacket(1.);
    let base = color::LinearBt2020(hit.color).to_linear_bt709().value();
    let t = saturate(lerp(float3(1.), sqrt(saturate(base)), a) / max(1. - a * a, 1e-6));
    return spectral::reflectance(saturate(emitter::rec2020(pigment_transmission(t))), nm);
}

// 阶段二：只消费已解码值。PBR 至多查询一次能量表；完整状态在此函数返回前结束。
func prepare_bsdf(MaterialHit hit, float3 wi, SpectralPacket nm) -> openpbr::hwss::State {
    let base = saturate(hit.color);
    SpectralPacket color = SpectralPacket(0.), sss = SpectralPacket(0.);
    let has_sss = hit.ior > 0. && hit.thin > 0. && hit.metalness < 1.;
    // 一份重建体服务基底与次表面；查表/逆 smoothstep 不随两个调用点复制。
    [loop] for (uint slot = 0; slot < (has_sss ? 2u : 1u); ++slot) {
        let rgb = slot == 0 ? base : saturate(base * openpbr::kernel::mers_subsurface_scale(base));
        let value = spectral::reflectance(rgb, nm);
        if (slot == 0)
            color = value;
        else
            sss = value;
    }
    if (hit.ior > 0.)
        return openpbr::hwss::prepare(EnergyLut(), color, sss, hit.roughness, hit.ior,
                                      hit.metalness, hit.thin, wi);
    openpbr::hwss::State diffuse = {};
    diffuse.color = color;
    diffuse.subsurface = hit.thin;
    return diffuse;
}
#if OFFLINE_PHOTONS
func prepare_surface(MaterialHit hit, float3 view, SpectralPacket nm) -> PreparedSurface {
    let frame = openpbr::kernel::frame_from_normal(hit.normal_or_extinction);
    let wi = openpbr::kernel::to_local(frame, view);
    return {{hit.endpoint, hit.normal_or_extinction, view}, prepare_bsdf(hit, wi, nm)};
}
#endif
