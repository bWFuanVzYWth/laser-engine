[[vk::binding(1, 0)]] [[vk::image_format("rgba32f")]] RWTexture2D<float4> film;
[[vk::binding(5, 0)]] ConstantBuffer<uint> phase;
[[vk::binding(18, 0)]] StructuredBuffer<float> scalars;
[[vk::binding(19, 0)]] Texture3D<float4> volume;
[[vk::binding(20, 0)]] SamplerState linear_clamp;
[[vk::binding(21, 0)]] Texture3D<float4> spectral_volume;
[[vk::binding(22, 0)]] StructuredBuffer<float> observer;
[[vk::binding(23, 0)]] SamplerState spectral_sampler;
[[vk::binding(24, 0)]] Texture2D<float4> spectral_lookup;

[shader("raygeneration")] void raygen_main() {
    let i = DispatchRaysIndex().x;
    if (phase == 0 || phase == 2) {
        film[uint2(i, 0)] = float4(phase == 0 ? scalars[i & 255u] : observer[i & 255u], 0., 0., 1.);
        return;
    }
    if (phase == 4) {
        let uv = i < 60u ? (float2(i % 3u, i / 3u) + 0.5) / float2(3, 20)
                         : float2(i % 17u, (i * 7u) % 17u) * (1.3 / 16.) - .15;
        film[uint2(i, 0)] = spectral_lookup.SampleLevel(spectral_sampler, uv, 0);
        return;
    }
    let uvw = i < 60u ? (float3(i % 3u, (i / 3u) % 4u, i / 12u) + .5) / float3(3, 4, 5)
                      : float3(i % 17u, (i * 7u) % 17u, (i * 11u) % 17u) * (1.3 / 16.) - .15;
    film[uint2(i, 0)] = phase == 1 ? volume.SampleLevel(linear_clamp, uvw, 0)
                                   : spectral_volume.SampleLevel(spectral_sampler, uvw, 0);
} struct Hit {
    float unused;
};
[shader("miss")] void miss_main(inout Hit hit) {
}[shader("closesthit")] void closest_hit_main(inout Hit hit,
                                              BuiltInTriangleIntersectionAttributes attr) {
}
