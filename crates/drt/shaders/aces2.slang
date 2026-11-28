// Copyright Contributors to the OpenColorIO Project. SPDX-License-Identifier: BSD-3-Clause
// 移植自 OpenColorIO 2.6.0 的 ACES 2.0 SDR Rec.709 100 nit 正向输出变换。

// TODO: 用官方实现逐色块核对整个输出域的数值误差。
// https://github.com/AcademySoftwareFoundation/OpenColorIO/blob/v2.6.0/src/OpenColorIO/ops/fixedfunction/ACES2/Transform.cpp
namespace drt {
#include "aces2_tables.slang"

float sample_reach_m(float h) {
    int lo = int(floor(h)) + 1;
    return lerp(reach_m[lo], reach_m[lo + 1], frac(h));
}

float tonescale_fwd(float J) {
    float A = 0.0323680267 * pow(abs(J) * 0.00999999978, 0.879464149);
    float Y = pow((27.1299992 * A) / (1.0f - A), 2.3809523809523809);
    float f = 1.04710376 * pow(Y / (Y + 0.73009213709383403), 1.14999998);
    float Y_ts = max(0.0, f * f / (f + 0.0399999991));
    float F_L_Y = pow(0.79370057210326195 * Y_ts, 0.42);
    float J_ts = 100. * pow((F_L_Y / (27.1299992 + F_L_Y)) * 30.8946857, 1.13705599);
    return sign(J) * J_ts;
}

float toe_fwd(float x, float limit, float k1_in, float k2_in) {
    float k2 = max(k2_in, 0.001);
    float k1 = sqrt(k1_in * k1_in + k2 * k2);
    float k3 = (limit + k1) / (limit + k2);
    let scaled = k3 * x;
    let offset = scaled - k1;
    return (x > limit) ? x : 0.5 * (offset + sqrt(mad(offset, offset, 4.0 * k2 * scaled)));
}

float3 sample_gamut_cusp(float h) {
    int i = (int)(h) + 1;
    int i_lo = max(0, i);
    int i_hi = min(361, i + 2);
    while (i_lo + 1 < i_hi) {
        float hcur = cusp_hues[i];
        if (h > hcur) {
            i_lo = i;
        } else {
            i_hi = i;
        }
        i = (i_lo + i_hi) / 2;
    }
    float3 lo = gamut_cusp[i_hi - 1];
    float3 hi = gamut_cusp[i_hi];
    float t = (h - cusp_hues[i_hi - 1]) / (cusp_hues[i_hi] - cusp_hues[i_hi - 1]);
    return lerp(lo, hi, t);
}

float get_focus_gain(float J, float cuspJ) {
    float thr = lerp(cuspJ, 100.000000, 0.300000);
    if (J > thr) {
        float gain = (100. - thr) / max(0.0001, 100. - J);
        gain = log2(gain) * 0.301029995664; // log10(2)
        return gain * gain + 1.0;
    } else {
        return 1.0;
    }
}

float solve_J_intersect(float J, float M, float focusJ, float slope_gain) {
    float M_scaled = M / slope_gain;
    float a = M_scaled / focusJ;
    if (J < focusJ) {
        float b = 1.0 - M_scaled;
        float c = -J;
        float det = b * b - 4.f * a * c;
        float root = sqrt(det);
        return -2.0 * c / (b + root);
    } else {
        float b = -(1.0 + M_scaled + 100. * a);
        float c = 100. * M_scaled + J;
        float det = b * b - 4.f * a * c;
        float root = sqrt(det);
        return -2.0 * c / (b - root);
    }
}

float find_gamut_boundary_intersection(float2 JM_cusp, float gamma_top_inv, float gamma_bottom_inv,
                                       float J_intersect_source, float J_intersect_cusp,
                                       float slope) {
    float M_boundary_lower = J_intersect_cusp *
                             pow(J_intersect_source / J_intersect_cusp, gamma_bottom_inv) /
                             (JM_cusp.r / JM_cusp.g - slope);
    float M_boundary_upper =
        JM_cusp.g * (100. - J_intersect_cusp) *
        pow((100. - J_intersect_source) / (100. - J_intersect_cusp), gamma_top_inv) /
        (slope * JM_cusp.g + 100. - JM_cusp.r);
    let width = 0.12 * JM_cusp.g;
    let blend = max(width - abs(M_boundary_lower - M_boundary_upper), 0.0) / width;
    return min(M_boundary_lower, M_boundary_upper) - blend * blend * blend * (width / 6.0);
}

float remap_M_fwd(float M, float gamut_boundary_M, float reach_boundary_M) {
    float boundary_ratio = gamut_boundary_M / reach_boundary_M;
    float proportion = max(boundary_ratio, 0.75);
    float threshold = proportion * gamut_boundary_M;
    if (proportion >= 1.0f || M <= threshold) {
        return M;
    }
    float m_offset = M - threshold;
    float gamut_offset = gamut_boundary_M - threshold;
    float reach_offset = reach_boundary_M - threshold;
    float scale = reach_offset / ((reach_offset / gamut_offset) - 1.0f);
    float nd = m_offset / scale;
    return threshold + scale * nd / (1.0f + nd);
}

float3 gamut_compress(float3 JMh, float reachMaxM) {
    float J = JMh.r;
    float M = JMh.g;
    float h = JMh.b;
    if (M <= 0.0 || J > 100.) {
        return float3(J, 0.0, h);
    }
    let JMGcusp = sample_gamut_cusp(h);
    float2 JMcusp = JMGcusp.rg;
    float focusJ = lerp(JMcusp.r, 34.096539, min(1.0, 1.300000 - (JMcusp.r * 0.01)));
    float slope_gain = 135. * get_focus_gain(J, JMcusp.r);
    float J_intersect_source = solve_J_intersect(JMh.r, JMh.g, focusJ, slope_gain);
    float gamut_slope =
        (J_intersect_source < focusJ) ? J_intersect_source : (100. - J_intersect_source);
    gamut_slope = gamut_slope * (J_intersect_source - focusJ) / (focusJ * slope_gain);
    float gamma_top_inv = JMGcusp.b;
    float gamma_bottom_inv = 0.877192974;
    float J_intersect_cusp = solve_J_intersect(JMcusp.r, JMcusp.g, focusJ, slope_gain);
    float gamutBoundaryM = find_gamut_boundary_intersection(
        JMcusp, gamma_top_inv, gamma_bottom_inv, J_intersect_source, J_intersect_cusp, gamut_slope);
    if (gamutBoundaryM <= 0.0) {
        return float3(J, 0.0, h);
    }
    float reachBoundaryM = 100. * pow(J_intersect_source * 0.01, 0.879464149);
    reachBoundaryM = reachBoundaryM / ((100. / reachMaxM) - gamut_slope);
    float remapped_M = remap_M_fwd(M, gamutBoundaryM, reachBoundaryM);
    float remapped_J = J_intersect_source + remapped_M * gamut_slope;
    return float3(remapped_J, remapped_M, h);
}

float compress_chroma(float J, float M, float2 hue_direction, float J_ts, float reachMaxM) {
    if (M == 0.0)
        return 0.0;
    let c = hue_direction.x;
    let s = hue_direction.y;
    float nJ = J_ts * 0.01;
    float snJ = saturate(1.0 - nJ);

    // 将前三阶色相谐波按 cos(h) 和 sin(h) 展开，以霍纳形式计算彩度归一化系数。
    static const float3 cw = float3(11.341321604032515, 16.469863649185896, 7.8842182208776475);
    static const float3 sw = float3(14.665187919584513, -6.3725780354404442, 9.1941277054452897);
    let cosine_part = mad(mad(4.0 * cw.z, c, 2.0 * cw.y), c, cw.x - 3.0 * cw.z);
    let sine_part = mad(-4.0 * sw.z, s * s, mad(2.0 * sw.y, c, sw.x + 3.0 * sw.z));
    let Mnorm = mad(c, cosine_part, mad(s, sine_part, 77.133051547393805 - cw.y));
    let inv_norm = rcp(Mnorm);
    float limit = pow(nJ, 0.879464149) * reachMaxM * inv_norm;
    float M_cp = M * pow(J_ts / J, 0.879464149) * inv_norm;
    M_cp = limit -
           toe_fwd(limit - M_cp, limit - 0.001, snJ * 1.29999995, sqrt(nJ * nJ + 0.00499999989));
    M_cp = toe_fwd(M_cp, limit, nJ * 2.4000001, snJ);
    return M_cp * Mnorm;
}

/// 将场景线性 BT.709 渲染为 100 nit Rec.709/D65 显示线性值。
public func aces2(color::LinearBt709 input) -> color::LinearBt709 {
    let ap1 = color::AcesCg(clamp(input.to_acescg().value(), 0.0, 1024.0));
    let appearance = ap1.to_aces2065_1().to_jmh();
    let hue_direction = appearance.hue_direction();
    let jmh = appearance.value();
    let reach = sample_reach_m(jmh.b);
    let lightness = tonescale_fwd(jmh.r);
    let chroma = compress_chroma(jmh.r, jmh.g, hue_direction, lightness, reach);
    let mapped = gamut_compress(float3(lightness, chroma, jmh.b), reach);
    return color::LinearBt709(
        saturate(color::AcesJMh(mapped).to_display_bt709(hue_direction).value()));
}
} // namespace drt
