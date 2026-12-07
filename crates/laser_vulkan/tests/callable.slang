[[vk::binding(0, 0)]] RaytracingAccelerationStructure scene;
[[vk::binding(1, 0)]] RWTexture2D<float4> image;
[[vk::binding(5, 0)]] ConstantBuffer<uint4> params;
struct Small {
    uint value;
};
struct Large {
    float4 value;
    uint index;
};
[shader("raygeneration")] void raygen_main() {
    uint ray_payload = 0;
    RayDesc ray = {float3(0.), 0., float3(0, 0, 1), 100.};
    TraceRay(scene, 0, 255, 0, 1, 0, ray, ray_payload);
    Small a = {ray_payload};
    CallShader(0, a);
    Large b = {float4(0.), a.value};
    CallShader(1, b);
    CallShader(0, a);
    image[DispatchRaysIndex().xy] = float4(float(a.value), b.value.x, b.value.y, 255.) / 255.;
}[shader("callable")] void add(inout Small data) {
    data.value += params.x;
}
[shader("callable")] void expand(inout Large data) {
    data.value = float4(float(data.index), float(params.y), 0., 0.);
}[shader("miss")] void miss_main(inout uint data) {
    data = 3;
}
[shader("closesthit")] void closest_hit_main(inout uint data,
                                             BuiltInTriangleIntersectionAttributes attr) {
    data = 9;
}
