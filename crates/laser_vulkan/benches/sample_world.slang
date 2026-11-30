import light_tree;

[[vk::binding(1, 0)]] [[vk::image_format("rgba8")]] RWTexture2D<float4> film;

[shader("raygeneration")] void raygen_main() {
    uint2 xy = DispatchRaysIndex().xy;
    uint h = (xy.y * DispatchRaysDimensions().x + xy.x) * 747796405u + 2891336453u;
    h = ((h >> ((h >> 28u) + 4u)) ^ h) * 277803737u;
    float u = float((h ^ (h >> 22)) >> 8) / 16777216.;
    let receiver = float3(float2(xy) * (256. / float2(DispatchRaysDimensions().xy)), 0.5);
    let light = light_tree::select_light(receiver, u);
    let area = length(cross(light.b - light.a, light.c - light.a)) +
               length(cross(light.c - light.a, light.d - light.a));
    film[xy] = float4(frac(light.a.x * 0.13), frac(light.a.y * 0.13),
                      light.pmf > 0 && area > 0 ? 1. : 0., 1.);
}

struct Hit {
    float t;
};
[shader("miss")] void miss_main(inout Hit hit) {
    hit.t = -1.;
}[shader("closesthit")] void closest_hit_main(inout Hit hit,
                                              BuiltInTriangleIntersectionAttributes attr) {
    hit.t = RayTCurrent();
}
