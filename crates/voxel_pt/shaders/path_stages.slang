// 由 path_trace.slang 引入。阶段函数的返回值限定跨阶段保留的数据。
func path_sampler(uint frame) -> sampling::CyclesPure {
    return sampling::CyclesPure(DispatchRaysIndex().xy, frame, 0xc6c9dc26u ^ params.seed,
                                params.sample_group);
}
func path_sampler() -> sampling::CyclesPure {
    return path_sampler(params.frame);
}
// PT 与 Fog 使用相同维度和同一样本编号；分支、阴影与反弹不推进波长样本。
func wavelength_sample(sampling::CyclesPure sampler) -> WavelengthSample {
    return {sampler.sample_1d(0x40000001u)};
}

// 当前光滑介质仅有空气、水和玻璃。水以标记引用实测光谱。
func medium_extinction(float3 rgb, float ior) -> spectral::CoefficientSpectrum {
    if (ior == dielectric::WATER_IOR)
        return spectral::WATER_ABSORPTION;
    return spectral::unbounded_coefficients(rgb);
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
