import pt;

RWStructuredBuffer<float4> values;

[shader("compute")][numthreads(1, 1, 1)] void endpoint(uint i : SV_DispatchThreadID) {
    let p =
        pt::triangle_point(values[i].xyz, values[i + 1].xyz, values[i + 2].xyz, values[i + 3].xy);
    values[i] = float4(pt::offset_origin(p, values[i + 4].xyz), p.offset);
}

    [shader("compute")][numthreads(1, 1, 1)] void roulette(uint i : SV_DispatchThreadID) {
    let v = values[i];
    values[i].w = pt::rouletteProbability(v.xyz, v.w);
}

[shader("compute")][numthreads(1, 1, 1)] void chain(uint i : SV_DispatchThreadID) {
    let light = pt::AxisSpecularChain(values[i].xyz, values[i].w);
    let u = values[i + 1];
    let event = light.sample(values[i + 2].xyz, u.xy, u.z, float3(0., 1., 0.), true);
    pt::ChainCoverage coverage = {};
    coverage.scatter(light.covers(event.direction, u.z));
    coverage.dielectric();
    values[i] = float4(event.direction, coverage.replaces_disk() ? event.pdf : 0.);
}
