import light_tree;
[[vk::binding(1, 0)]] [[vk::image_format("rgba8")]] RWTexture2D<float4> film;
[shader("raygeneration")] void raygen_main() {
    let pixel = DispatchRaysIndex().xy;
    let n = DispatchRaysDimensions().x;
    let p = float3(2, 2, 1);
    let s = light_tree::select_light(p, (float(pixel.x) + 0.5) / float(n));
    let reverse = light_tree::light_pmf(p, s.instance, s.quad);
    let bad = light_tree::light_pmf(p, 0xffffff, 0xffffffff);
    bool normalized = true;
    if (pixel.x == 0) {
        uint slots = 0;
        for (uint instance = 0; instance < 3; ++instance)
            for (uint quad = 0; quad < 73; ++quad)
                slots += uint(16777216. * light_tree::light_pmf(p, instance, quad));
        normalized = slots == (light_tree::has_lights() ? 16777216 : 0);
    }
    film[pixel] = float4(
        s.instance / 255., (s.pmf > 0 && light_tree::has_lights()) ? 1. : 0.,
        (normalized && s.pmf == reverse && bad == 0 && (s.pmf == 0 || s.userData == s.quad + 321))
            ? 1.
            : 0.,
        1.);
} struct Hit {
    float t;
};
[shader("miss")] void miss_main(inout Hit hit) {
    hit.t = -1;
}[shader("closesthit")] void closest_hit_main(inout Hit hit,
                                              BuiltInTriangleIntersectionAttributes attr) {
    hit.t = RayTCurrent();
}
