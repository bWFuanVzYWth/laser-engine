import sampling;
[[vk::binding(0, 0)]] RWStructuredBuffer<uint4> records;

[shader("compute")][numthreads(64, 1, 1)] void main(uint3 id : SV_DispatchThreadID) {
    let pixel = uint2(524, 8);
    let seed = 0xc6c9dc26u;
    let n = id.x;
    let rng = sampling::Sobol::for_pixel(pixel, uint2(n, 0), seed, 0u);
    records[n + 192] = uint4(rng.bits_3d(), rng.sample_bits(3u));
    if (n < 64) {
        let frame = sampling::Sobol::for_pixel(pixel, uint2(n, 0), seed, 1u);
        let legacy = sampling::CyclesPure(pixel, n, seed, 1u);
        let epoch = sampling::Sobol::for_pixel(pixel, uint2(n, 1), seed, 0u);
        records[n] = uint4(sampling::sobol_bits::reversed_z(1u << (n & 31)), frame.sample_bits(3u),
                           legacy.sample_bits(3u), epoch.sample_bits(3u));
        // VCM 按迭代号共享 z，xy 仍使用本像素的键。
        let wave = sampling::Sobol::progressive(0u, uint2(n, 0), seed ^ 0x25b84ef1u);
        let light = sampling::Sobol::light_path(n, uint2(3, 0), seed);
        records[128 + n] = uint4(rng.bits_3d().xy, wave.bits_3d().z, light.sample_bits(3u));
        let a = sampling::Sobol::progressive(pixel, uint2(1856 + n, 0), seed);
        let b = sampling::Sobol::progressive(pixel, uint2(6720 + n, 0), seed);
        records[64 + n] = asuint(float4(a.sample_2d(3u), b.sample_2d(3u)));
    }
}
