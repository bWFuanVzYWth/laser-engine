[[vk::binding(0, 0)]] RaytracingAccelerationStructure scene;
[[vk::binding(1, 0)]] [[vk::image_format("rgba8")]] RWTexture2D<float4> film;
[[vk::constant_id(0)]] const uint MATERIAL = 0;
[[vk::constant_id(1)]] const uint LAYER = 0;
struct Hit {
    float color;
    uint2 material;
};
[shader("miss")] void miss_main(inout Hit hit) {
    hit.color = 0;
}[shader("closesthit")] void closest_hit_main(inout Hit hit,
                                              BuiltInTriangleIntersectionAttributes attr) {
    hit.color = HitKind() == HIT_KIND_TRIANGLE_FRONT_FACE ? 1.0 : 0.4;
    hit.material = uint2(MATERIAL, LAYER);
}
[shader("anyhit")] void any_hit_main(inout Hit hit, BuiltInTriangleIntersectionAttributes attr) {
    let b = attr.barycentrics;
    let u = (PrimitiveIndex() & 1) == 0 ? b.x + b.y : b.x;
    if (u < 0.5 || (InstanceID() == 0 && HitKind() != HIT_KIND_TRIANGLE_FRONT_FACE))
        IgnoreHit();
}[shader("raygeneration")] void raygen_main() {
    let pixel = DispatchRaysIndex().xy;
    let size = DispatchRaysDimensions().xy;
    let p = (float2(pixel) + float2(0.31, 0.47)) / float2(size);
    // 上下半幅分别从三角形的两侧观察同一对实例。
    let side = p.y < 0.5 ? 1. : -1.;
    RayDesc ray = {float3(2 * p.x, frac(2 * p.y), side), 0., float3(0, 0, -side), 2.};
    Hit hit = {0., 0};
    TraceRay(scene, RAY_FLAG_CULL_BACK_FACING_TRIANGLES, 255, 0, 0, 0, ray, hit);
    film[pixel] = float4(hit.color, hit.material / 255., 1.);
}
