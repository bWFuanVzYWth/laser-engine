module agx_hsv;

import color;
import math;

namespace agx_hsv {
static const let GAMUT_COMPRESSION = 0.05;
static const let INVERSE_GAMUT_SCALE = 1.0 / (1.0 - GAMUT_COMPRESSION);

func curve(value : float3) -> float3 {
}

// TODO: 核实完整算法的出处并补完变换，当前草稿尚未接入显示管线。

} // namespace agx_hsv
