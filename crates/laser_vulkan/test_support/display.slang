// 写入确定的场景线性测试图。模式 0 为色卡，模式 1 为测光图，模式 2 全部屏蔽。
struct Frame {
    uint pattern;
    float gray;
    uint2 padding;
};
[[vk::binding(1, 0)]] [[vk::image_format("rgba32f")]] RWTexture2D<float4> hdr;
[[vk::binding(5, 0)]] ConstantBuffer<Frame> frame;

[shader("raygeneration")] void raygen_main() {
    let pixel = DispatchRaysIndex().xy;
    let i = pixel.y * DispatchRaysDimensions().x + pixel.x;
    if (frame.pattern == 0) {
        const float3 patches[8] = {float3(0),
                                   float3(0.18),
                                   float3(0.4),
                                   float3(1),
                                   float3(46.08),
                                   float3(5, 0.25, 0.02),
                                   float3(-0.3, 0.2, 0.7),
                                   float3(0, 1, 0)};
        hdr[pixel] = float4(patches[i % 8], 1);
    } else if (frame.pattern == 5) {
        // 左半幅逐列命中 256 个桶的中心，右半幅集中在第 96 桶。
        let bin = pixel.x < 256 ? pixel.x : 96u;
        hdr[pixel] = float4(float3(exp2(-16. + (float(bin) + 0.5) * (36. / 256.))), 1.);
    } else if (frame.pattern == 4) {
        // 仅右下角一个像素参与测光，丢掉最后一个图块会使整帧计量为空。
        let last = all(pixel + 1u == DispatchRaysDimensions().xy);
        hdr[pixel] = float4(float3(frame.gray), last ? 1. : -1.);
    } else if (frame.pattern == 3) {
        let center = DispatchRaysDimensions().xy / 2;
        hdr[pixel] =
            float4(all(pixel == center) ? float3(frame.gray, 0.5 * frame.gray, 0.2 * frame.gray)
                                        : float3(0),
                   1);
    } else {
        var value = frame.gray;
        var alpha = 1.;
        if (i < 16)
            value = 0;
        else if (i < 32)
            value = 65536;
        else if (i % 8 == 0) {
            value = 100.;
            alpha = -1.;
        } else if (i % 8 == 1)
            value = asfloat(0x7fc00000u);
        hdr[pixel] = float4(float3(value), frame.pattern == 2 ? -1. : alpha);
    }
}

struct Payload {
    float value;
};
[shader("miss")] void miss_main(inout Payload payload) {
    payload.value = 0;
}[shader("closesthit")] void closest_hit_main(inout Payload payload,
                                              BuiltInTriangleIntersectionAttributes hit) {
    payload.value = hit.barycentrics.x;
}
