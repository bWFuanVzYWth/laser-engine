module display;
import drt;
import color;
#if METERED
import metered_frame;
[[vk::push_constant]] ConstantBuffer<MeteredFrame> frame;
#elif defined(DISPLAY_PRIME)
#include "prime_sdr_defaults.slang"
#endif

[[vk::binding(1, 0)]]
#if RR_FILM
[[vk::image_format("rgba16f")]]
#else
[[vk::image_format("rgba32f")]]
#endif

RWTexture2D<float4> hdr;
[[vk::binding(2, 0)]] [[vk::image_format("rgba8")]]
RWTexture2D<float4> display_image;

[shader("compute")][numthreads(8, 8, 1)] func display_main(uint3 id : SV_DispatchThreadID) {
    uint w, h;
    hdr.GetDimensions(w, h);
    if (id.x < w && id.y < h) {
#if RR_FILM
        let wide = color::LinearBt2020(hdr[uint2(id.x, h - 1 - id.y)].xyz);
        let input = wide.to_linear_bt709().value();
#else
        let input = hdr[id.xy].xyz;
#endif
#if METERED
        var parameters = frame.prime;
        if (frame.auto_exposure_strength > 0.0)
            parameters.exposure_multiplier *= exp2(frame.state[0].exposure_ev);
#elif defined(DISPLAY_PRIME)
        let parameters = PRIME_SDR_DEFAULTS;
#endif
#if defined(DISPLAY_PRIME)
        let encoded = drt::prime_drt_encoded(color::LinearBt709(input), parameters);
#else
#if METERED
        let linear = color::LinearBt709(input * parameters.exposure_multiplier);
#else
        let linear = color::LinearBt709(input);
#endif
        let encoded = drt::DISPLAY_MAP(linear).to_bt709();
#endif
        display_image[id.xy] = float4(encoded.value(), 1.0);
    }
}
