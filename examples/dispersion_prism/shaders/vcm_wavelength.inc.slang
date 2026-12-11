struct PassWavelength {
    Wavelength material;
    float3 observer;
};

func pass_wavelength() -> PassWavelength {
    // 光源和相机共享同一波长，每轮再重采样，历史只累积已重建的 XYZ。
    let rng = offline_pt::PathSampler(uint2(0u), params.iteration.frame.xz,
                                      params.iteration.frame.w ^ 0x25b84ef1u, 64u);
    let u = rng.sample_1d(BSDF_EVENT, 0u);
    let nm = CORNELL_GLASS ? mad(u, 300., 400.) : color::spectrum::sample_visible_wavelength(u);
    let factor = CORNELL_GLASS ? (300. / 106.856895)
                               : rcp(106.856895 * color::spectrum::visible_sample_pdf(u));
    return {wavelength_material(nm), xyz_observer(nm) * factor};
}
