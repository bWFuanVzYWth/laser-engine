// SPDX-License-Identifier: GPL-3.0-only AND Apache-2.0 AND BSD-3-Clause
// RoboCute/Jakob-Hanika 来源及数据布局见 color/data/README.md。
module rgb_spectrum;

namespace color {
namespace spectrum {
/// 系数查找与 D65 由调用方提供；没有全局资源或隐式缓存。
public interface IRgbSpectrumLut {
    public func coefficients(uvw : float3)->float3;
    public func illuminant(nm : float) -> float;
};
/// 192x64x64 RGBA32F 系数图集、48x1 R32F D65，均为 normalized linear clamp LOD0。
/// 系数的 max-channel 分区沿 x；保留 full f32，要求设备开启 float32 filtering。
public struct RgbSpectrumLut : IRgbSpectrumLut {
    public var texture : Texture3D<float4>;
    public var d65 : Texture2D<float>;
    public var sampler : SamplerState;
    public func coefficients(uvw : float3) -> float3 {
        return texture.SampleLevel(sampler, uvw, 0.0).xyz;
    }
    public func illuminant(nm : float) -> float {
        let u : float = ((nm - 360.0) / 10.0 + 0.5) / 48.0;
        return d65.SampleLevel(sampler, float2(u, 0.5), 0.0);
    }
};
internal func inverse_smoothstep(y : float) -> float {
    return 0.5 - sin(asin(clamp(1.0 - 2.0 * y, -1.0, 1.0)) / 3.0);
}
/// 输入为有限 [0,1] 线性 Rec.2020 反射率；输出变量以 nm 计的 a,b,c。
/// 无色输入用解析常量谱，黑白使用有限端点避免 NaN。
public func reflectance_coefficients<Lut>(lut : Lut, rgb : float3) -> float3 where Lut
    : IRgbSpectrumLut {
    if (rgb.x == rgb.y && rgb.y == rgb.z) {
        let v : float = rgb.x;
        let c : float = v <= 0.0   ? -8192.0
                        : v >= 1.0 ? 8192.0
                                   : clamp((v - 0.5) * rsqrt(v * (1.0 - v)), -8192.0, 8192.0);
        return float3(0.0, 0.0, c);
    }
    // 显式循环置换，避免短向量动态下标和两次模三运算；平局仍优先蓝、再绿。
    let red = rgb.x > rgb.y && rgb.x > rgb.z;
    let green = !red && rgb.y > rgb.z;
    let maxc : uint = select(red, 0u, select(green, 1u, 2u));
    let rotated = select(bool3(red), rgb.yzx, select(bool3(green), rgb.zxy, rgb.xyz));
    let z : float = max(1.0e-6, rotated.z);
    var p : float3 =
                float3(rotated.x / z, rotated.y / z, inverse_smoothstep(inverse_smoothstep(z)));
    p = (p * 63.0 + 0.5) / 64.0;
    p.x = (p.x + float(maxc)) / 3.0;
    return lut.coefficients(p);
}
/// 三个 lane 是同一路径的波长，nm 须属于 [360,830]；返回有界反射率，不乘照明体。
public func evaluate_reflectance(coefficients : float3, nm : float3) -> float3 {
    let x : float3 = fma(fma(coefficients.x, nm, coefficients.y), nm, coefficients.z);
    return fma(0.5 * x, rsqrt(fma(x, x, 1.0)), 0.5);
}
/// 在单个波长评估共享系数；返回有界反射率。
public func evaluate_reflectance(coefficients : float3, nm : float) -> float {
    let x = fma(fma(coefficients.x, nm, coefficients.y), nm, coefficients.z);
    return saturate(fma(0.5 * x, rsqrt(fma(x, x, 1.0)), 0.5));
}
/// 同一路径四个波长共享一次系数查询；返回有界反射率。
public func evaluate_reflectance(coefficients : float3, nm : float4) -> float4 {
    let x = fma(fma(coefficients.x, nm, coefficients.y), nm, coefficients.z);
    return saturate(fma(0.5 * x, rsqrt(fma(x, x, 1.0)), 0.5));
}
/// 输入为有限单位区间 Rec.2020 RGB，nm 属于 [360,830]，返回三个波长的反射率。
public func reflectance<Lut>(lut : Lut, rgb : float3, nm : float3) -> float3 where Lut
    : IRgbSpectrumLut {
    return evaluate_reflectance(reflectance_coefficients(lut, rgb), nm);
}
/// 无界非负材质系数，不乘 D65；调用方保证放大后的 f32 结果有限。
public func coefficient<Lut>(lut : Lut, rgb : float3, nm : float3) -> float3 where Lut
    : IRgbSpectrumLut {
    let scale : float = 2.0 * max(1.0e-4, max(rgb.x, max(rgb.y, rgb.z)));
    return reflectance(lut, rgb / scale, nm) * scale;
}
/// 发光颜色的谱功率：无界重建乘归一化 D65；输入为非负线性 Rec.2020。
public func emission<Lut>(lut : Lut, rgb : float3, nm : float3) -> float3 where Lut
    : IRgbSpectrumLut {
    return coefficient(lut, rgb, nm) *
           float3(lut.illuminant(nm.x), lut.illuminant(nm.y), lut.illuminant(nm.z));
}
} // namespace spectrum
} // namespace color
