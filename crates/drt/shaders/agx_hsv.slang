module agx_hsv;

import color;
import math;

namespace agx_hsv {
static const let GAMUT_COMPRESSION = 0.05;
static const let INVERSE_GAMUT_SCALE = 1.0 / (1.0 - GAMUT_COMPRESSION);

func curve(value : float3) -> float3 {
}

// TODO 还没写完
// TODO 下沉到color
func rgb_to_hsv(color : float3) -> float3 {
    let maximum = max3(color.x, color.y, color.z);
    let minimum = min3(color.x, color.y, color.z);
    let chroma = maximum - minimum;
    if (chroma < math::F32_EPSILON || maximum < math::F32_EPSILON) {
        return float3(0.0);
    }

    // var hue = 0.0;
    // if (chroma < math::F32_EPSILON || maximum < math::F32_EPSILON)
    if (chroma > 0.0 && maximum > 0.0) {
        let numerators = color.gbr - color.brg;

        // let red_is_maximum = color.r == maximum;
        // var numerator = red_is_maximum ? color.y - color.z : color.z - color.x;
        // var sector = red_is_maximum ? 0.0 : 2.0;

        // // blue is max
        // let green_is_maximum = color.g == maximum;
        // numerator = green_is_maximum ? numerator : color.x - color.y;
        // sector = green_is_maximum ? sector : 4.0;
    } else {
        let hue = 0.0;
    }
}

func hsv_to_rgb(hsv : float3) -> float3 {
    let primary = saturate(abs(frac(hsv.x + float3(0.0, 2.0 / 3.0, 1.0 / 3.0)) * 6.0 - 3.0) - 1.0);
    return hsv.z * lerp(1.0, primary, hsv.y);
}
} // namespace agx_hsv
