import light_tree;
[[vk::binding(1, 0)]] [[vk::image_format("rgba8")]] RWTexture2D<float4> film;
[shader("raygeneration")] void raygen_main() {
    let pixel = DispatchRaysIndex().xy;
    // 4096 个分层样本，首尾两项额外覆盖整个选择器的端点。
    let bits = pixel.x == 0u ? 0u : pixel.x == 4095u ? 0xffffffffu : (pixel.x << 20u) + (1u << 19u);
    let p = float3(2, 2, 1);
    let s = light_tree::select_light_bits(p, bits);
    let other = float3(-4, 0.25, 7);
    float other_pmf;
    let paired = light_tree::select_light_bits(p, bits, other, other_pmf);
    let consistent = paired.instance == s.instance && paired.quad == s.quad &&
                     paired.pmf == s.pmf &&
                     other_pmf == light_tree::light_pmf(other, s.instance, s.quad);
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
    film[pixel] = float4(s.instance / 255., (s.pmf > 0 && light_tree::has_lights()) ? 1. : 0.,
                         (consistent && normalized && s.pmf == reverse && bad == 0 &&
                          (s.pmf == 0 || s.userData == s.quad + 321))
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
