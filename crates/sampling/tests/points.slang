import sampling;

[[vk::binding(0, 0)]] RWStructuredBuffer<float2> points;

[shader("compute")][numthreads(64, 1, 1)] void main(uint3 id : SV_DispatchThreadID) {
    let pixel = uint2(7 + id.y, 23);
    let seed = 42u + 101u * id.y;
    let domain = 3u + id.y;
    let sobol = sampling::CyclesPure(pixel, id.x, seed, 64u);
    points[id.y * 64 + id.x] = sobol.sample_2d(domain);
}
