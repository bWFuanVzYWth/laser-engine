module encode;
import color;
[[vk::binding(1, 0)]] [[vk::image_format("rgba16f")]]
RWTexture2D<float4> composite;
[[vk::binding(2, 0)]] [[vk::image_format("rgba8")]]
RWTexture2D<float4> output_image;

[shader("compute")][numthreads(8, 8, 1)] func encode_main(uint3 id : SV_DispatchThreadID) {
    uint w, h;
    composite.GetDimensions(w, h);
    if (id.x < w && id.y < h) {
        let pixel = composite[id.xy];
        let encoded = color::LinearBt709(saturate(pixel.rgb)).to_bt709();
        output_image[id.xy] = float4(encoded.value(), pixel.a);
    }
}
