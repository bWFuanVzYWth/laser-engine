import sampling;

[[vk::binding(0, 0)]] RWStructuredBuffer<float4> points;

[shader("compute")][numthreads(64, 1, 1)] void main(uint3 id : SV_DispatchThreadID) {
    let pixel = uint2(7 + id.y, 23);
    let seed = 42u + 101u * id.y;
    let domain = 3u + id.y;
    let sobol = sampling::CyclesPure(pixel, id.x, seed, 64u);
    let pcg = sampling::pcg4d_sampler(pixel, uint2(id.x, 0), seed);
    points[id.y * 64 + id.x] = float4(sobol.sample_2d(domain), pcg.sample_2d(domain, 0));
}
