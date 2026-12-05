// SPDX-FileCopyrightText: Copyright (c) 2026 linlin
// SPDX-License-Identifier: GPL-3.0-only

/// 无资源的 primeDRT；参数由 Rust drt::PrimeDrtSettings 在输出校准变化时推导。
/// 输入采用 D65 场景线性 RGB；曝光乘积、原色转换及后续中间量须可由有限 f32 表示。
/// 保留 reference 的非有限输入归零语义，不修复不受支持的中间溢出。
module prime_drt;
import color;

namespace drt {
/// 两个 float4 的 32B 参数，内容与 Rust PrimeDrtParameters::to_array 一致。
/// 参数须来自有效主机设置；不得将编码输出峰值误作线性 headroom。
public struct PrimeDrtParameters {
    /// 仅应用一次的有限正手动曝光倍率。
    public var exposure_multiplier : float;
    /// 压缩曲线的渐近峰值，由起点与 headroom 推导。
    public var curve_peak : float;
    /// headroom 经 sRGB 传递函数编码后的输出上限。
    public var encoded_output_peak : float;
    /// 编码域内向原色相恢复的比例，范围 0..1。
    public var hue_compensation : float;
    /// 编码域内附加饱和倍率的增量，范围 -1..0.5，-1 为灰度。
    public var saturation_compensation : float;
    /// 与恒等映射相切的场景线性压缩起点，范围 0..0.99。
    public var compression_start : float;
    /// 保留为零，使独立参数块与两个 float4 一致。
    public var padding : float2;
};

static const let NEUTRAL_WEIGHTS =
    float3(0.2120053547549465, 0.3921825078090138, 0.3958121374360396);
static const let GAMUT_COMPRESSION = 0.04;
static const let INVERSE_GAMUT_SCALE = 1.0 / (1.0 - GAMUT_COMPRESSION);
internal func to_virtual_rgb(color : float3) -> float3 {
    let neutral = dot(color, NEUTRAL_WEIGHTS);
    return lerp(color, neutral.xxx, GAMUT_COMPRESSION);
}

internal func from_virtual_rgb(color : float3) -> float3 {
    // neutral 投影不变，因此这是上述线性映射的逆。
    let neutral = dot(color, NEUTRAL_WEIGHTS);
    return (color - GAMUT_COMPRESSION * neutral.xxx) * INVERSE_GAMUT_SCALE;
}

internal func curve_component(value : float, parameters : PrimeDrtParameters) -> float {
    if (value <= parameters.compression_start)
        return value;
    let distance = value - parameters.compression_start;
    let extent = parameters.curve_peak - parameters.compression_start;
    // 倒数形式避免 distance/extent 溢出及 GPU 大分母倒数冲零。
    return parameters.compression_start + extent / (1.0 + extent / distance);
}

internal func curve(value : float3, parameters : PrimeDrtParameters) -> float3 {
    return float3(curve_component(value.x, parameters), curve_component(value.y, parameters),
                  curve_component(value.z, parameters));
}

internal func compensate_hsv(original_linear : float3, mapped_display : float3,
                             hue_compensation : float, saturation_compensation : float) -> float3 {

    if (hue_compensation == 0.0 && saturation_compensation == 0.0 && all(mapped_display >= 0.0))
        return mapped_display;
    var mapped_hsv : float3 = color::rgb_to_hsv(mapped_display);
    if (mapped_hsv.y == 0.0)
        return mapped_display;
    if (hue_compensation > 0.0 && mapped_hsv.y > 1.0e-7) {
        let original_hsv =
            color::rgb_to_hsv(color::LinearBt709(original_linear).to_bt709().value());
        if (original_hsv.y > 1.0e-7) {
            var hue_offset : float = original_hsv.x - mapped_hsv.x;
            hue_offset -= floor(hue_offset + 0.5);
            mapped_hsv.x = frac(mapped_hsv.x + hue_compensation * hue_offset);
        }
    }
    // 负 outset 造成的饱和越界即使零补偿也截断；H/V 与中性端点不变。
    mapped_hsv.y = min(mapped_hsv.y * (1.0 + saturation_compensation), 1.0);
    return color::hsv_to_rgb(mapped_hsv);
}

internal func tonemap(linear_bt709 : float3, parameters : PrimeDrtParameters) -> float3 {
    let nonnegative = max(linear_bt709, float3(0.0));
    let working = to_virtual_rgb(nonnegative);
    let mapped_linear = from_virtual_rgb(curve(working, parameters));
    let mapped_display = color::LinearBt709(mapped_linear).to_bt709().value();
    return compensate_hsv(nonnegative, mapped_display, parameters.hue_compensation,
                          parameters.saturation_compensation);
}

/// 场景线性 BT.709／sRGB 直接转显示 sRGB 编码 RGB，不经过 Rec.2020 往返矩阵。
/// 非有限输入归零；其余输入先截负再乘曝光，随后执行完整 primeDRT。
/// 返回范围为 [0,encoded_output_peak]；alpha、附件编码和最终量化由调用方处理。
public func prime_drt_encoded(input : color::LinearBt709, parameters : PrimeDrtParameters)
    -> color::Bt709 {
    let hdr_bt709 = input.value();
    if (any(isnan(hdr_bt709)) || any(isinf(hdr_bt709)))
        return color::Bt709(float3(0.0));
    let exposed = max(hdr_bt709, float3(0.0)) * parameters.exposure_multiplier;
    return color::Bt709(clamp(tonemap(exposed, parameters), 0.0, parameters.encoded_output_peak));
}

/// 场景线性 Rec.2020 转显示 sRGB 编码 RGB，按显示原色变换后裁剪。
/// 非有限输入归零；先截负并乘曝光，再转 BT.709 和截负，负 outset 在后续 HSV 前保留。
/// 返回范围为 [0,encoded_output_peak]；不负责 HDR 输出协议或附件传递函数。
public func prime_drt_encoded(input : color::LinearBt2020, parameters : PrimeDrtParameters)
    -> color::Bt709 {
    let hdr_rec2020 = input.value();
    if (any(isnan(hdr_rec2020)) || any(isinf(hdr_rec2020)))
        return color::Bt709(float3(0.0));
    let exposed = max(hdr_rec2020, float3(0.0)) * parameters.exposure_multiplier;
    let linear709 = max(color::LinearBt2020(exposed).to_linear_bt709().value(), float3(0.0));
    return color::Bt709(clamp(tonemap(linear709, parameters), 0.0, parameters.encoded_output_peak));
}

/// 将完整 primeDRT 的编码输出解码为显示线性 BT.709，供 sRGB attachment 或线性图像接口。
/// 输入与数值前提同 prime_drt_encoded；范围为 [0,headroom]，不重复执行原色变换。
public func prime_drt(input : color::LinearBt709, parameters : PrimeDrtParameters)
    -> color::LinearBt709 {
    return prime_drt_encoded(input, parameters).to_linear_bt709();
}
} // namespace drt
