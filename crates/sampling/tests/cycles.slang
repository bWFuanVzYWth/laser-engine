import sampling;
[[vk::binding(0, 0)]] RWStructuredBuffer<uint4> results;

[shader("compute")][numthreads(2, 1, 1)] void main(uint3 id : SV_DispatchThreadID) {
    let s = sampling::CyclesPure(uint2(13, 27), (id.x & 1u) * 17u, 197u, 48u);
    results[id.x] = uint4(asuint(s.sample_2d(11u)), asuint(s.sample_1d(11u)), s.sample_bits(11u));
}
