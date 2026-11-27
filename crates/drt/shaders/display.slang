module display;
import drt;
import color;

[[vk::binding(1, 0)]] [[vk::image_format("rgba32f")]]
RWTexture2D<float4> hdr;
[[vk::binding(2, 0)]] [[vk::image_format("rgba8")]]
RWTexture2D<float4> display_image;

[shader("compute")][numthreads(8, 8, 1)] func display_main(uint3 id : SV_DispatchThreadID) {
    uint w, h;
    hdr.GetDimensions(w, h);
    if (id.x < w && id.y < h) {
        let linear = color::LinearBt709(hdr[id.xy].xyz);
#if DISPLAY_CLAMP
        let mapped = drt::clamp(linear);
#else
        let mapped = drt::aces2(linear);
#endif
        display_image[id.xy] = float4(mapped.to_bt709().value(), 1.0);
    }
}
