import view_fog_packet;

// 光谱投影已由 Fog 完成；PT 结束时才读取，不让雾状态跨表面或阴影查询。
func apply_view_fog(SpectralPacket radiance, uint2 pixel, uint width) -> SpectralPacket {
    if (params.view_fog_enabled != 0) {
        let fog = load_fog_packet(params.view_fog, pixel.y * width + pixel.x);
        return radiance * fog.transmission + fog.light;
    }
    return radiance;
}
func apply_view_fog(SpectralPacket radiance) -> SpectralPacket {
    return apply_view_fog(radiance, DispatchRaysIndex().xy, DispatchRaysDimensions().x);
}
