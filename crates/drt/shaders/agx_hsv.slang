module agx_hsv;

import color;
import math;

namespace agx_hsv {
static const let GAMUT_COMPRESSION = 0.05;
static const let INVERSE_GAMUT_SCALE = 1.0 / (1.0 - GAMUT_COMPRESSION);

func curve(value : float3) -> float3 {
}

// TODO 还没写完

} // namespace agx_hsv
