struct PassWavelength {
    Wavelength material;
    float3 observer;
};

func pass_wavelength() -> PassWavelength {
    // 光源和相机共享同一波长，每轮再重采样，历史只累积已重建的 XYZ。
    let frame = params.iteration.frame;
    let u = offline_pt::PathSampler::shared_wavelength(frame.xz, frame.w);
    let nm = CORNELL_GLASS ? mad(u, 300., 400.) : color::spectrum::sample_visible_wavelength(u);
    let factor = CORNELL_GLASS ? (300. / 106.856895)
                               : rcp(106.856895 * color::spectrum::visible_sample_pdf(u));
    return {wavelength_material(nm), xyz_observer(nm) * factor};
}
