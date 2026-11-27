// Copyright Contributors to the OpenColorIO Project. SPDX-License-Identifier: BSD-3-Clause
// 移植自 OpenColorIO 2.6.0 的 ACES 2.0 SDR Rec.709 100 nit 正向输出变换。

namespace color {

public struct AcesCg {
    private float3 _color;

    /// 从线性 AP1 分量构造颜色。
    public __init(float3 raw) {
        _color = raw;
    }

    /// 返回线性 AP1 分量。
    public func value() -> float3 {
        return _color;
    }

    /// 从 AP1 基色转换为 ACES2065-1 的 AP0 基色。
    public func to_aces2065_1() -> Aces2065_1 {
        return Aces2065_1(
            mul(_color, float3x3(0.69545224135745176, 0.044794563372037632, -0.0055258825581135443,
                                 0.14067869647029416, 0.85967111845642163, 0.0040252103059786586,
                                 0.16386906217225403, 0.095534318171540358, 1.0015006722521349)));
    }
}

public struct Aces2065_1 {
    private float3 _color;

    /// 从线性 AP0 分量构造颜色。
    public __init(float3 raw) {
        _color = raw;
    }

    /// 返回线性 AP0 分量。
    public func value() -> float3 {
        return _color;
    }

    /// 将 AP0 转换为 ACES 2 外观模型的明度、彩度及色相角（度）。
    public func to_jmh() -> AcesJMh {
        float3 lms =
            mul(_color, float3x3(0.445181042, 0.123734146, 0.0117007261, 0.34964928, 0.613643706,
                                 0.0280607939, -0.00112973212, 0.0563228019, 0.753939033));
        float3 F_L_v = pow(abs(lms), float3(0.419999987, 0.419999987, 0.419999987));
        float3 rgb_a = (sign(lms) * F_L_v) / (27.1299992 + F_L_v);
        float3 Aab = mul(rgb_a.rgb, float3x3(20.25881, 15480., 1720., 10.129405, -16887.2734, 1720.,
                                             0.506470263, 1407.27271, -3440.));
        if (Aab.r <= 0.0)
            return AcesJMh(float3(0.0));
        float J = 100.0 * pow(Aab.r, 1.13705599);
        float M = J == 0.0 ? 0.0 : length(Aab.gb);
        float h = degrees(atan2(Aab.b, Aab.g));
        let hue = h < 0.0 ? h + 360.0 : h;
        return AcesJMh(float3(J, M, hue >= 360.0 ? 0.0 : hue));
    }
}

public struct AcesJMh {
    private float3 _color;

    /// 从明度 J、彩度 M 和以度为单位的色相 h构造颜色。
    public __init(float3 raw) {
        _color = raw;
    }

    /// 返回明度 J、彩度 M 和以度为单位的色相 h。
    public func value() -> float3 {
        return _color;
    }

    /// 返回色相在对立色平面上的单位方向 (cos h, sin h)。
    public func hue_direction() -> float2 {
        float sine, cosine;
        sincos(radians(_color.b), sine, cosine);
        return float2(cosine, sine);
    }

    /// 以 Rec.709/D65 的观察条件将显示端 JMh 还原为相对线性 RGB。
    public func to_display_bt709() -> LinearBt709 {
        return to_display_bt709(hue_direction());
    }

    /// 在保持色相的变换中复用 hue_direction() 的结果，避免重复计算三角函数。
    public func to_display_bt709(float2 hue_direction_xy) -> LinearBt709 {
        float3 Aab = float3(pow(_color.r * 0.01, 0.879464149), _color.g * hue_direction_xy);
        float3 rgb_a = mul(Aab.rgb, float3x3(0.0323680267, 0.0323680267, 0.0323680267,
                                             2.07657631e-05, -4.10250432e-05, -1.01296409e-05,
                                             1.3260621e-05, -1.20174373e-05, -0.000290076074));
        float3 rgb_a_lim = min(abs(rgb_a), float3(0.99000001, 0.99000001, 0.99000001));
        float3 lms = sign(rgb_a) * pow(27.1299992 * rgb_a_lim / (1.0f - rgb_a_lim),
                                       float3(2.38095236, 2.38095236, 2.38095236));
        float3 rgb = mul(lms, float3x3(7.45048571, -1.4750675, 0.0106288502, -6.1301837, 3.11835742,
                                       -0.31857267, -0.0603808537, -0.383369029, 1.56786489));
        return LinearBt709(rgb);
    }
}
} // namespace color
